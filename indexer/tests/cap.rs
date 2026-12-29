//! Unit 5 (plan.md:69-72, spec R7 and "Disk cap"): store bytes recounted from disk at start (N1),
//! then tracked as sum(chunks.tsv) + live_bytes + files of started, unfinished chunks; backfill stops
//! at backfill_max_bytes or min_free_bytes; live keeps going past backfill_max_bytes and stops at
//! store_max_bytes or live_min_free_bytes; nothing is ever deleted. Free space goes through the
//! `FreeSpace` seam so low-disk cases run without filling a real disk.

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;
use std::time::Duration;

use async_trait::async_trait;
use sui_indexer_alt_framework::ingestion::ingestion_client::CheckpointResult;
use sui_indexer_alt_framework::ingestion::ingestion_client::IngestionClient;
use sui_indexer_alt_framework::ingestion::ingestion_client::IngestionClientTrait;
use sui_indexer_alt_framework::metrics::IngestionMetrics;
use sui_indexer_alt_framework::types::digests::ChainIdentifier;
use sui_indexer_alt_framework::types::test_checkpoint_data_builder::TestCheckpointBuilder;
use suix::backfill;
use suix::cap;
use suix::cap::DiskCheck;
use suix::cap::FreeSpace;
use suix::cap::Limits;
use suix::cap::Stop;
use suix::cap::StoreBytes;
use suix::chunks;
use suix::config::Config;
use suix::coverage;
use suix::live;
use suix::store::FsStore;
use suix::store::State;

const GB: u64 = 1_000_000_000;

// ---------- helpers ----------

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

fn state(l0: u64, floor: u64) -> State {
    State {
        chain_id: "test".into(),
        l0,
        floor: Some(floor),
        floor_time: "2024-10-14T00:00:00Z".into(),
    }
}

fn put(store: &FsStore, seq: u64, len: usize) {
    store.put_blob(seq, &vec![seq as u8; len]).unwrap();
}

/// A watermark file for chunk `lo`, as the framework leaves it after committing up to `hi`.
fn chunk_watermark(store: &FsStore, lo: u64, hi: Option<u64>) {
    let hi = hi.map_or("null".to_string(), |h| h.to_string());
    std::fs::write(
        store.watermark_path(&format!("checkpoint_blob@bf-{lo}")),
        format!(
            "{{\"epoch_hi_inclusive\":0,\"checkpoint_hi_inclusive\":{hi},\"tx_hi\":0,\"timestamp_ms_hi_inclusive\":0,\"reader_lo\":{lo},\"pruner_hi\":{lo},\"pruner_timestamp_ms\":0}}"
        ),
    )
    .unwrap();
}

fn finished(store: &FsStore, lo: u64, hi: u64) {
    let bytes = (lo..=hi).map(|n| store.blob_len(n).unwrap().unwrap()).sum();
    chunks::append_finished(
        store.root(),
        &chunks::Finished {
            lo,
            hi,
            bytes,
            finished_at: "2026-12-23T00:00:00Z".into(),
        },
    )
    .unwrap();
}

/// Sum of the sizes of every final blob file (temps excluded): the truth on disk.
fn disk_bytes(store: &FsStore) -> u64 {
    store
        .list_blobs()
        .unwrap()
        .into_iter()
        .map(|n| store.blob_len(n).unwrap().unwrap())
        .sum()
}

fn blob_set(store: &FsStore) -> BTreeSet<u64> {
    store.list_blobs().unwrap().into_iter().collect()
}

fn watermark(store: &FsStore, key: &str) -> Option<u64> {
    store
        .read_watermark(key)
        .unwrap()
        .and_then(|w| w.checkpoint_hi_inclusive)
}

/// Free space under test control: `high` until the store holds `low_after` blobs, then `low`.
struct FakeFree {
    high: u64,
    low: u64,
    low_after: usize,
    calls: AtomicUsize,
}

impl FakeFree {
    fn constant(free: u64) -> Arc<Self> {
        Arc::new(Self {
            high: free,
            low: free,
            low_after: usize::MAX,
            calls: AtomicUsize::new(0),
        })
    }
    fn drops_after(blobs: usize, high: u64, low: u64) -> Arc<Self> {
        Arc::new(Self {
            high,
            low,
            low_after: blobs,
            calls: AtomicUsize::new(0),
        })
    }
}

impl FreeSpace for FakeFree {
    fn free_bytes(&self, dir: &Path) -> anyhow::Result<u64> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let blobs = std::fs::read_dir(dir)?
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().ends_with(".binpb.zst"))
            .count();
        Ok(if blobs >= self.low_after {
            self.low
        } else {
            self.high
        })
    }
}

fn disk(free: Arc<FakeFree>) -> DiskCheck {
    DiskCheck {
        free,
        every: Duration::from_millis(20),
    }
}

/// Mock archive: every checkpoint exists; counts fetches.
#[derive(Clone)]
struct Mock {
    latency: Duration,
    calls: Arc<AtomicU64>,
}

impl Mock {
    fn new(latency_ms: u64) -> Self {
        Self {
            latency: Duration::from_millis(latency_ms),
            calls: Arc::new(AtomicU64::new(0)),
        }
    }
    fn client(&self) -> IngestionClient {
        IngestionClient::from_trait(
            Arc::new(self.clone()),
            IngestionMetrics::new(None, &prometheus::Registry::new()),
        )
    }
}

#[async_trait]
impl IngestionClientTrait for Mock {
    async fn chain_id(&self) -> anyhow::Result<ChainIdentifier> {
        Ok(ChainIdentifier::default())
    }

    async fn checkpoint(&self, checkpoint: u64) -> CheckpointResult {
        self.calls.fetch_add(1, Ordering::SeqCst);
        tokio::time::sleep(self.latency).await;
        Ok(TestCheckpointBuilder::new(checkpoint).build_checkpoint())
    }

    async fn latest_checkpoint_number(&self) -> anyhow::Result<u64> {
        Ok(u64::MAX / 2)
    }
}

/// Store with L0 = 1000, floor 700: a finished chunk [900, 999], a started chunk [800, 899]
/// with 20 files, live files from L0, a stale (low) live_bytes counter and a temp.
fn sample_store(dir: &Path) -> FsStore {
    let store = FsStore::open(dir).unwrap();
    store.write_state(&state(1000, 700)).unwrap();
    for n in 900..=999 {
        put(&store, n, 1_000);
    }
    finished(&store, 900, 999);
    chunk_watermark(&store, 900, Some(999));
    for n in 800..820 {
        put(&store, n, 2_000);
    }
    chunk_watermark(&store, 800, Some(815));
    for n in 1000..1010 {
        put(&store, n, 3_000);
    }
    // N1: the persisted counter runs low after kill -9.
    store.write_counter("live_bytes", 9_000).unwrap();
    std::fs::write(dir.join("1010.binpb.zst.tmp-1-1"), vec![0u8; 50_000]).unwrap();
    store
}

// ---------- store bytes ----------

#[test]
fn recount_at_start_uses_file_sizes_on_disk_not_the_persisted_counter() {
    let dir = tempfile::tempdir().unwrap();
    let store = sample_store(dir.path());
    let b = cap::recount(&store, 1000).unwrap();
    assert_eq!(
        b,
        StoreBytes {
            chunks: 100 * 1_000,
            live: 10 * 3_000,
            partial: 20 * 2_000,
        }
    );
    assert_eq!(b.total(), disk_bytes(&store), "temps are not counted");
}

#[test]
fn tracked_is_chunks_tsv_plus_live_bytes_plus_partial_chunk_files() {
    let dir = tempfile::tempdir().unwrap();
    let store = sample_store(dir.path());
    let b = cap::tracked(&store, 1000, 12_345).unwrap();
    assert_eq!(
        b.chunks, 100_000,
        "finished chunk bytes come from chunks.tsv"
    );
    assert_eq!(b.live, 12_345, "live bytes are the caller's counter");
    assert_eq!(
        b.partial, 40_000,
        "files of the started chunk, including any past its watermark"
    );
    assert_eq!(b.total(), 152_345);
}

#[test]
fn a_chunk_that_finishes_moves_from_partial_to_chunks_without_double_counting() {
    let dir = tempfile::tempdir().unwrap();
    let store = sample_store(dir.path());
    let before = cap::tracked(&store, 1000, 30_000).unwrap();
    for n in 820..=899 {
        put(&store, n, 2_000);
    }
    let mid = cap::tracked(&store, 1000, 30_000).unwrap();
    assert_eq!(mid.partial, 100 * 2_000);
    finished(&store, 800, 899);
    let after = cap::tracked(&store, 1000, 30_000).unwrap();
    assert_eq!(after.partial, 0);
    assert_eq!(after.chunks, before.chunks + 200_000);
    assert_eq!(after.total(), mid.total());
    assert_eq!(after.total(), disk_bytes(&store));
}

#[test]
fn a_chunk_clipped_at_the_floor_counts_only_its_own_files() {
    // L0 = 1000, floor 700: with CHUNK_SIZE 10,000 the plan is one chunk [700, 999].
    let dir = tempfile::tempdir().unwrap();
    let store = FsStore::open(dir.path()).unwrap();
    store.write_state(&state(1000, 700)).unwrap();
    for n in 700..710 {
        put(&store, n, 500);
    }
    chunk_watermark(&store, 700, None);
    // A file at L0 belongs to live, not to the chunk.
    put(&store, 1000, 7_000);
    let b = cap::tracked(&store, 1000, 7_000).unwrap();
    assert_eq!(b.partial, 5_000);
    assert_eq!(b.live, 7_000);
    let r = cap::recount(&store, 1000).unwrap();
    assert_eq!(r, b);
}

#[test]
fn empty_store_has_zero_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let store = FsStore::open(dir.path()).unwrap();
    assert_eq!(cap::recount(&store, 0).unwrap(), StoreBytes::default());
    assert_eq!(cap::tracked(&store, 0, 0).unwrap().total(), 0);
}

// ---------- free space ----------

#[test]
fn free_bytes_reads_the_real_volume_with_statvfs() {
    let dir = tempfile::tempdir().unwrap();
    let free = cap::free_bytes(dir.path()).unwrap();
    assert!(free > 0, "a real tempdir has some free space");
    let via_trait = cap::Statvfs.free_bytes(dir.path()).unwrap();
    // Other processes write meanwhile; the two reads agree within 1 GB.
    assert!(free.abs_diff(via_trait) < GB, "{free} vs {via_trait}");
    assert!(cap::free_bytes(&dir.path().join("missing")).is_err());
}

// ---------- stop rules ----------

#[test]
fn backfill_limits_stop_at_or_over_backfill_max_and_below_min_free() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = config(dir.path(), "");
    let l = Limits::backfill(&cfg);
    assert_eq!(
        l,
        Limits {
            max_bytes: 47 * GB,
            min_free: 7 * GB
        }
    );
    assert_eq!(l.check(47 * GB - 1, 7 * GB), None);
    assert_eq!(
        l.check(47 * GB, 100 * GB),
        Some(Stop::Bytes {
            bytes: 47 * GB,
            max: 47 * GB
        })
    );
    assert_eq!(
        l.check(GB, 7 * GB - 1),
        Some(Stop::Free {
            free: 7 * GB - 1,
            min: 7 * GB
        })
    );
}

#[test]
fn live_limits_ignore_backfill_max_and_stop_at_store_max_or_live_min_free() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = config(dir.path(), "");
    let l = Limits::live(&cfg);
    assert_eq!(
        l,
        Limits {
            max_bytes: 50 * GB,
            min_free: 5 * GB
        }
    );
    assert_eq!(
        l.check(48 * GB, 6 * GB),
        None,
        "past backfill_max, live keeps going"
    );
    assert!(matches!(
        l.check(50 * GB, 100 * GB),
        Some(Stop::Bytes { .. })
    ));
    assert!(matches!(l.check(GB, 5 * GB - 1), Some(Stop::Free { .. })));
}

// ---------- backfill ----------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn backfill_at_or_over_backfill_max_starts_no_chunk_and_deletes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let store = sample_store(&dir.path().join("store"));
    let total = cap::recount(&store, 1000).unwrap().total();
    let cfg = config(
        dir.path(),
        &format!(
            "backfill_max_bytes = {total}\nstore_max_bytes = {}\nmin_free_bytes = 0\n",
            total * 2
        ),
    );
    let before = blob_set(&store);
    let mock = Mock::new(0);
    let plan = chunks::plan(1000, 700);
    let out = backfill::run_chunks(
        &cfg,
        &store,
        1000,
        &plan,
        &mock.client(),
        &disk(FakeFree::constant(100 * GB)),
    )
    .await
    .unwrap();
    assert_eq!(
        out,
        backfill::Outcome::Cap(Stop::Bytes {
            bytes: total,
            max: total
        })
    );
    assert_eq!(mock.calls.load(Ordering::SeqCst), 0, "no chunk started");
    assert_eq!(
        watermark(&store, "checkpoint_blob@bf-800"),
        Some(815),
        "untouched"
    );
    assert_eq!(blob_set(&store), before, "nothing deleted");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn backfill_low_free_cancels_the_running_chunk_commits_its_watermark_and_resumes_later() {
    let dir = tempfile::tempdir().unwrap();
    let store = FsStore::open(dir.path().join("store")).unwrap();
    store.write_state(&state(1000, 700)).unwrap();
    // Live data that must survive.
    for n in 1000..1005 {
        put(&store, n, 3_000);
    }
    let cfg = config(dir.path(), &format!("min_free_bytes = {}\n", 7 * GB));
    let plan = chunks::plan(1000, 700);
    assert_eq!(plan.len(), 1);
    let (lo, hi) = (plan[0].lo, plan[0].hi);
    let mock = Mock::new(5);

    // Free space drops below min_free_bytes once 100 blobs are stored (5 live + 95 chunk files).
    let free = FakeFree::drops_after(100, 100 * GB, 7 * GB - 1);
    let out = tokio::time::timeout(
        Duration::from_secs(120),
        backfill::run_chunks(&cfg, &store, 1000, &plan, &mock.client(), &disk(free)),
    )
    .await
    .expect("backfill stops on low free space")
    .unwrap();
    assert!(
        matches!(out, backfill::Outcome::Cap(Stop::Free { .. })),
        "{out:?}"
    );
    let wm = watermark(&store, &format!("checkpoint_blob@bf-{lo}"))
        .expect("the cancelled chunk committed its watermark");
    assert!(
        wm >= lo && wm < hi,
        "cancelled mid-chunk: wm {wm} in [{lo}, {hi})"
    );
    for n in lo..=wm {
        assert!(
            store.blob_len(n).unwrap().is_some(),
            "{n} <= watermark is stored"
        );
    }
    assert!(
        chunks::read_finished(store.root()).unwrap().is_empty(),
        "not finished"
    );
    let after_cancel = blob_set(&store);
    assert!((1000..1005).all(|n| after_cancel.contains(&n)));

    // Room again: the same chunk resumes from its watermark and finishes; nothing is deleted.
    let out = tokio::time::timeout(
        Duration::from_secs(120),
        backfill::run_chunks(
            &cfg,
            &store,
            1000,
            &plan,
            &mock.client(),
            &disk(FakeFree::constant(100 * GB)),
        ),
    )
    .await
    .expect("backfill finishes")
    .unwrap();
    assert_eq!(out, backfill::Outcome::Complete);
    let rows = chunks::read_finished(store.root()).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!((rows[0].lo, rows[0].hi), (lo, hi));
    assert!(after_cancel.is_subset(&blob_set(&store)), "nothing deleted");
    assert_eq!(
        cap::recount(&store, 1000).unwrap().total(),
        disk_bytes(&store)
    );
}

// ---------- live ----------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn live_commits_past_backfill_max_and_stops_at_store_max_without_deleting() {
    let dir = tempfile::tempdir().unwrap();
    let store = sample_store(&dir.path().join("store"));
    let start = cap::recount(&store, 1000).unwrap().total();
    let backfill_max = start - 1;
    let store_max = start + 20_000;
    let cfg = config(
        dir.path(),
        &format!(
            "backfill_max_bytes = {backfill_max}\nstore_max_bytes = {store_max}\nmin_free_bytes = 0\nlive_min_free_bytes = 0\n"
        ),
    );
    let before = blob_set(&store);
    let mock = Mock::new(1);
    let end = tokio::time::timeout(
        Duration::from_secs(120),
        live::run_with(
            &cfg,
            store.clone(),
            1000,
            mock.client(),
            None,
            disk(FakeFree::constant(100 * GB)),
        ),
    )
    .await
    .expect("live stops at store_max_bytes")
    .unwrap();
    match end {
        live::LiveEnd::Disk(Stop::Bytes { bytes, max }) => {
            assert_eq!(max, store_max);
            assert!(bytes >= store_max);
        }
        other => panic!("expected a store_max stop, got {other:?}"),
    }
    // The framework writes the watermark every watermark_interval and aborts that task on a
    // graceful stop, so the committed watermark may trail the files; a restart rewrites from wm + 1.
    let wm = watermark(&store, "checkpoint_blob").expect("live committed its watermark");
    assert!(wm >= 1000);
    assert!((1000..=wm).all(|n| store.blob_len(n).unwrap().is_some()));
    let new = blob_set(&store).difference(&before).count();
    assert!(
        new > 0,
        "live committed new checkpoints past backfill_max_bytes"
    );
    assert!(
        disk_bytes(&store) >= store_max,
        "stopped only once the total cap was reached"
    );
    assert!(before.is_subset(&blob_set(&store)), "nothing deleted");
    // A commit aborted at shutdown can land its file without counting it (N1), so the persisted
    // counter may trail the disk; the next start recounts.
    let on_disk = store.blob_bytes_from(1000).unwrap();
    assert!(store.read_counter("live_bytes").unwrap() <= on_disk);
    assert_eq!(live::live_bytes_at_start(&store, 1000).unwrap(), on_disk);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn live_stops_when_free_space_drops_below_live_min_free() {
    let dir = tempfile::tempdir().unwrap();
    let store = sample_store(&dir.path().join("store"));
    let cfg = config(
        dir.path(),
        &format!(
            "live_min_free_bytes = {}\nmin_free_bytes = {}\n",
            5 * GB,
            7 * GB
        ),
    );
    let before = blob_set(&store);
    let n0 = before.len();
    let mock = Mock::new(1);
    // Free 6 GB is below min_free_bytes (backfill would stop) but above live_min_free_bytes; then
    // it drops below live_min_free_bytes after 30 more blobs.
    let free = FakeFree::drops_after(n0 + 30, 6 * GB, 5 * GB - 1);
    let end = tokio::time::timeout(
        Duration::from_secs(120),
        live::run_with(&cfg, store.clone(), 1000, mock.client(), None, disk(free)),
    )
    .await
    .expect("live stops on low free space")
    .unwrap();
    assert!(
        matches!(end, live::LiveEnd::Disk(Stop::Free { min, .. }) if min == 5 * GB),
        "{end:?}"
    );
    let wm = watermark(&store, "checkpoint_blob").expect("live committed its watermark");
    assert!(wm >= 1000);
    assert!((1000..=wm).all(|n| store.blob_len(n).unwrap().is_some()));
    assert!(
        blob_set(&store).len() >= n0 + 30,
        "kept committing while free >= live_min_free_bytes (and below min_free_bytes)"
    );
    assert!(before.is_subset(&blob_set(&store)), "nothing deleted");
}

// ---------- stale or corrupted persisted live_bytes (Unit 5 verify findings 1 and 2) ----------

#[test]
fn coverage_store_bytes_is_the_disk_recount_whatever_live_bytes_says() {
    for planted in [1, 999_999_999_999] {
        let dir = tempfile::tempdir().unwrap();
        let store = sample_store(dir.path());
        store.write_counter("live_bytes", planted).unwrap();
        let report = coverage::fast_report(dir.path()).unwrap();
        assert_eq!(
            report.store_bytes,
            disk_bytes(&store),
            "planted live_bytes {planted} must not change coverage store_bytes"
        );
        assert_eq!(report.store_bytes, 100 * 1_000 + 20 * 2_000 + 10 * 3_000);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stale_high_live_bytes_does_not_stop_backfill_between_chunks() {
    // L0 = 10100, floor 0: plan [100, 10099] then [0, 99]. Chunk [0, 99] is started with its
    // watermark at hi, so the first loop pass only records it; the cap check runs before [100, 10099].
    let dir = tempfile::tempdir().unwrap();
    let store = FsStore::open(dir.path().join("store")).unwrap();
    store.write_state(&state(10_100, 0)).unwrap();
    for n in 0..100 {
        put(&store, n, 100);
    }
    chunk_watermark(&store, 0, Some(99));
    for n in 10_100..10_105 {
        put(&store, n, 3_000);
    }
    store.write_counter("live_bytes", 999_999_999_999).unwrap();
    let on_disk = disk_bytes(&store);
    let cfg = config(
        dir.path(),
        &format!(
            "backfill_max_bytes = {}\nstore_max_bytes = {}\nmin_free_bytes = {}\n",
            on_disk * 10,
            on_disk * 20,
            7 * GB
        ),
    );
    let plan = chunks::plan(10_100, 0);
    assert_eq!(plan.len(), 2);
    let before = blob_set(&store);
    let mock = Mock::new(5);
    // Free space stays high until the next chunk stores its first file, then the watchdog cancels
    // it: the chunk started, and the test stays short.
    let free = FakeFree::drops_after(before.len() + 1, 100 * GB, 7 * GB - 1);
    let out = tokio::time::timeout(
        Duration::from_secs(120),
        backfill::run_chunks(&cfg, &store, 10_100, &plan, &mock.client(), &disk(free)),
    )
    .await
    .expect("backfill stops")
    .unwrap();
    assert!(
        matches!(out, backfill::Outcome::Cap(Stop::Free { .. })),
        "real bytes {on_disk} are far below backfill_max_bytes, got {out:?}"
    );
    assert!(
        mock.calls.load(Ordering::SeqCst) > 0,
        "the next chunk started"
    );
    let rows = chunks::read_finished(store.root()).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!((rows[0].lo, rows[0].hi), (0, 99));
    assert!(before.is_subset(&blob_set(&store)), "nothing deleted");
}
