//! Unit 1 tests for coverage fast mode (docs/plan.md Unit 1): range merge and missing ranges,
//! and a report built from the store's state and live watermark.

use sui_indexer_alt_framework::store::CommitterWatermark;
use sui_indexer_alt_framework::store::Connection;
use sui_indexer_alt_framework::store::Store;
use suix::coverage;
use suix::store::FsStore;
use suix::store::State;

#[test]
fn merge_of_live_range_gives_one_range() {
    assert_eq!(coverage::merge_ranges(&[(1000, 1250)]), vec![(1000, 1250)]);
    // Adjacent and overlapping ranges collapse (seam between backfill and live).
    assert_eq!(
        coverage::merge_ranges(&[(1000, 1250), (990, 999), (1100, 1200)]),
        vec![(990, 1250)]
    );
    assert_eq!(
        coverage::missing_ranges(&[(1000, 1250)], 1000, 1250),
        vec![]
    );
}

#[test]
fn a_hole_gives_a_missing_range() {
    let stored = coverage::merge_ranges(&[(300, 399), (100, 199)]);
    assert_eq!(stored, vec![(100, 199), (300, 399)]);
    assert_eq!(
        coverage::missing_ranges(&stored, 100, 399),
        vec![(200, 299)]
    );
    // Missing at both ends of the window too.
    assert_eq!(
        coverage::missing_ranges(&stored, 50, 450),
        vec![(50, 99), (200, 299), (400, 450)]
    );
}

#[tokio::test]
async fn fast_report_shows_one_range_from_l0_to_live_watermark() {
    let dir = tempfile::tempdir().unwrap();
    let store = FsStore::open(dir.path()).unwrap();
    store
        .write_state(&State {
            chain_id: "test".into(),
            l0: 1000,
            floor: None,
            floor_time: "2024-10-14T00:00:00Z".into(),
        })
        .unwrap();
    let mut conn = store.connect().await.unwrap();
    conn.init_watermark("checkpoint_blob", Some(999))
        .await
        .unwrap();
    conn.set_committer_watermark(
        "checkpoint_blob",
        CommitterWatermark {
            epoch_hi_inclusive: 1,
            checkpoint_hi_inclusive: 1250,
            tx_hi: 10,
            timestamp_ms_hi_inclusive: 1_765_000_000_000,
        },
    )
    .await
    .unwrap();

    let report = coverage::fast_report(dir.path()).unwrap();
    assert_eq!(report.l0, Some(1000));
    assert_eq!(report.ranges, vec![[1000, 1250]]);
    assert!(report.missing.is_empty());
    assert_eq!(report.stored_checkpoints, 251);
    assert_eq!(report.live_hi, Some(1250));

    let json = serde_json::to_value(&report).unwrap();
    assert_eq!(json["ranges"], serde_json::json!([[1000, 1250]]));
}

#[test]
fn fast_report_on_empty_store_has_no_ranges() {
    let dir = tempfile::tempdir().unwrap();
    FsStore::open(dir.path()).unwrap();
    let report = coverage::fast_report(dir.path()).unwrap();
    assert_eq!(report.l0, None);
    assert!(report.ranges.is_empty());
    assert_eq!(report.stored_checkpoints, 0);
}
