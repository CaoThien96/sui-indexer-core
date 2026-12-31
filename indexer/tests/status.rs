//! Unit status (monitoring-dashboard plan.md unit 1, spec "Status file"): fetch counters in
//! Throttle::run, the per-process status file, the exit record, the
//! last-error tracing layer and the archive byte counter. None of it may stop or change indexing.
//! (File: _suix/status-ROLE.json.)

use std::path::Path;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
use std::time::Duration;

use async_trait::async_trait;
use sui_http::bytes::Bytes;
use sui_http::middleware::callback::MakeCallbackHandler;
use sui_http::middleware::callback::ResponseHandler;
use sui_indexer_alt_framework::ingestion::ingestion_client::CheckpointError;
use sui_indexer_alt_framework::ingestion::ingestion_client::CheckpointResult;
use sui_indexer_alt_framework::ingestion::ingestion_client::IngestionClient;
use sui_indexer_alt_framework::ingestion::ingestion_client::IngestionClientTrait;
use sui_indexer_alt_framework::metrics::IngestionMetrics;
use sui_indexer_alt_framework::types::digests::ChainIdentifier;
use sui_indexer_alt_framework::types::test_checkpoint_data_builder::TestCheckpointBuilder;
use suix::cap;
use suix::cap::DiskCheck;
use suix::cap::FreeSpace;
use suix::cap::Stop;
use suix::config::Config;
use suix::live;
use suix::status;
use suix::status::ByteCount;
use suix::status::LastErrorLayer;
use suix::status::LastErrors;
use suix::status::ProcState;
use suix::status::Role;
use suix::status::Status;
use suix::status::StatusV1;
use suix::store::FsStore;
use suix::store::State;
use suix::throttle::Throttle;
use tracing_subscriber::layer::SubscriberExt as _;

// ---------- helpers ----------

fn ok() -> CheckpointResult {
    Ok(TestCheckpointBuilder::new(1).build_checkpoint())
}

/// The archive's 429 shape (same text as tests/throttle.rs).
fn too_many() -> CheckpointResult {
    Err(CheckpointError::Fetch(anyhow::anyhow!(
        "status: Unavailable, message: \"HTTP status client error (429 Too Many Requests)\""
    )))
}

fn fetch_error() -> CheckpointResult {
    Err(CheckpointError::Fetch(anyhow::anyhow!(
        "error sending request: connection reset by peer"
    )))
}

fn read_status(path: &Path) -> StatusV1 {
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}

/// A store with _suix/ (as live leaves it) and state.json.
fn temp_store(dir: &Path) -> FsStore {
    let store = FsStore::open(dir).unwrap();
    store
        .write_state(&State {
            chain_id: "test".into(),
            l0: 1000,
            floor: Some(700),
            floor_time: "2024-10-14T00:00:00Z".into(),
        })
        .unwrap();
    store
}

/// Captures what the code under test logs (fmt layer) and its last WARN/ERROR (status layer).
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

// ---------- (a) fetch counters ----------

/// 3 Ok, 2 429s, 1 other fetch error, 1 NotFound: ok=3, 429=2, err=1 (NotFound counts nowhere),
/// and AIMD moves exactly as today: 8 8 8, halve 4, halve 2, halve 1, NotFound leaves 1.
#[tokio::test]
async fn throttle_run_counts_ok_429_and_fetch_errors_and_aimd_is_unchanged() {
    let throttle = Throttle::new(8, 8);
    let steps: Vec<fn() -> CheckpointResult> =
        vec![ok, ok, ok, too_many, too_many, fetch_error, || {
            Err(CheckpointError::NotFound)
        }];
    let mut limits = vec![];
    for step in steps {
        let _ = throttle.run(async move { step() }).await;
        limits.push(throttle.limit());
    }
    assert_eq!(limits, vec![8, 8, 8, 4, 2, 1, 1], "AIMD sequence");
    assert!(
        throttle.pause_remaining().is_none(),
        "no pause: 1 was reached by a halving"
    );
    let c = throttle.counters();
    assert_eq!(
        (c.fetch_ok_total, c.fetch_429_total, c.fetch_err_total),
        (3, 2, 1)
    );
    assert_eq!(throttle.ceiling(), 8);
    assert!(!throttle.paused());
    assert_eq!(throttle.last_control(), None);
    throttle.set_control(Some(3), true);
    assert_eq!(throttle.last_control(), Some((Some(3), true)));
    assert!(throttle.paused());
    assert_eq!(throttle.ceiling(), 3);
}

// ---------- (b) the writer ----------

/// The periodic writer leaves a parseable v1 file whose updated_at advances.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn writer_keeps_a_fresh_v1_status_file() {
    let dir = tempfile::tempdir().unwrap();
    temp_store(dir.path());
    let path = status::status_path(dir.path(), Role::Live);
    let st = Status::new(dir.path(), Role::Live);
    st.set_archive(Throttle::new(8, 4), Arc::new(AtomicU64::new(0)));
    let writer = st.spawn(status::WRITE_EVERY);

    tokio::time::sleep(Duration::from_millis(1200)).await;
    let first = read_status(&path);
    tokio::time::sleep(Duration::from_millis(1300)).await;
    let second = read_status(&path);
    assert_eq!(second.v, 1);
    assert_eq!(second.role, Role::Live);
    assert_eq!(second.pid, std::process::id());
    assert_eq!(second.state, ProcState::Running);
    assert!(second.exit.is_none());
    assert!(
        second.updated_at_ms > first.updated_at_ms,
        "updated_at advances"
    );
    assert!(second.started_at_ms <= first.updated_at_ms);
    let archive = second.archive.expect("archive section");
    assert_eq!(
        (archive.streams, archive.ceiling, archive.in_flight),
        (4, 8, 0)
    );
    assert!(!writer.is_finished(), "the writer keeps running");
    writer.abort();
}

/// 200 writes: no ".tmp-" name ever appears (02-kill9.sh fails on one), and a reader looping
/// 1,000 times always parses a whole file.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn writes_are_atomic_and_never_use_a_tmp_name() {
    let dir = tempfile::tempdir().unwrap();
    temp_store(dir.path());
    let path = status::status_path(dir.path(), Role::Backfill);
    let st = Status::new(dir.path(), Role::Backfill);
    st.write().unwrap();

    let done = Arc::new(AtomicBool::new(false));
    let tmp_seen = Arc::new(AtomicBool::new(false));
    let scanner = {
        let (dir, done, tmp_seen) = (dir.path().to_path_buf(), done.clone(), tmp_seen.clone());
        std::thread::spawn(move || {
            while !done.load(Ordering::SeqCst) {
                for sub in [dir.clone(), dir.join("_suix")] {
                    for e in std::fs::read_dir(&sub).unwrap().flatten() {
                        if e.file_name().to_string_lossy().contains(".tmp-") {
                            tmp_seen.store(true, Ordering::SeqCst);
                        }
                    }
                }
            }
        })
    };
    let reader = {
        let path = path.clone();
        std::thread::spawn(move || {
            for _ in 0..1000 {
                let bytes = std::fs::read(&path).unwrap();
                let s: StatusV1 = serde_json::from_slice(&bytes)
                    .unwrap_or_else(|e| panic!("partial file ({e}): {bytes:?}"));
                assert_eq!(s.v, 1);
            }
        })
    };
    for i in 0..200 {
        st.set_chunk(Some(status::ChunkStatus {
            lo: i,
            hi: i + 10,
            resume_from: i,
        }));
        st.write().unwrap();
    }
    reader.join().unwrap();
    done.store(true, Ordering::SeqCst);
    scanner.join().unwrap();
    assert!(!tmp_seen.load(Ordering::SeqCst), "a .tmp- name appeared");
    let last = read_status(&path);
    assert_eq!(last.backfill.unwrap().chunk.unwrap().lo, 199);
}

// ---------- (c) exit record ----------

/// finish(reason) writes state=exited once; a second call and the periodic writer change nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn finish_writes_the_exit_record_once() {
    let dir = tempfile::tempdir().unwrap();
    temp_store(dir.path());
    let path = status::status_path(dir.path(), Role::Live);
    let st = Status::new(dir.path(), Role::Live);
    let writer = st.spawn(Duration::from_millis(20));
    tokio::time::sleep(Duration::from_millis(100)).await;

    st.finish("disk: store_bytes 10 >= store_max_bytes 9");
    let first = read_status(&path);
    assert_eq!(first.state, ProcState::Exited);
    let exit = first.exit.clone().expect("exit record");
    assert_eq!(exit.reason, "disk: store_bytes 10 >= store_max_bytes 9");

    st.finish("error: second call");
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        read_status(&path),
        first,
        "second finish and the writer are no-ops"
    );
    assert!(
        tokio::time::timeout(Duration::from_secs(2), writer)
            .await
            .is_ok(),
        "the writer stops after finish"
    );
}

// ---------- (d) last-error layer ----------

/// A WARN then an ERROR: last_error is the ERROR, cut to 500 characters. INFO is ignored.
#[test]
fn last_error_layer_keeps_the_last_warn_or_error_cut_to_500_chars() {
    let errors = LastErrors::default();
    let subscriber = tracing_subscriber::registry().with(LastErrorLayer::new(errors.clone()));
    tracing::subscriber::with_default(subscriber, || {
        tracing::warn!("first a warning");
        assert_eq!(errors.get().unwrap().level, "WARN");
        tracing::error!(lo = 5, "{}", "é".repeat(800));
        tracing::info!("info is not an error");
    });
    let last = errors.get().expect("last error");
    assert_eq!(last.level, "ERROR");
    assert_eq!(last.message.chars().count(), 500);
    assert!(last.message.starts_with("éé"), "{}", last.message);
    assert!(last.at_ms > 0);
}

// ---------- (e) a failing status write never stops anything ----------

/// Unwritable _suix/ (chmod 0500, and a directory in the way for good measure): the writer logs a
/// WARN and keeps going, and writes again once the directory is writable.
#[tokio::test]
async fn unwritable_suix_dir_logs_and_the_writer_keeps_going() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = tempfile::tempdir().unwrap();
    temp_store(dir.path());
    let suix_dir = dir.path().join("_suix");
    let path = status::status_path(dir.path(), Role::Live);
    std::fs::create_dir(&path).unwrap();
    std::fs::set_permissions(&suix_dir, std::fs::Permissions::from_mode(0o500)).unwrap();

    let logs = Captured::default();
    let errors = LastErrors::default();
    let w = logs.clone();
    let subscriber = tracing_subscriber::registry()
        .with(tracing_subscriber::fmt::layer().with_writer(move || w.clone()))
        .with(LastErrorLayer::new(errors.clone()));
    let _guard = tracing::subscriber::set_default(subscriber);

    let st = Status::new(dir.path(), Role::Live);
    let writer = st.spawn(Duration::from_millis(20));
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!writer.is_finished(), "the writer keeps going");
    let text = logs.text();
    assert_eq!(
        text.matches("status write failed").count(),
        1,
        "one WARN per minute, not one per try:\n{text}"
    );
    assert_eq!(errors.get().unwrap().level, "WARN");

    std::fs::set_permissions(&suix_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::remove_dir(&path).unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        read_status(&path).state,
        ProcState::Running,
        "retried and written"
    );
    writer.abort();
}

/// Mock archive: every checkpoint exists (as tests/cap.rs).
struct Mock;

#[async_trait]
impl IngestionClientTrait for Mock {
    async fn chain_id(&self) -> anyhow::Result<ChainIdentifier> {
        Ok(ChainIdentifier::default())
    }
    async fn checkpoint(&self, checkpoint: u64) -> CheckpointResult {
        tokio::time::sleep(Duration::from_millis(1)).await;
        Ok(TestCheckpointBuilder::new(checkpoint).build_checkpoint())
    }
    async fn latest_checkpoint_number(&self) -> anyhow::Result<u64> {
        Ok(u64::MAX / 2)
    }
}

struct Plenty;
impl FreeSpace for Plenty {
    fn free_bytes(&self, _dir: &Path) -> anyhow::Result<u64> {
        Ok(1_000_000_000_000)
    }
}

/// live::run_with on a fixture store with the process status installed and its file blocked:
/// live indexes on and ends the way it always does (here: store_max_bytes), not on the status.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_failing_status_write_does_not_stop_live() {
    let dir = tempfile::tempdir().unwrap();
    let store_dir = dir.path().join("store");
    let store = temp_store(&store_dir);
    for n in 1000..1010 {
        store.put_blob(n, &[7u8; 3_000]).unwrap();
    }
    let start = cap::recount(&store, 1000).unwrap().total();
    let store_max = start + 20_000;
    let backfill_max = start - 1;
    let cfg_path = dir.path().join("suix.toml");
    std::fs::write(
        &cfg_path,
        format!(
            "store_dir = \"store\"\narchive_url = \"http://127.0.0.1:9\"\nfullnode_url = \"http://127.0.0.1:9\"\nstore_max_bytes = {store_max}\nbackfill_max_bytes = {backfill_max}\nmin_free_bytes = 0\nlive_min_free_bytes = 0\n"
        ),
    )
    .unwrap();
    let cfg = Config::load(&cfg_path).unwrap();
    // The status file cannot be written: a directory sits at its path.
    let path = status::status_path(&store_dir, Role::Live);
    std::fs::create_dir(&path).unwrap();
    let st = status::install(Status::new(&store_dir, Role::Live));
    let writer = st.spawn(Duration::from_millis(20));

    let client = IngestionClient::from_trait(
        Arc::new(Mock),
        IngestionMetrics::new(None, &prometheus::Registry::new()),
    );
    let disk = DiskCheck {
        free: Arc::new(Plenty),
        every: Duration::from_millis(20),
    };
    let end = tokio::time::timeout(
        Duration::from_secs(120),
        live::run_with(&cfg, store.clone(), 1000, client, None, disk),
    )
    .await
    .expect("live ends on its own")
    .expect("live does not fail");
    assert!(
        matches!(end, live::LiveEnd::Disk(Stop::Bytes { max, .. }) if max == store_max),
        "{end:?}"
    );
    assert!(path.is_dir(), "the status file was never written");
    assert!(!writer.is_finished(), "the writer kept going");
    let live_bytes = st
        .snapshot()
        .live
        .expect("live publishes live_bytes")
        .live_bytes;
    assert!(live_bytes > 30_000, "live_bytes {live_bytes}");
    writer.abort();
}

// ---------- (f) archive byte counter ----------

/// A response body of N bytes (in frames) through the byte-count handler adds N to bytes_total.
#[test]
fn byte_count_layer_adds_the_response_body_bytes() {
    let total = Arc::new(AtomicU64::new(0));
    let make = ByteCount::new(total.clone());
    let (parts, ()) = sui_http::http::Request::new(()).into_parts();
    let ((), mut first) = make.make_handler(&parts);
    let body = vec![0u8; 70_000];
    for frame in body.chunks(16_384) {
        first.on_body_chunk(&Bytes::copy_from_slice(frame));
    }
    assert_eq!(total.load(Ordering::Relaxed), 70_000);
    let ((), mut second) = make.make_handler(&parts);
    second.on_body_chunk(&Bytes::from_static(b"abc"));
    second.on_end_of_stream(None);
    assert_eq!(
        total.load(Ordering::Relaxed),
        70_003,
        "bytes_total is per process"
    );
}

// ---------- (j) archive bytes in the status ----------

/// set_archive(throttle, bytes) reports the byte counter as archive.bytes_total, in snapshot() and
/// in the written file.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn set_archive_reports_the_byte_counter_as_bytes_total() {
    let dir = tempfile::tempdir().unwrap();
    temp_store(dir.path());
    let path = status::status_path(dir.path(), Role::Live);
    let st = Status::new(dir.path(), Role::Live);
    st.set_archive(Throttle::new(8, 4), Arc::new(AtomicU64::new(1234)));
    let archive = st.snapshot().archive.expect("archive section");
    assert_eq!(archive.bytes_total, 1234);

    let writer = st.spawn(status::WRITE_EVERY);
    tokio::time::sleep(Duration::from_millis(1200)).await;
    writer.abort();
    let written = read_status(&path)
        .archive
        .expect("archive section in the file");
    assert_eq!(written.bytes_total, 1234);
}
