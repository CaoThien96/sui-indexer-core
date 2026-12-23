//! Unit 4 (plan.md): runtime stream control, library part. A mock IngestionClientTrait with
//! scripted latency and 429s drives the throttle wrapper; control.toml drives the ceiling.

use std::collections::VecDeque;
use std::io::Write as _;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;
use std::time::Duration;
use std::time::Instant;

use async_trait::async_trait;
use sui_indexer_alt_framework::ingestion::ingestion_client::CheckpointError;
use sui_indexer_alt_framework::ingestion::ingestion_client::CheckpointResult;
use sui_indexer_alt_framework::ingestion::ingestion_client::IngestionClientTrait;
use sui_indexer_alt_framework::types::digests::ChainIdentifier;
use sui_indexer_alt_framework::types::test_checkpoint_data_builder::TestCheckpointBuilder;
use suix::control;
use suix::throttle::Throttle;
use suix::throttle::Throttled;

/// What the mock does on one fetch.
#[derive(Clone, Copy)]
enum Step {
    Ok,
    TooMany,
    /// Any other fetch failure (spec C5-A: halve on any 429 or fetch error).
    FetchError,
}

/// Mock archive client: every fetch sleeps `latency`, then answers the next scripted step
/// (Ok once the script is empty). Tracks the in-flight count and its maximum.
struct MockState {
    latency: Duration,
    script: Mutex<VecDeque<Step>>,
    in_flight: AtomicUsize,
    max_in_flight: AtomicUsize,
    calls: AtomicUsize,
}

/// Cloneable handle; clones share the counters.
#[derive(Clone)]
struct Mock(Arc<MockState>);

impl std::ops::Deref for Mock {
    type Target = MockState;
    fn deref(&self) -> &MockState {
        &self.0
    }
}

impl Mock {
    fn new(latency_ms: u64, script: Vec<Step>) -> Self {
        Mock(Arc::new(MockState {
            latency: Duration::from_millis(latency_ms),
            script: Mutex::new(script.into()),
            in_flight: AtomicUsize::new(0),
            max_in_flight: AtomicUsize::new(0),
            calls: AtomicUsize::new(0),
        }))
    }
    fn reset_max(&self) {
        self.max_in_flight
            .store(self.in_flight.load(Ordering::SeqCst), Ordering::SeqCst);
    }
    fn max(&self) -> usize {
        self.max_in_flight.load(Ordering::SeqCst)
    }
    fn now(&self) -> usize {
        self.in_flight.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl IngestionClientTrait for Mock {
    async fn chain_id(&self) -> anyhow::Result<ChainIdentifier> {
        Ok(ChainIdentifier::default())
    }

    async fn checkpoint(&self, checkpoint: u64) -> CheckpointResult {
        let n = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
        self.max_in_flight.fetch_max(n, Ordering::SeqCst);
        self.calls.fetch_add(1, Ordering::SeqCst);
        tokio::time::sleep(self.latency).await;
        let step = self.script.lock().unwrap().pop_front().unwrap_or(Step::Ok);
        self.in_flight.fetch_sub(1, Ordering::SeqCst);
        match step {
            Step::Ok => Ok(TestCheckpointBuilder::new(checkpoint).build_checkpoint()),
            // The shape old spec M6 saw from the archive: gRPC Unavailable carrying an HTTP 429.
            Step::TooMany => Err(CheckpointError::Fetch(anyhow::anyhow!(
                "status: Unavailable, message: \"HTTP status client error (429 Too Many Requests)\""
            ))),
            Step::FetchError => Err(CheckpointError::Fetch(anyhow::anyhow!(
                "error sending request: connection reset by peer"
            ))),
        }
    }

    async fn latest_checkpoint_number(&self) -> anyhow::Result<u64> {
        Ok(0)
    }
}

/// Keeps `workers` fetches running back to back until the returned flag is set.
fn load<C: IngestionClientTrait + 'static>(
    client: Arc<Throttled<C>>,
    workers: usize,
) -> Arc<std::sync::atomic::AtomicBool> {
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    for w in 0..workers {
        let client = client.clone();
        let stop = stop.clone();
        tokio::spawn(async move {
            let mut cp = w as u64 * 1_000_000;
            while !stop.load(Ordering::SeqCst) {
                let _ = client.checkpoint(cp).await;
                cp += 1;
            }
        });
    }
    stop
}

async fn wait_until(limit: Duration, mut f: impl FnMut() -> bool) -> Option<Duration> {
    let start = Instant::now();
    while start.elapsed() <= limit {
        if f() {
            return Some(start.elapsed());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    None
}

/// Captures tracing output written on the test thread.
#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);
impl std::io::Write for Captured {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
impl Captured {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn in_flight_never_exceeds_min_of_control_and_cap() {
    // control 5 under cap 8
    let mock = Mock::new(20, vec![]);
    let throttle = Throttle::new(8, 8);
    throttle.set_control(Some(5), false);
    let client = Arc::new(Throttled::new(mock.clone(), throttle.clone()));
    let stop = load(client, 32);
    tokio::time::sleep(Duration::from_millis(600)).await;
    stop.store(true, Ordering::SeqCst);
    assert_eq!(mock.max(), 5, "control 5 under cap 8");

    // control 20 over cap 3
    let mock = Mock::new(20, vec![]);
    let throttle = Throttle::new(3, 3);
    throttle.set_control(Some(20), false);
    let client = Arc::new(Throttled::new(mock.clone(), throttle.clone()));
    let stop = load(client, 32);
    tokio::time::sleep(Duration::from_millis(600)).await;
    stop.store(true, Ordering::SeqCst);
    assert_eq!(mock.max(), 3, "cap 3 under control 20");
    assert!(throttle.in_flight() <= 3);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn control_8_to_2_takes_effect_within_10_s() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("control.toml");
    std::fs::write(&path, "max_streams = 8\n").unwrap();

    let mock = Mock::new(50, vec![]);
    let throttle = Throttle::new(8, 4);
    let rx = control::watch(path.clone(), control::POLL_INTERVAL);
    throttle.follow(rx);
    let client = Arc::new(Throttled::new(mock.clone(), throttle.clone()));
    let stop = load(client, 16);

    assert!(
        wait_until(Duration::from_secs(3), || mock.now() == 8)
            .await
            .is_some(),
        "control 8 reaches 8 streams"
    );

    let mut f = std::fs::File::create(&path).unwrap();
    f.write_all(b"max_streams = 2\n").unwrap();
    drop(f);
    // control.rs re-reads every 5 s, so the new ceiling lands within 10 s of the write (spec C5-A);
    // running fetches then finish within one fetch latency (50 ms).
    let written = Instant::now();
    let took = wait_until(Duration::from_secs(12), || throttle.limit() == 2)
        .await
        .expect("control 2 never took effect");
    assert!(
        took < Duration::from_secs(10),
        "control 2 took {took:?}, not within 10 s"
    );
    assert!(
        wait_until(Duration::from_millis(500), || mock.now() <= 2)
            .await
            .is_some(),
        "running fetches drain to 2 within one fetch latency"
    );
    let took = written.elapsed();
    mock.reset_max();
    tokio::time::sleep(Duration::from_millis(300)).await;
    stop.store(true, Ordering::SeqCst);
    assert!(
        mock.max() <= 2,
        "after the change at most 2 in flight, saw {}",
        mock.max()
    );
    eprintln!("control 8 -> 2 took {took:?}");
}

#[tokio::test]
async fn control_20_with_cap_8_is_clamped_and_logged() {
    let out = Captured::default();
    let w = out.clone();
    let sub = tracing_subscriber::fmt()
        .with_writer(move || w.clone())
        .with_ansi(false)
        .finish();
    let _g = tracing::subscriber::set_default(sub);

    let throttle = Throttle::new(8, 4);
    throttle.set_control(Some(20), false);
    assert_eq!(throttle.limit(), 8);
    let text = out.text();
    assert!(text.contains("streams=8 reason=cap"), "log was: {text}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_429_halves_concurrency() {
    let mock = Mock::new(0, vec![Step::TooMany]);
    let throttle = Throttle::new(8, 8);
    let client = Throttled::new(mock.clone(), throttle.clone());
    assert!(
        client.checkpoint(1).await.is_err(),
        "the 429 is passed through for the framework to retry"
    );
    assert_eq!(throttle.limit(), 4);

    let mock = Mock::new(0, vec![Step::TooMany, Step::TooMany]);
    let throttle = Throttle::new(8, 8);
    let client = Throttled::new(mock.clone(), throttle.clone());
    let _ = client.checkpoint(1).await;
    let _ = client.checkpoint(2).await;
    assert_eq!(throttle.limit(), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn any_fetch_error_halves_concurrency() {
    let mock = Mock::new(0, vec![Step::FetchError]);
    let throttle = Throttle::new(8, 8);
    let client = Throttled::new(mock.clone(), throttle.clone());
    assert!(
        client.checkpoint(1).await.is_err(),
        "the error is passed through for the framework to retry"
    );
    assert_eq!(throttle.limit(), 4, "a non-429 fetch error halves too");

    // A checkpoint that is not there yet is the live tip, not a failing fetch: no change.
    let throttle = Throttle::new(8, 8);
    let client = Throttled::new(MockNotFound, throttle.clone());
    assert!(client.checkpoint(1).await.is_err());
    assert_eq!(throttle.limit(), 8, "NotFound is not a fetch error");
}

struct MockNotFound;

#[async_trait]
impl IngestionClientTrait for MockNotFound {
    async fn chain_id(&self) -> anyhow::Result<ChainIdentifier> {
        Ok(ChainIdentifier::default())
    }

    async fn checkpoint(&self, _checkpoint: u64) -> CheckpointResult {
        Err(CheckpointError::NotFound)
    }

    async fn latest_checkpoint_number(&self) -> anyhow::Result<u64> {
        Ok(0)
    }
}

#[tokio::test]
async fn five_hundred_clean_fetches_add_one() {
    let mock = Mock::new(0, vec![]);
    let throttle = Throttle::new(8, 4);
    let client = Throttled::new(mock.clone(), throttle.clone());
    for cp in 0..499 {
        client.checkpoint(cp).await.unwrap();
    }
    assert_eq!(throttle.limit(), 4, "499 clean fetches do not grow");
    client.checkpoint(499).await.unwrap();
    assert_eq!(throttle.limit(), 5, "the 500th clean fetch adds 1");

    // Growth stops at min(control, cap).
    throttle.set_control(Some(5), false);
    for cp in 500..1000 {
        client.checkpoint(cp).await.unwrap();
    }
    assert_eq!(throttle.limit(), 5);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn at_one_continued_429s_pause_60_s() {
    let mock = Mock::new(0, vec![Step::TooMany]);
    let throttle = Throttle::new(8, 1);
    let client = Arc::new(Throttled::new(mock.clone(), throttle.clone()));
    let _ = client.checkpoint(1).await;
    assert_eq!(throttle.limit(), 1, "never below 1");
    let left = throttle
        .pause_remaining()
        .expect("a 429 at 1 stream pauses");
    assert!(
        left > Duration::from_secs(59) && left <= Duration::from_secs(60),
        "pause is 60 s, {left:?} left"
    );
    let calls = mock.calls.load(Ordering::SeqCst);
    let c = client.clone();
    let blocked = tokio::time::timeout(
        Duration::from_millis(500),
        async move { c.checkpoint(2).await },
    )
    .await;
    assert!(blocked.is_err(), "no fetch starts during the pause");
    assert_eq!(mock.calls.load(Ordering::SeqCst), calls);

    // Same rule with a short pause: fetching resumes at 1 stream once it ends.
    let mock = Mock::new(0, vec![Step::TooMany]);
    let throttle = Throttle::with_pause(8, 1, Duration::from_millis(300));
    let client = Throttled::new(mock.clone(), throttle.clone());
    let _ = client.checkpoint(1).await;
    let t = Instant::now();
    client.checkpoint(2).await.unwrap();
    assert!(
        t.elapsed() >= Duration::from_millis(250),
        "resumed after {:?}",
        t.elapsed()
    );
    assert_eq!(throttle.limit(), 1);
    assert!(throttle.pause_remaining().is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn paused_drains_to_zero_in_flight() {
    let mock = Mock::new(100, vec![]);
    let throttle = Throttle::new(8, 8);
    let client = Arc::new(Throttled::new(mock.clone(), throttle.clone()));
    let stop = load(client, 16);
    assert!(
        wait_until(Duration::from_secs(2), || mock.now() == 8)
            .await
            .is_some()
    );

    throttle.set_control(None, true);
    assert!(
        wait_until(Duration::from_secs(2), || mock.now() == 0
            && throttle.in_flight() == 0)
        .await
        .is_some(),
        "paused must drain to 0 in flight"
    );
    mock.reset_max();
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(mock.max(), 0, "nothing starts while paused");

    throttle.set_control(None, false);
    assert!(
        wait_until(Duration::from_secs(2), || mock.now() > 0)
            .await
            .is_some(),
        "unpause resumes"
    );
    stop.store(true, Ordering::SeqCst);
}

#[test]
fn control_file_parses_every_key_and_a_missing_file_is_default() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("control.toml");
    let c = control::read(&path).unwrap();
    assert_eq!(c, control::Control::default());
    std::fs::write(
        &path,
        "max_streams = 3\npaused = true\nfault_429_secs = 120\nfault_slow_write_ms = 3000\n",
    )
    .unwrap();
    let c = control::read(&path).unwrap();
    assert_eq!(c.max_streams, Some(3));
    assert!(c.paused);
    assert_eq!(c.fault_429_secs, Some(120));
    assert_eq!(c.fault_slow_write_ms, Some(3000));
    std::fs::write(&path, "max_stream = 3\n").unwrap();
    assert!(
        control::read(&path).is_err(),
        "a typo is an error, not ignored"
    );
}

#[test]
fn the_example_control_file_parses() {
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../config/control.example.toml");
    assert!(path.exists(), "config/control.example.toml is missing");
    control::read(&path).expect("config/control.example.toml parses via control::read");
}

#[cfg(feature = "fault")]
mod fault {
    use super::*;
    use suix::fault::Fault;
    use suix::fault::FaultClient;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn fault_429_secs_injects_429s_the_throttle_halves_on() {
        let mock = Mock::new(0, vec![]);
        let fault = Fault::new();
        fault.apply(&control::Control {
            fault_429_secs: Some(1),
            ..Default::default()
        });
        let throttle = Throttle::new(8, 8);
        let client = Throttled::new(
            FaultClient::new(mock.clone(), fault.clone()),
            throttle.clone(),
        );
        let err = client.checkpoint(1).await.unwrap_err();
        assert!(
            suix::throttle::is_429(&err),
            "injected error has the 429 shape: {err}"
        );
        assert_eq!(throttle.limit(), 4);
        assert_eq!(
            mock.calls.load(Ordering::SeqCst),
            0,
            "the archive is not called during the burst"
        );

        tokio::time::sleep(Duration::from_millis(1100)).await;
        client.checkpoint(2).await.unwrap();
        assert_eq!(
            mock.calls.load(Ordering::SeqCst),
            1,
            "burst over after fault_429_secs"
        );
    }

    #[tokio::test]
    async fn fault_slow_write_ms_delays_writes() {
        let fault = Fault::new();
        fault.apply(&control::Control {
            fault_slow_write_ms: Some(200),
            ..Default::default()
        });
        let t = Instant::now();
        fault.slow_write().await;
        assert!(t.elapsed() >= Duration::from_millis(200));
        fault.apply(&control::Control::default());
        let t = Instant::now();
        fault.slow_write().await;
        assert!(t.elapsed() < Duration::from_millis(50));
    }
}
