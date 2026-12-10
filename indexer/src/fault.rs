//! Fault injection for test builds, `--features fault` (plan.md Unit 4; done checks 02 and 03).
//!
//! - `fault_429_secs`: [`FaultClient`] answers every checkpoint fetch with the archive's 429 shape
//!   (gRPC Unavailable carrying HTTP 429, old spec M6) for that many seconds, without calling the
//!   archive;
//! - `fault_slow_write_ms`: [`Fault::slow_write`] sleeps that long (called before a blob write in 4w/6).

use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;

use async_trait::async_trait;
use sui_indexer_alt_framework::ingestion::ingestion_client::CheckpointError;
use sui_indexer_alt_framework::ingestion::ingestion_client::CheckpointResult;
use sui_indexer_alt_framework::ingestion::ingestion_client::IngestionClientTrait;
use sui_indexer_alt_framework::types::digests::ChainIdentifier;
use tokio::sync::watch;
use tokio::time::Instant;
use tracing::info;

use crate::control::Control;

#[derive(Debug, Default)]
struct State {
    last_429_secs: Option<u64>,
    until_429: Option<Instant>,
    slow_write: Duration,
}

#[derive(Debug, Default)]
pub struct Fault {
    state: Mutex<State>,
}

impl Fault {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Apply the fault keys of one control value. A 429 burst starts when `fault_429_secs` first
    /// appears or changes; re-reading the same value does not restart it.
    pub fn apply(&self, c: &Control) {
        let mut s = self.state.lock().unwrap();
        if c.fault_429_secs != s.last_429_secs {
            s.last_429_secs = c.fault_429_secs;
            s.until_429 = match c.fault_429_secs {
                Some(secs) if secs > 0 => {
                    info!("fault: 429 burst for {secs} s");
                    Some(Instant::now() + Duration::from_secs(secs))
                }
                _ => None,
            };
        }
        s.slow_write = Duration::from_millis(c.fault_slow_write_ms.unwrap_or(0));
    }

    /// True while a 429 burst runs.
    pub fn in_429_burst(&self) -> bool {
        self.state
            .lock()
            .unwrap()
            .until_429
            .is_some_and(|t| t > Instant::now())
    }

    /// Sleep for `fault_slow_write_ms` (0 = return at once).
    pub async fn slow_write(&self) {
        let d = self.state.lock().unwrap().slow_write;
        if !d.is_zero() {
            tokio::time::sleep(d).await;
        }
    }

    /// Follow control values until the sender is dropped.
    pub fn follow(
        self: &Arc<Self>,
        mut rx: watch::Receiver<Control>,
    ) -> tokio::task::JoinHandle<()> {
        let this = self.clone();
        tokio::spawn(async move {
            loop {
                let c = rx.borrow_and_update().clone();
                this.apply(&c);
                if rx.changed().await.is_err() {
                    break;
                }
            }
        })
    }
}

/// The injected error: the shape the archive returned under load (old spec M6).
pub fn injected_429() -> CheckpointError {
    CheckpointError::Fetch(anyhow::anyhow!(
        "status: Unavailable, message: \"HTTP status client error (429 Too Many Requests)\" (fault injected)"
    ))
}

/// Wraps the archive client; during a 429 burst it fails fetches without calling the inner client.
/// Put it inside [`crate::throttle::Throttled`] so the throttle sees the 429s.
pub struct FaultClient<C> {
    inner: C,
    fault: Arc<Fault>,
}

impl<C> FaultClient<C> {
    pub fn new(inner: C, fault: Arc<Fault>) -> Self {
        Self { inner, fault }
    }
}

#[async_trait]
impl<C: IngestionClientTrait> IngestionClientTrait for FaultClient<C> {
    async fn chain_id(&self) -> anyhow::Result<ChainIdentifier> {
        self.inner.chain_id().await
    }

    async fn checkpoint(&self, checkpoint: u64) -> CheckpointResult {
        if self.fault.in_429_burst() {
            return Err(injected_429());
        }
        self.inner.checkpoint(checkpoint).await
    }

    async fn latest_checkpoint_number(&self) -> anyhow::Result<u64> {
        self.inner.latest_checkpoint_number().await
    }
}
