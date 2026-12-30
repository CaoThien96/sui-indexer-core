//! Process status for the monitoring dashboard (monitoring-dashboard spec "Status file", plan unit
//! status). suix live and suix backfill rewrite `<store_dir>/_suix/status-<role>.json` every second
//! with what exists only in their memory: stream budget and fetch counters ([`Throttle`]), live's
//! byte counter, the current backfill chunk, the last WARN/ERROR event and, on the way out, an exit
//! record. The file is telemetry: written as `.new` then renamed (no fsync, and never a `.tmp-` name,
//! which 02-kill9.sh treats as a leftover), and a failed write never reaches the indexer: it logs
//! one WARN per minute and is retried the next second.
//!
//! [`ByteCount`] counts archive response body bytes the way the framework's own byte-count layer
//! does (ingestion/byte_count.rs). It is not attached to the archive client yet: `sui_rpc::Client::
//! request_layer` needs the request body reboxed into `tonic::body::Body` through a `tower` layer,
//! and tonic and tower are not direct dependencies of this crate. Until that is ruled on,
//! `bytes_total` is null and the dashboard shows the fetch_ok_total rate (spec D6 runner-up).

use std::fmt::Write as _;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::sync::OnceLock;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
use std::time::Duration;
use std::time::Instant;
use std::time::SystemTime;
use std::time::UNIX_EPOCH;

use serde::Deserialize;
use serde::Serialize;
use sui_http::bytes::Buf;
use sui_http::http;
use sui_http::middleware::callback::MakeCallbackHandler;
use sui_http::middleware::callback::ResponseHandler;
use tracing::Event;
use tracing::Level;
use tracing::Subscriber;
use tracing::field::Field;
use tracing::field::Visit;
use tracing::warn;
use tracing_subscriber::layer::Context;
use tracing_subscriber::layer::Layer;

use crate::throttle::Throttle;

/// Status file format version (`v`).
pub const VERSION: u32 = 1;
/// How often the writer rewrites the file.
pub const WRITE_EVERY: Duration = Duration::from_secs(1);
/// At most one "status write failed" WARN per this long.
const WARN_EVERY: Duration = Duration::from_secs(60);
/// Longest error text kept (last_error.message, exit reason).
pub const MESSAGE_MAX_CHARS: usize = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Live,
    Backfill,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Live => "live",
            Role::Backfill => "backfill",
        }
    }
}

/// `<store_dir>/_suix/status-<role>.json`.
pub fn status_path(store_dir: &Path, role: Role) -> PathBuf {
    store_dir
        .join("_suix")
        .join(format!("status-{}.json", role.as_str()))
}

/// The status file of `role`, or None when it is missing or does not parse ("no status").
pub fn read(store_dir: &Path, role: Role) -> Option<StatusV1> {
    let bytes = std::fs::read(status_path(store_dir, role)).ok()?;
    serde_json::from_slice(&bytes).ok()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProcState {
    Running,
    Exited,
}

/// The status file, version 1. Readers ignore unknown fields.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusV1 {
    pub v: u32,
    pub role: Role,
    pub pid: u32,
    pub started_at_ms: u64,
    pub updated_at_ms: u64,
    pub state: ProcState,
    pub exit: Option<Exit>,
    pub last_error: Option<LastError>,
    /// None when the process has no throttled archive client.
    pub archive: Option<ArchiveStatus>,
    pub control_applied: Option<ControlApplied>,
    /// Role live only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub live: Option<LiveStatus>,
    /// Role backfill only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backfill: Option<BackfillStatus>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Exit {
    pub at_ms: u64,
    /// "stopped" | "disk: <stop>" | "cap reached: <stop>" | "complete" | "error: <first line>".
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LastError {
    pub at_ms: u64,
    /// "WARN" or "ERROR".
    pub level: String,
    /// At most [`MESSAGE_MAX_CHARS`] characters.
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiveStatus {
    pub streams: usize,
    pub ceiling: usize,
    pub in_flight: usize,
    pub paused: bool,
    pub pause_left_ms: Option<u64>,
    pub fetch_ok_total: u64,
    pub fetch_429_total: u64,
    pub fetch_err_total: u64,
    /// Archive response body bytes; null while [`ByteCount`] is not attached (module docs).
    pub bytes_total: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControlApplied {
    pub max_streams: Option<usize>,
    pub paused: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveStatus {
    pub live_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackfillStatus {
    pub floor: u64,
    pub plan_chunks: usize,
    pub chunk: Option<ChunkStatus>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChunkStatus {
    pub lo: u64,
    pub hi: u64,
    pub resume_from: u64,
}

/// This process's status writer. Clones share one file and one set of values.
#[derive(Clone)]
pub struct Status(Arc<Inner>);

struct Inner {
    path: PathBuf,
    role: Role,
    pid: u32,
    started_at_ms: u64,
    errors: LastErrors,
    /// Serializes writes (the periodic writer and finish) on the one `.new` name.
    write: Mutex<()>,
    parts: Mutex<Parts>,
}

#[derive(Default)]
struct Parts {
    throttle: Option<Arc<Throttle>>,
    live_bytes: Option<Arc<AtomicU64>>,
    backfill: Option<BackfillStatus>,
    exit: Option<Exit>,
    warned_at: Option<Instant>,
}

static CURRENT: OnceLock<Status> = OnceLock::new();

/// Makes `status` this process's status (the first call wins) and returns it.
pub fn install(status: Status) -> &'static Status {
    CURRENT.get_or_init(|| status)
}

/// This process's status, once live or backfill installed one.
pub fn current() -> Option<&'static Status> {
    CURRENT.get()
}

/// Exit reason for an error: "error: " and the first line of the error chain.
pub fn error_reason(e: &anyhow::Error) -> String {
    let text = format!("{e:#}");
    format!("error: {}", cut(text.lines().next().unwrap_or("")))
}

impl Status {
    /// Status of `role` for the store at `store_dir`, keeping the process-wide last error
    /// ([`LastErrors::global`]).
    pub fn new(store_dir: &Path, role: Role) -> Self {
        Self::with_errors(store_dir, role, LastErrors::global().clone())
    }

    pub fn with_errors(store_dir: &Path, role: Role, errors: LastErrors) -> Self {
        Self(Arc::new(Inner {
            path: status_path(store_dir, role),
            role,
            pid: std::process::id(),
            started_at_ms: now_ms(),
            errors,
            write: Mutex::new(()),
            parts: Mutex::new(Parts::default()),
        }))
    }

    pub fn set_archive(&self, throttle: Arc<Throttle>) {
        self.parts().throttle = Some(throttle);
    }

    pub fn set_live_bytes(&self, live_bytes: Arc<AtomicU64>) {
        self.parts().live_bytes = Some(live_bytes);
    }

    pub fn set_backfill(&self, floor: u64, plan_chunks: usize) {
        let mut parts = self.parts();
        let chunk = parts.backfill.as_ref().and_then(|b| b.chunk);
        parts.backfill = Some(BackfillStatus {
            floor,
            plan_chunks,
            chunk,
        });
    }

    pub fn set_chunk(&self, chunk: Option<ChunkStatus>) {
        let mut parts = self.parts();
        match &mut parts.backfill {
            Some(b) => b.chunk = chunk,
            None => {
                parts.backfill = Some(BackfillStatus {
                    floor: 0,
                    plan_chunks: 0,
                    chunk,
                })
            }
        }
    }

    /// The values as they are now.
    pub fn snapshot(&self) -> StatusV1 {
        let parts = self.parts();
        let (archive, control_applied) = match &parts.throttle {
            Some(t) => {
                let c = t.counters();
                (
                    Some(ArchiveStatus {
                        streams: t.limit(),
                        ceiling: t.ceiling(),
                        in_flight: t.in_flight(),
                        paused: t.paused(),
                        pause_left_ms: t
                            .pause_remaining()
                            .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX)),
                        fetch_ok_total: c.fetch_ok_total,
                        fetch_429_total: c.fetch_429_total,
                        fetch_err_total: c.fetch_err_total,
                        bytes_total: None,
                    }),
                    t.last_control()
                        .map(|(max_streams, paused)| ControlApplied {
                            max_streams,
                            paused,
                        }),
                )
            }
            None => (None, None),
        };
        StatusV1 {
            v: VERSION,
            role: self.0.role,
            pid: self.0.pid,
            started_at_ms: self.0.started_at_ms,
            updated_at_ms: now_ms(),
            state: if parts.exit.is_some() {
                ProcState::Exited
            } else {
                ProcState::Running
            },
            exit: parts.exit.clone(),
            last_error: self.0.errors.get(),
            archive,
            control_applied,
            live: parts.live_bytes.as_ref().map(|b| LiveStatus {
                live_bytes: b.load(Ordering::Relaxed),
            }),
            backfill: parts.backfill.clone(),
        }
    }

    /// Writes the file once. After [`Self::finish`] the exit record is final and this does nothing.
    pub fn write(&self) -> anyhow::Result<()> {
        let _write = lock(&self.0.write);
        if self.parts().exit.is_some() {
            return Ok(());
        }
        self.write_file(&self.snapshot())
    }

    /// Rewrites the file every `every` until [`Self::finish`]. Never fails: a failed write logs one
    /// WARN per minute and is retried next time.
    pub fn spawn(&self, every: Duration) -> tokio::task::JoinHandle<()> {
        let this = self.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(every);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tick.tick().await;
                if this.parts().exit.is_some() {
                    break;
                }
                if let Err(e) = this.write() {
                    this.warn_failed(&e);
                }
            }
        })
    }

    /// Writes state=exited with `reason`. Only the first call acts.
    pub fn finish(&self, reason: &str) {
        let _write = lock(&self.0.write);
        {
            let mut parts = self.parts();
            if parts.exit.is_some() {
                return;
            }
            parts.exit = Some(Exit {
                at_ms: now_ms(),
                reason: cut(reason),
            });
        }
        if let Err(e) = self.write_file(&self.snapshot()) {
            self.warn_failed(&e);
        }
    }

    fn write_file(&self, status: &StatusV1) -> anyhow::Result<()> {
        let path = &self.0.path;
        let new = path.with_extension("json.new");
        std::fs::write(&new, serde_json::to_vec(status)?)?;
        std::fs::rename(&new, path)?;
        Ok(())
    }

    fn warn_failed(&self, e: &anyhow::Error) {
        let now = Instant::now();
        {
            let mut parts = self.parts();
            if parts
                .warned_at
                .is_some_and(|at| now.duration_since(at) < WARN_EVERY)
            {
                return;
            }
            parts.warned_at = Some(now);
        }
        warn!("status write failed ({}): {e:#}", self.0.path.display());
    }

    fn parts(&self) -> MutexGuard<'_, Parts> {
        lock(&self.0.parts)
    }
}

/// The last WARN or ERROR event seen by a [`LastErrorLayer`]. Clones share it.
#[derive(Debug, Clone, Default)]
pub struct LastErrors(Arc<Mutex<Option<LastError>>>);

impl LastErrors {
    /// The process-wide one: main installs a layer on it, [`Status::new`] reads it.
    pub fn global() -> &'static LastErrors {
        static GLOBAL: OnceLock<LastErrors> = OnceLock::new();
        GLOBAL.get_or_init(LastErrors::default)
    }

    pub fn get(&self) -> Option<LastError> {
        lock(&self.0).clone()
    }
}

/// Tracing layer that keeps the last WARN or ERROR event (message and fields, cut to
/// [`MESSAGE_MAX_CHARS`] characters) in a [`LastErrors`].
pub struct LastErrorLayer(LastErrors);

impl LastErrorLayer {
    pub fn new(errors: LastErrors) -> Self {
        Self(errors)
    }
}

impl<S: Subscriber> Layer<S> for LastErrorLayer {
    fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
        let level = *event.metadata().level();
        if level != Level::WARN && level != Level::ERROR {
            return;
        }
        let mut text = EventText::default();
        event.record(&mut text);
        let message = cut(&text.finish());
        *lock(&(self.0).0) = Some(LastError {
            at_ms: now_ms(),
            level: level.to_string(),
            message,
        });
    }
}

/// An event as one line: the message, then ` key=value` for every other field.
#[derive(Default)]
struct EventText {
    message: String,
    fields: String,
}

impl EventText {
    fn finish(self) -> String {
        let mut out = self.message;
        out.push_str(&self.fields);
        out
    }
}

impl Visit for EventText {
    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            self.message.push_str(value);
        } else {
            let _ = write!(self.fields, " {}={value}", field.name());
        }
    }

    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            let _ = write!(self.message, "{value:?}");
        } else {
            let _ = write!(self.fields, " {}={value:?}", field.name());
        }
    }
}

/// Counts response body bytes into a shared total: suix's copy of the framework's
/// ByteCountMakeCallbackHandler (crate-private there), for a `sui_http::middleware::callback` layer.
#[derive(Debug, Clone)]
pub struct ByteCount(Arc<AtomicU64>);

impl ByteCount {
    pub fn new(total: Arc<AtomicU64>) -> Self {
        Self(total)
    }
}

impl MakeCallbackHandler for ByteCount {
    type RequestHandler = ();
    type ResponseHandler = ByteCountHandler;

    fn make_handler(&self, _request: &http::request::Parts) -> ((), ByteCountHandler) {
        ((), ByteCountHandler(self.0.clone()))
    }
}

/// Per-request half of [`ByteCount`].
pub struct ByteCountHandler(Arc<AtomicU64>);

impl ResponseHandler for ByteCountHandler {
    fn on_response(&mut self, _response: &http::response::Parts) {}

    fn on_service_error<E>(&mut self, _error: &E)
    where
        E: std::fmt::Display + 'static,
    {
    }

    fn on_body_chunk<B>(&mut self, chunk: &B)
    where
        B: Buf,
    {
        self.0
            .fetch_add(chunk.remaining() as u64, Ordering::Relaxed);
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

fn cut(text: &str) -> String {
    text.chars().take(MESSAGE_MAX_CHARS).collect()
}

/// Status and tracing must never panic the indexer over a poisoned lock.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}
