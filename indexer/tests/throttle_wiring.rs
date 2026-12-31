//! Unit 4w (plan.md): the throttle wired into live, backfill and verify. The archive client those
//! three build goes through one `Throttled` per process that follows control.toml (and, in the test
//! build, the fault keys); the framework's own ingest concurrency is fixed at max_streams_cap so the
//! throttle alone decides how many fetches run.

use std::io::Write as _;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;
use std::time::Duration;
use std::time::Instant;

use async_trait::async_trait;
use sui_indexer_alt_framework::ingestion::IngestConcurrencyConfig;
use sui_indexer_alt_framework::ingestion::ingestion_client::CheckpointResult;
use sui_indexer_alt_framework::ingestion::ingestion_client::IngestionClient;
use sui_indexer_alt_framework::ingestion::ingestion_client::IngestionClientTrait;
use sui_indexer_alt_framework::metrics::IngestionMetrics;
use sui_indexer_alt_framework::types::digests::ChainIdentifier;
use sui_indexer_alt_framework::types::test_checkpoint_data_builder::TestCheckpointBuilder;
use suix::config::Config;
use suix::control;
use suix::live;

/// Mock archive: every fetch sleeps `latency` and succeeds; tracks in-flight and its maximum.
#[derive(Default)]
struct MockState {
    latency: Duration,
    in_flight: AtomicUsize,
    max_in_flight: AtomicUsize,
    calls: AtomicUsize,
}

#[derive(Clone)]
struct Mock(Arc<MockState>);

impl Mock {
    fn new(latency_ms: u64) -> Self {
        Mock(Arc::new(MockState {
            latency: Duration::from_millis(latency_ms),
            ..Default::default()
        }))
    }
    fn now(&self) -> usize {
        self.0.in_flight.load(Ordering::SeqCst)
    }
    fn max(&self) -> usize {
        self.0.max_in_flight.load(Ordering::SeqCst)
    }
    fn reset_max(&self) {
        self.0.max_in_flight.store(self.now(), Ordering::SeqCst);
    }
}

#[async_trait]
impl IngestionClientTrait for Mock {
    async fn chain_id(&self) -> anyhow::Result<ChainIdentifier> {
        Ok(ChainIdentifier::default())
    }

    async fn checkpoint(&self, checkpoint: u64) -> CheckpointResult {
        let s = &self.0;
        let n = s.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
        s.max_in_flight.fetch_max(n, Ordering::SeqCst);
        s.calls.fetch_add(1, Ordering::SeqCst);
        tokio::time::sleep(s.latency).await;
        s.in_flight.fetch_sub(1, Ordering::SeqCst);
        Ok(TestCheckpointBuilder::new(checkpoint).build_checkpoint())
    }

    async fn latest_checkpoint_number(&self) -> anyhow::Result<u64> {
        Ok(0)
    }
}

fn metrics() -> Arc<IngestionMetrics> {
    IngestionMetrics::new(None, &prometheus::Registry::new())
}

/// Keeps `workers` fetches running back to back through the framework client.
fn load(client: IngestionClient, workers: usize) {
    for w in 0..workers {
        let client = client.clone();
        tokio::spawn(async move {
            let mut cp = w as u64 * 1_000_000;
            loop {
                let _ = client.checkpoint(cp).await;
                cp += 1;
            }
        });
    }
}

async fn wait_until(limit: Duration, mut f: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    while start.elapsed() <= limit {
        if f() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    false
}

fn write_control(path: &Path, text: &str) {
    let tmp = path.with_extension("tmp");
    let mut f = std::fs::File::create(&tmp).unwrap();
    f.write_all(text.as_bytes()).unwrap();
    drop(f);
    std::fs::rename(&tmp, path).unwrap();
}

fn config(dir: &Path, extra: &str) -> Config {
    let path = dir.join("suix.toml");
    std::fs::write(
        &path,
        format!(
            "store_dir = \"store\"\narchive_url = \"http://127.0.0.1:9\"\nfullnode_url = \"http://127.0.0.1:9\"\n{extra}"
        ),
    )
    .unwrap();
    Config::load(&path).unwrap()
}

#[test]
fn framework_ingest_concurrency_is_max_streams_cap() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = config(dir.path(), "max_streams_cap = 6\nstart_streams = 3\n");
    match live::ingestion_config(&cfg).ingest_concurrency {
        IngestConcurrencyConfig::Fixed { value } => assert_eq!(value, 6),
        other => panic!("expected Fixed(max_streams_cap = 6), got {other:?}"),
    }
}

/// The backfill control-edit check in miniature: 4 -> 2 -> 8 -> 20 (clamped to the cap 8).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn archive_client_follows_control_edits_and_never_exceeds_the_cap() {
    let dir = tempfile::tempdir().unwrap();
    let control_path = dir.path().join("control.toml");
    write_control(&control_path, "max_streams = 4\n");
    let mock = Mock::new(20);
    let rx = control::watch(control_path.clone(), Duration::from_millis(50));
    let (client, throttle) = live::throttled_client(mock.clone(), 8, 4, rx, metrics());
    load(client, 16);

    assert!(wait_until(Duration::from_secs(5), || mock.now() == 4).await);
    mock.reset_max();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(mock.max(), 4, "max_streams = 4");
    assert_eq!(throttle.limit(), 4);

    write_control(&control_path, "max_streams = 2\n");
    assert!(wait_until(Duration::from_secs(5), || throttle.limit() == 2).await);
    assert!(wait_until(Duration::from_secs(5), || mock.now() <= 2).await);
    mock.reset_max();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(mock.max() <= 2, "max_streams = 2, saw {}", mock.max());

    write_control(&control_path, "max_streams = 8\n");
    assert!(wait_until(Duration::from_secs(5), || mock.now() == 8).await);

    write_control(&control_path, "max_streams = 20\n");
    mock.reset_max();
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(throttle.limit(), 8, "20 is clamped to max_streams_cap 8");
    assert!(mock.max() <= 8, "never above the cap, saw {}", mock.max());
}

/// `archive_client` reads control.toml from the config's control_path and starts at its value.
#[tokio::test]
async fn archive_client_starts_from_config_control_path() {
    let dir = tempfile::tempdir().unwrap();
    write_control(&dir.path().join("control.toml"), "max_streams = 3\n");
    let cfg = config(dir.path(), "max_streams_cap = 8\nstart_streams = 4\n");
    let (_client, throttle, _bytes) = live::archive_client(&cfg, metrics()).unwrap();
    assert!(wait_until(Duration::from_secs(2), || throttle.limit() == 3).await);
}

#[cfg(feature = "fault")]
mod fault {
    use super::*;

    /// `fault_429_secs` sits under the throttle in the wired client, so injected 429s halve streams
    /// and the archive (mock) is not called during the burst.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn injected_429s_reach_the_throttle_through_the_wired_client() {
        let dir = tempfile::tempdir().unwrap();
        let control_path = dir.path().join("control.toml");
        write_control(&control_path, "max_streams = 4\n");
        let mock = Mock::new(10);
        let rx = control::watch(control_path.clone(), Duration::from_millis(50));
        let (client, throttle) = live::throttled_client(mock.clone(), 8, 4, rx, metrics());
        load(client, 8);
        assert!(wait_until(Duration::from_secs(5), || mock.now() == 4).await);

        write_control(&control_path, "max_streams = 4\nfault_429_secs = 3\n");
        assert!(wait_until(Duration::from_secs(5), || throttle.limit() <= 2).await);
        let calls = mock.0.calls.load(Ordering::SeqCst);
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(
            mock.0.calls.load(Ordering::SeqCst),
            calls,
            "no archive call during the burst"
        );
    }
}
