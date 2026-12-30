//! Throttled ingestion client (plan.md Unit 4): a resizable semaphore in front of any
//! `IngestionClientTrait`, with AIMD on the archive's 429s and a ceiling from control.toml.
//!
//! - streams start at `start_streams` and never exceed min(control max_streams, max_streams_cap);
//! - a 429 halves streams; at 1 stream a 429 pauses all fetches for 60 s;
//! - 500 clean fetches in a row add 1 stream, up to the ceiling;
//! - a control change sets streams to the new ceiling; `paused = true` lets nothing start.
//!
//! Every change logs `streams=<n> reason=<429|clean|control|cap>`. Wiring into live, backfill and
//! verify is Unit 4w.

use std::future::Future;
use std::pin::pin;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
use std::time::Duration;

use async_trait::async_trait;
use sui_indexer_alt_framework::ingestion::ingestion_client::CheckpointError;
use sui_indexer_alt_framework::ingestion::ingestion_client::CheckpointResult;
use sui_indexer_alt_framework::ingestion::ingestion_client::IngestionClientTrait;
use sui_indexer_alt_framework::types::digests::ChainIdentifier;
use tokio::sync::Notify;
use tokio::sync::watch;
use tokio::time::Instant;
use tracing::info;

use crate::control::Control;

/// Pause after a 429 while already at 1 stream.
pub const PAUSE_AT_ONE: Duration = Duration::from_secs(60);
/// Clean fetches in a row that add one stream.
pub const CLEAN_TO_GROW: u32 = 500;

#[derive(Debug)]
struct State {
    cap: usize,
    /// Current stream count (AIMD target), 1..=ceiling.
    limit: usize,
    /// min(control max_streams, cap).
    ceiling: usize,
    /// Last control value applied, so an unchanged control.toml re-read does not undo AIMD.
    last_control: Option<(Option<usize>, bool)>,
    paused: bool,
    pause_until: Option<Instant>,
    in_flight: usize,
    clean: u32,
}

impl State {
    fn set(&mut self, limit: usize, reason: &str) {
        let limit = limit.clamp(1, self.ceiling);
        if limit != self.limit || reason == "control" || reason == "cap" {
            self.limit = limit;
            info!("streams={limit} reason={reason}");
        }
    }

    fn pause_left(&self, now: Instant) -> Option<Duration> {
        self.pause_until.filter(|t| *t > now).map(|t| t - now)
    }
}

/// Fetch outcomes counted in [`Throttle::run`] since the throttle was made (monotonic).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FetchCounters {
    pub fetch_ok_total: u64,
    pub fetch_429_total: u64,
    pub fetch_err_total: u64,
}

/// The shared stream budget. One per process; every wrapped client on it shares the budget.
#[derive(Debug)]
pub struct Throttle {
    state: Mutex<State>,
    changed: Notify,
    pause: Duration,
    fetch_ok: AtomicU64,
    fetch_429: AtomicU64,
    fetch_err: AtomicU64,
}

/// One running fetch; dropping it frees the stream.
pub struct Permit<'a>(&'a Throttle);

impl Drop for Permit<'_> {
    fn drop(&mut self) {
        self.0.state.lock().unwrap().in_flight -= 1;
        self.0.changed.notify_waiters();
    }
}

impl Throttle {
    /// `cap` is max_streams_cap (at least 1), `start` is start_streams (clamped to 1..=cap).
    pub fn new(cap: usize, start: usize) -> Arc<Self> {
        Self::with_pause(cap, start, PAUSE_AT_ONE)
    }

    /// As [`Self::new`] with another pause length (tests).
    pub fn with_pause(cap: usize, start: usize, pause: Duration) -> Arc<Self> {
        let cap = cap.max(1);
        let limit = start.clamp(1, cap);
        info!("streams={limit} reason=control");
        Arc::new(Self {
            state: Mutex::new(State {
                cap,
                limit,
                ceiling: cap,
                last_control: None,
                paused: false,
                pause_until: None,
                in_flight: 0,
                clean: 0,
            }),
            changed: Notify::new(),
            pause,
            fetch_ok: AtomicU64::new(0),
            fetch_429: AtomicU64::new(0),
            fetch_err: AtomicU64::new(0),
        })
    }

    /// Current stream count.
    pub fn limit(&self) -> usize {
        self.state.lock().unwrap().limit
    }

    /// Fetches running now.
    pub fn in_flight(&self) -> usize {
        self.state.lock().unwrap().in_flight
    }

    /// Time left in a 429 pause, if one is running.
    pub fn pause_remaining(&self) -> Option<Duration> {
        self.state.lock().unwrap().pause_left(Instant::now())
    }

    /// Fetch outcomes so far.
    pub fn counters(&self) -> FetchCounters {
        FetchCounters {
            fetch_ok_total: self.fetch_ok.load(Ordering::Relaxed),
            fetch_429_total: self.fetch_429.load(Ordering::Relaxed),
            fetch_err_total: self.fetch_err.load(Ordering::Relaxed),
        }
    }

    /// min(control max_streams, cap).
    pub fn ceiling(&self) -> usize {
        self.state.lock().unwrap().ceiling
    }

    /// control.toml's `paused` as applied.
    pub fn paused(&self) -> bool {
        self.state.lock().unwrap().paused
    }

    /// The control values last applied (max_streams, paused); None before the first.
    pub fn last_control(&self) -> Option<(Option<usize>, bool)> {
        self.state.lock().unwrap().last_control
    }

    /// Apply control.toml's `max_streams` (None = cap) and `paused`. Only a changed value acts.
    pub fn set_control(&self, max_streams: Option<usize>, paused: bool) {
        let mut s = self.state.lock().unwrap();
        if s.last_control == Some((max_streams, paused)) {
            return;
        }
        s.last_control = Some((max_streams, paused));
        if s.paused != paused {
            s.paused = paused;
            info!(
                "streams={} reason=control paused={paused}",
                if paused { 0 } else { s.limit }
            );
        }
        let want = max_streams.unwrap_or(s.cap).max(1);
        s.ceiling = want.min(s.cap);
        s.clean = 0;
        let reason = if want > s.cap {
            tracing::warn!(
                "control max_streams={want} is above max_streams_cap={}, clamped",
                s.cap
            );
            "cap"
        } else {
            "control"
        };
        let ceiling = s.ceiling;
        s.set(ceiling, reason);
        drop(s);
        self.changed.notify_waiters();
    }

    /// Record a 429: halve, or pause when already at 1.
    pub fn on_429(&self) {
        self.back_off("429");
    }

    /// Record any other fetch error (not a 429, not a missing checkpoint): same back-off.
    pub fn on_fetch_error(&self) {
        self.back_off("error");
    }

    fn back_off(&self, reason: &'static str) {
        let mut s = self.state.lock().unwrap();
        s.clean = 0;
        if s.limit > 1 {
            let half = s.limit / 2;
            s.set(half, reason);
        } else {
            let now = Instant::now();
            if s.pause_left(now).is_none() {
                s.pause_until = Some(now + self.pause);
                info!(
                    "streams=1 reason={reason} paused_secs={}",
                    self.pause.as_secs_f64()
                );
            }
        }
    }

    /// Record a clean fetch: every 500 in a row add 1 stream, up to the ceiling.
    pub fn on_clean(&self) {
        let mut s = self.state.lock().unwrap();
        s.clean += 1;
        if s.clean >= CLEAN_TO_GROW {
            s.clean = 0;
            if s.limit < s.ceiling {
                let up = s.limit + 1;
                s.set(up, "clean");
                drop(s);
                self.changed.notify_waiters();
            }
        }
    }

    /// Wait for a free stream.
    pub async fn acquire(&self) -> Permit<'_> {
        loop {
            let mut notified = pin!(self.changed.notified());
            notified.as_mut().enable();
            let pause = {
                let mut s = self.state.lock().unwrap();
                let pause = s.pause_left(Instant::now());
                if pause.is_none() && !s.paused && s.in_flight < s.limit {
                    s.in_flight += 1;
                    return Permit(self);
                }
                pause
            };
            match pause {
                Some(left) => {
                    tokio::select! {
                        _ = tokio::time::sleep(left) => {}
                        _ = notified => {}
                    }
                }
                None => notified.await,
            }
        }
    }

    /// Follow control values (from [`crate::control::watch`]) until the sender is dropped.
    pub fn follow(
        self: &Arc<Self>,
        mut rx: watch::Receiver<Control>,
    ) -> tokio::task::JoinHandle<()> {
        let this = self.clone();
        tokio::spawn(async move {
            loop {
                let c = rx.borrow_and_update().clone();
                this.set_control(c.max_streams, c.paused);
                if rx.changed().await.is_err() {
                    break;
                }
            }
        })
    }

    /// Run one fetch under a permit, count its outcome and feed it to AIMD.
    pub async fn run<F: Future<Output = CheckpointResult>>(&self, f: F) -> CheckpointResult {
        let _permit = self.acquire().await;
        let r = f.await;
        match &r {
            Ok(_) => {
                self.fetch_ok.fetch_add(1, Ordering::Relaxed);
                self.on_clean();
            }
            Err(e) if is_429(e) => {
                self.fetch_429.fetch_add(1, Ordering::Relaxed);
                self.on_429();
            }
            Err(CheckpointError::Fetch(_)) => {
                self.fetch_err.fetch_add(1, Ordering::Relaxed);
                self.on_fetch_error();
            }
            Err(_) => {}
        }
        r
    }
}

/// True for the archive's rate-limit answer: an HTTP 429 (also when carried in a gRPC status).
pub fn is_429(e: &CheckpointError) -> bool {
    match e {
        CheckpointError::Fetch(err) => {
            let text = format!("{err:#}");
            text.contains("429") || text.contains("Too Many Requests")
        }
        _ => false,
    }
}

/// [`IngestionClientTrait`] wrapper: checkpoint fetches go through the [`Throttle`]; chain id and tip
/// queries pass straight through.
pub struct Throttled<C> {
    inner: C,
    throttle: Arc<Throttle>,
}

impl<C> Throttled<C> {
    pub fn new(inner: C, throttle: Arc<Throttle>) -> Self {
        Self { inner, throttle }
    }
}

#[async_trait]
impl<C: IngestionClientTrait> IngestionClientTrait for Throttled<C> {
    async fn chain_id(&self) -> anyhow::Result<ChainIdentifier> {
        self.inner.chain_id().await
    }

    async fn checkpoint(&self, checkpoint: u64) -> CheckpointResult {
        self.throttle.run(self.inner.checkpoint(checkpoint)).await
    }

    async fn latest_checkpoint_number(&self) -> anyhow::Result<u64> {
        self.inner.latest_checkpoint_number().await
    }
}
