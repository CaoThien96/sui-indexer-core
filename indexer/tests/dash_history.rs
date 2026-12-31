//! Unit snapshot (monitoring-dashboard plan.md unit 2 test (f), spec "History"): hourly JSONL
//! segments of the dashboard's 24 h history, reload, torn last line, pruning.

use suix::dash::history::BUCKET_MS;
use suix::dash::history::History;
use suix::dash::history::HistoryRecord;
use suix::dash::history::segment_name;

const HOUR_MS: u64 = 3_600_000;

/// 2026-12-30T00:00:00Z.
const DAY0: u64 = 1_798_588_800_000;

fn record(at_ms: u64, i: u64) -> HistoryRecord {
    HistoryRecord {
        sampled_at_ms: at_ms,
        lag_s: Some((i % 90) as f64 + 0.5),
        store_bytes: 1_000_000 + i * 10,
        free_bytes: 100_000_000_000 - i,
        download_bps: Some((i % 7) as f64 * 1000.0),
        streams: Some((i % 8) as f64),
        delta_429: i % 3,
    }
}

#[test]
fn f_history_reloads_from_the_dir_with_the_same_60_s_buckets() {
    let dir = tempfile::tempdir().unwrap();
    let start = DAY0 + 10 * HOUR_MS;
    let mut h = History::open(dir.path(), start).unwrap();
    for i in 0..700 {
        h.append_record(&record(start + i * 1_000, i)).unwrap();
    }
    let now = start + 700_000;
    let before = h.buckets(now);
    assert!(!before.is_empty());
    // 700 s of samples span 12 or 13 minute buckets.
    assert!(
        (12..=13).contains(&before.len()),
        "{} buckets",
        before.len()
    );
    assert!(before.iter().all(|b| b.start_ms % BUCKET_MS == 0));

    drop(h);
    let h = History::open(dir.path(), now).unwrap();
    assert_eq!(h.buckets(now), before);

    // Segments are hourly files named YYYYMMDD-HH.jsonl (UTC).
    let mut names: Vec<String> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(names, vec![segment_name(start)]);
    assert_eq!(segment_name(start), "20261230-10.jsonl");
}

#[test]
fn f_a_torn_last_line_is_skipped() {
    let dir = tempfile::tempdir().unwrap();
    let start = DAY0 + 10 * HOUR_MS;
    let mut h = History::open(dir.path(), start).unwrap();
    for i in 0..120 {
        h.append_record(&record(start + i * 1_000, i)).unwrap();
    }
    let now = start + 120_000;
    let before = h.buckets(now);
    drop(h);

    let seg = dir.path().join(segment_name(start));
    let mut text = std::fs::read_to_string(&seg).unwrap();
    text.push_str("{\"sampled_at_ms\":1798599");
    std::fs::write(&seg, text).unwrap();

    let h = History::open(dir.path(), now).unwrap();
    assert_eq!(h.buckets(now), before);
}

#[test]
fn f_a_segment_whose_hour_ended_25_h_ago_is_deleted_on_load_and_never_returned() {
    let dir = tempfile::tempdir().unwrap();
    let now = DAY0 + 40 * HOUR_MS + 30 * 60_000;
    // Hour that ended 25 h 30 min ago.
    let old = now - 26 * HOUR_MS - 30 * 60_000;
    let old = old - old % HOUR_MS;
    // Hour inside the window.
    let recent = now - 2 * HOUR_MS;

    let mut h = History::open(dir.path(), old).unwrap();
    for i in 0..60 {
        h.append_record(&record(old + i * 1_000, i)).unwrap();
    }
    drop(h);
    let mut h = History::open(dir.path(), recent).unwrap();
    for i in 0..60 {
        h.append_record(&record(recent + i * 1_000, i)).unwrap();
    }
    drop(h);
    let old_seg = dir.path().join(segment_name(old));
    assert!(old_seg.exists());

    let h = History::open(dir.path(), now).unwrap();
    assert!(!old_seg.exists(), "old segment not deleted on load");
    assert!(dir.path().join(segment_name(recent)).exists());
    let buckets = h.buckets(now);
    assert!(!buckets.is_empty());
    assert!(
        buckets.iter().all(|b| b.start_ms > now - 24 * HOUR_MS),
        "bucket older than 24 h returned"
    );
    assert!(buckets.iter().all(|b| b.start_ms >= recent - BUCKET_MS));
}
