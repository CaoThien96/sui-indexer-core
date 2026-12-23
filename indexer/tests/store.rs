//! Unit 1 tests for FsStore (docs/plan.md Unit 1): blob put/get, crash between write and
//! rename, stale-temp sweep, atomic Mysten-compatible watermark, and the stock local-FS failure
//! that motivates FsStore (spec F6, decision C1-A).

use std::sync::Arc;

use object_store::local::LocalFileSystem;
use sui_indexer_alt_framework::store::CommitterWatermark;
use sui_indexer_alt_framework::store::Connection;
use sui_indexer_alt_framework::store::Store;
use sui_indexer_alt_object_store::ObjectStore;
use suix::store::FsStore;
use suix::store::State;

const PIPELINE: &str = "checkpoint_blob";

fn watermark(cp: u64) -> CommitterWatermark {
    CommitterWatermark {
        epoch_hi_inclusive: 3,
        checkpoint_hi_inclusive: cp,
        tx_hi: 42,
        timestamp_ms_hi_inclusive: 1_765_000_000_000,
    }
}

fn names_in(dir: &std::path::Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    v.sort();
    v
}

#[test]
fn put_then_get_returns_same_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let store = FsStore::open(dir.path()).unwrap();
    let bytes: Vec<u8> = (0..70_000u32).map(|i| (i % 251) as u8).collect();

    store.put_blob(354_000_123, &bytes).unwrap();

    assert!(dir.path().join("354000123.binpb.zst").is_file());
    assert_eq!(store.get_blob(354_000_123).unwrap(), Some(bytes));
    assert_eq!(store.get_blob(354_000_124).unwrap(), None);
    assert_eq!(store.list_blobs().unwrap(), vec![354_000_123]);
}

#[test]
fn put_interrupted_before_rename_leaves_no_blob_and_temp_is_swept() {
    let dir = tempfile::tempdir().unwrap();
    let store = FsStore::open(dir.path()).unwrap();

    store.set_fault_before_rename(true);
    assert!(store.put_blob(7, b"partial").is_err());

    assert!(!dir.path().join("7.binpb.zst").exists());
    let temps: Vec<String> = names_in(dir.path())
        .into_iter()
        .filter(|n| n.contains(".tmp-"))
        .collect();
    assert_eq!(
        temps.len(),
        1,
        "the fault leaves exactly one temp: {temps:?}"
    );
    assert!(temps[0].starts_with("7.binpb.zst.tmp-"));
    assert_eq!(store.list_blobs().unwrap(), Vec::<u64>::new());
    assert_eq!(store.get_blob(7).unwrap(), None);

    // Reopening in this same (still alive) process keeps the temp: its owner pid is alive,
    // so a concurrent live/backfill writer sharing the store never loses its temp.
    drop(store);
    let store = FsStore::open(dir.path()).unwrap();
    assert!(
        dir.path().join(&temps[0]).exists(),
        "reopen swept a temp owned by a live pid: {}",
        temps[0]
    );
    assert_eq!(store.list_blobs().unwrap(), Vec::<u64>::new());

    // A restart after a crash: the temp's owner pid is dead, so open sweeps it.
    let mut child = std::process::Command::new("true").spawn().unwrap();
    let dead = child.id();
    child.wait().unwrap();
    let stale = dir.path().join(format!("8.binpb.zst.tmp-{dead}-0"));
    std::fs::write(&stale, b"stale").unwrap();
    drop(store);
    let store = FsStore::open(dir.path()).unwrap();
    assert!(
        !stale.exists(),
        "open kept a temp owned by a dead pid {dead}"
    );
    assert!(
        dir.path().join(&temps[0]).exists(),
        "open swept a temp owned by a live pid: {}",
        temps[0]
    );
    assert_eq!(store.list_blobs().unwrap(), Vec::<u64>::new());
    assert_eq!(store.get_blob(7).unwrap(), None);
}

#[test]
fn stale_temps_are_swept_at_open_and_never_counted() {
    let dir = tempfile::tempdir().unwrap();
    let wm_dir = dir.path().join("_metadata").join("watermarks");
    std::fs::create_dir_all(&wm_dir).unwrap();
    std::fs::write(dir.path().join("10.binpb.zst"), b"ten").unwrap();
    std::fs::write(dir.path().join("11.binpb.zst.tmp-999-1"), b"stale").unwrap();
    std::fs::write(wm_dir.join("checkpoint_blob.json.tmp-999-2"), b"{").unwrap();

    let store = FsStore::open(dir.path()).unwrap();

    assert!(!dir.path().join("11.binpb.zst.tmp-999-1").exists());
    assert!(!wm_dir.join("checkpoint_blob.json.tmp-999-2").exists());
    assert_eq!(store.list_blobs().unwrap(), vec![10]);

    // A temp that appears while running (another writer mid-put) is not counted either.
    std::fs::write(dir.path().join("12.binpb.zst.tmp-1-1"), b"inflight").unwrap();
    assert_eq!(store.list_blobs().unwrap(), vec![10]);
    assert_eq!(store.get_blob(12).unwrap(), None);
}

#[tokio::test]
async fn watermark_write_is_atomic_and_round_trips_mysten_field_names() {
    let dir = tempfile::tempdir().unwrap();
    let store = FsStore::open(dir.path()).unwrap();
    let mut conn = store.connect().await.unwrap();

    conn.init_watermark(PIPELINE, Some(999)).await.unwrap();
    assert!(
        conn.set_committer_watermark(PIPELINE, watermark(1250))
            .await
            .unwrap()
    );
    // Equal or lower writes are stale and do not regress the watermark.
    assert!(
        !conn
            .set_committer_watermark(PIPELINE, watermark(1200))
            .await
            .unwrap()
    );
    assert_eq!(
        conn.committer_watermark(PIPELINE).await.unwrap(),
        Some(watermark(1250))
    );

    let wm_dir = dir.path().join("_metadata").join("watermarks");
    assert_eq!(names_in(&wm_dir), vec!["checkpoint_blob.json".to_string()]);

    let json: serde_json::Value =
        serde_json::from_slice(&std::fs::read(wm_dir.join("checkpoint_blob.json")).unwrap())
            .unwrap();
    let mut keys: Vec<&str> = json
        .as_object()
        .unwrap()
        .keys()
        .map(|k| k.as_str())
        .collect();
    keys.sort();
    assert_eq!(
        keys,
        vec![
            "checkpoint_hi_inclusive",
            "epoch_hi_inclusive",
            "pruner_hi",
            "pruner_timestamp_ms",
            "reader_lo",
            "timestamp_ms_hi_inclusive",
            "tx_hi",
        ]
    );
    assert_eq!(json["checkpoint_hi_inclusive"], 1250);

    // Mysten's own object-store reader understands the file we wrote.
    let stock = ObjectStore::new(Arc::new(
        LocalFileSystem::new_with_prefix(dir.path()).unwrap(),
    ));
    let mut stock_conn = stock.connect().await.unwrap();
    assert_eq!(
        stock_conn.committer_watermark(PIPELINE).await.unwrap(),
        Some(watermark(1250))
    );

    // A fresh connection after a "restart" reads the same value.
    let store = FsStore::open(dir.path()).unwrap();
    let mut conn = store.connect().await.unwrap();
    assert_eq!(
        conn.committer_watermark(PIPELINE).await.unwrap(),
        Some(watermark(1250))
    );
}

#[tokio::test]
async fn chain_id_is_pinned_on_first_use() {
    let dir = tempfile::tempdir().unwrap();
    let store = FsStore::open(dir.path()).unwrap();
    let mut conn = store.connect().await.unwrap();
    assert!(conn.accepts_chain_id(PIPELINE, [1; 32]).await.unwrap());
    assert!(conn.accepts_chain_id(PIPELINE, [1; 32]).await.unwrap());
    assert!(!conn.accepts_chain_id(PIPELINE, [2; 32]).await.unwrap());
}

#[test]
fn state_round_trips() {
    let dir = tempfile::tempdir().unwrap();
    let store = FsStore::open(dir.path()).unwrap();
    assert_eq!(store.read_state().unwrap(), None);
    let state = State {
        chain_id: "4btiuiMPvEENsttpZC7CZ53DruC3MAgfznDbASZ7DR6S".into(),
        l0: 354_100_000,
        floor: None,
        floor_time: "2024-10-14T00:00:00Z".into(),
    };
    store.write_state(&state).unwrap();
    assert_eq!(store.read_state().unwrap(), Some(state));
}

/// Pins spec F6 and decision C1-A: the stock object-store watermark uses PutMode::Update, which
/// object_store's LocalFileSystem does not implement, so the stock blob indexer with --path
/// cannot commit a watermark on a local disk.
#[tokio::test]
async fn stock_object_store_on_local_fs_fails_set_committer_watermark() {
    let dir = tempfile::tempdir().unwrap();
    let stock = ObjectStore::new(Arc::new(
        LocalFileSystem::new_with_prefix(dir.path()).unwrap(),
    ));
    let mut conn = stock.connect().await.unwrap();

    conn.init_watermark(PIPELINE, None).await.unwrap();
    let err = conn
        .set_committer_watermark(PIPELINE, watermark(5))
        .await
        .expect_err("stock LocalFileSystem watermark update should fail");
    let msg = format!("{err:#}");
    assert!(
        msg.contains("PutMode::Update") && msg.contains("not yet implemented"),
        "unexpected error: {msg}"
    );
}
