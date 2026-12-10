//! Fix round 1, finding F2: the live byte counter must equal the bytes on disk, after a rewrite
//! of the same checkpoint and after a restart that missed the 60 s persist (SIGKILL).

use std::sync::Arc;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;

use sui_checkpoint_blob_indexer::CheckpointBlob;
use sui_indexer_alt_framework::pipeline::concurrent::Handler;
use sui_indexer_alt_framework::store::Store;
use suix::blob::BlobPipeline;
use suix::store::FsStore;

fn blob(seq: u64, fill: u8, len: usize) -> Option<CheckpointBlob> {
    Some(CheckpointBlob {
        sequence_number: seq,
        proto_bytes: (0..len)
            .map(|i| fill.wrapping_add((i % 7) as u8))
            .collect::<Vec<u8>>()
            .into(),
    })
}

fn disk_bytes(store: &FsStore, from: u64) -> u64 {
    store
        .list_blobs()
        .unwrap()
        .into_iter()
        .filter(|&n| n >= from)
        .map(|n| std::fs::metadata(store.blob_path(n)).unwrap().len())
        .sum()
}

#[tokio::test]
async fn rewriting_the_same_checkpoint_does_not_inflate_live_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let store = FsStore::open(dir.path()).unwrap();
    let counter = Arc::new(AtomicU64::new(0));
    let pipeline = BlobPipeline::new(counter.clone());
    let mut conn = store.connect().await.unwrap();

    pipeline
        .commit(&blob(5, 1, 5_000), &mut conn)
        .await
        .unwrap();
    pipeline
        .commit(&blob(6, 2, 5_000), &mut conn)
        .await
        .unwrap();
    // A retried commit after a crash rewrites the same checkpoint (same bytes) ...
    pipeline
        .commit(&blob(5, 1, 5_000), &mut conn)
        .await
        .unwrap();
    // ... and a rewrite with different content replaces it, not adds to it.
    pipeline
        .commit(&blob(6, 3, 900_000), &mut conn)
        .await
        .unwrap();

    assert_eq!(counter.load(Ordering::Relaxed), disk_bytes(&store, 0));
}

#[tokio::test]
async fn restart_without_persist_reports_bytes_on_disk() {
    let dir = tempfile::tempdir().unwrap();
    let l0 = 100;
    {
        let store = FsStore::open(dir.path()).unwrap();
        // A backfill blob below L0 is not live's.
        store.put_blob(99, &[9u8; 1234]).unwrap();
        let counter = Arc::new(AtomicU64::new(0));
        let pipeline = BlobPipeline::new(counter.clone());
        let mut conn = store.connect().await.unwrap();
        pipeline
            .commit(&blob(100, 1, 4_000), &mut conn)
            .await
            .unwrap();
        // Last 60 s persist happened here ...
        store
            .write_counter("live_bytes", counter.load(Ordering::Relaxed))
            .unwrap();
        // ... then more commits and a SIGKILL before the next persist.
        for seq in 101..=105 {
            pipeline
                .commit(&blob(seq, seq as u8, 4_000), &mut conn)
                .await
                .unwrap();
        }
    }

    let store = FsStore::open(dir.path()).unwrap();
    let at_start = suix::live::live_bytes_at_start(&store, l0).unwrap();
    assert_eq!(at_start, disk_bytes(&store, l0));
    // And what coverage reports after the restart is the same number.
    assert_eq!(store.read_counter("live_bytes").unwrap(), at_start);
}
