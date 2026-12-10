//! control.toml (plan.md Unit 4, D10): runtime knobs re-read every 10 s without a restart.
//!
//! Keys: `max_streams` (ceiling under max_streams_cap), `paused`, and the test-build keys
//! `fault_429_secs` and `fault_slow_write_ms` (parsed always, acted on only with `--features fault`).

use std::path::Path;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::Context as _;
use serde::Deserialize;
use tokio::sync::watch;
use tracing::warn;

/// How often [`watch`] re-reads control.toml.
pub const POLL_INTERVAL: Duration = Duration::from_secs(10);

#[derive(Deserialize, Debug, Clone, Default, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Control {
    /// Stream ceiling; None = max_streams_cap.
    pub max_streams: Option<usize>,
    /// true = start no new fetch (running ones finish).
    #[serde(default)]
    pub paused: bool,
    /// Test build: answer every archive fetch with a 429 for this many seconds from when the value
    /// is first seen (or changes).
    pub fault_429_secs: Option<u64>,
    /// Test build: sleep this long before each blob write.
    pub fault_slow_write_ms: Option<u64>,
}

/// Read control.toml. A missing file is the default (no ceiling below the cap, not paused).
pub fn read(path: &Path) -> anyhow::Result<Control> {
    match std::fs::read_to_string(path) {
        Ok(text) => {
            toml::from_str(&text).with_context(|| format!("parse control {}", path.display()))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Control::default()),
        Err(e) => Err(e).with_context(|| format!("read control {}", path.display())),
    }
}

/// Re-read `path` every `interval` and publish each changed value. A file that fails to parse keeps
/// the last good value and logs a warning. The task ends when every receiver is dropped.
pub fn watch(path: PathBuf, interval: Duration) -> watch::Receiver<Control> {
    let first = read(&path).unwrap_or_else(|e| {
        warn!("{e:#}; using defaults");
        Control::default()
    });
    let (tx, rx) = watch::channel(first);
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(interval);
        tick.tick().await;
        loop {
            tick.tick().await;
            match read(&path) {
                Ok(c) => {
                    tx.send_if_modified(|cur| {
                        let changed = *cur != c;
                        *cur = c;
                        changed
                    });
                }
                Err(e) => warn!("{e:#}; keeping the last control values"),
            }
            if tx.is_closed() {
                break;
            }
        }
    });
    rx
}
