//! Unit 3a (plan.md): chunk planner, resume order, chunks.tsv, floor search.

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::sync::atomic::AtomicU32;
use std::sync::atomic::Ordering;

use suix::chunks::Chunk;
use suix::chunks::Finished;
use suix::chunks::Next;
use suix::chunks::append_finished;
use suix::chunks::next_chunk;
use suix::chunks::plan;
use suix::chunks::read_finished;
use suix::floor::first_at_or_after;
use suix::floor::parse_time_ms;

fn c(lo: u64, hi: u64) -> Chunk {
    Chunk { lo, hi }
}

#[test]
fn plan_is_newest_first_and_clipped_at_floor() {
    assert_eq!(
        plan(1_000_000, 975_000),
        vec![
            c(990_000, 999_999),
            c(980_000, 989_999),
            c(975_000, 979_999)
        ]
    );
    assert!(plan(1_000_000, 1_000_000).is_empty());
}

#[test]
fn partial_chunk_resumes_before_any_older_chunk() {
    let p = plan(1_000_000, 975_000);
    let finished = BTreeSet::from([990_000]);
    // 980000 is partial (watermark 985000 < hi); 975000 is older and untouched.
    let wms = BTreeMap::from([(990_000, 999_999), (980_000, 985_000)]);
    assert_eq!(
        next_chunk(&p, &finished, &wms),
        Some(Next {
            chunk: c(980_000, 989_999),
            resume_from: 985_001
        })
    );
    // Nothing started yet: the newest chunk, from its lo.
    assert_eq!(
        next_chunk(&p, &BTreeSet::new(), &BTreeMap::new()),
        Some(Next {
            chunk: c(990_000, 999_999),
            resume_from: 990_000
        })
    );
}

#[test]
fn finished_comes_from_chunks_tsv_only() {
    let p = plan(1_000_000, 975_000);
    // Watermark at hi but no chunks.tsv row: not finished, handed back with nothing left to fetch.
    let wms = BTreeMap::from([(990_000, 999_999)]);
    assert_eq!(
        next_chunk(&p, &BTreeSet::new(), &wms),
        Some(Next {
            chunk: c(990_000, 999_999),
            resume_from: 1_000_000
        })
    );
    // A chunks.tsv row without any watermark file still counts as finished.
    let finished = BTreeSet::from([990_000, 980_000, 975_000]);
    assert_eq!(next_chunk(&p, &finished, &BTreeMap::new()), None);

    // chunks.tsv round-trips and a torn last line (crash mid-append) is ignored.
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("_suix")).unwrap();
    assert!(read_finished(dir.path()).unwrap().is_empty());
    let row = Finished {
        lo: 990_000,
        hi: 999_999,
        bytes: 573_000_000,
        finished_at: "2026-12-10T09:00:00Z".into(),
    };
    append_finished(dir.path(), &row).unwrap();
    let tsv = dir.path().join("_suix").join("chunks.tsv");
    let mut text = std::fs::read_to_string(&tsv).unwrap();
    text.push_str("980000\t9899");
    std::fs::write(&tsv, text).unwrap();
    assert_eq!(read_finished(dir.path()).unwrap(), vec![row]);
}

#[tokio::test]
async fn floor_search_returns_first_checkpoint_at_or_after_floor_time() {
    // Mock chain: checkpoint n has timestamp 1_000 + 250 * n ms.
    let calls = AtomicU32::new(0);
    let ts = |n: u64| {
        calls.fetch_add(1, Ordering::Relaxed);
        async move { anyhow::Ok(1_000 + 250 * n) }
    };
    // 1_000 + 250 * 400 = 101_000 exactly; 100_999 still lands on 400.
    assert_eq!(
        first_at_or_after(0, 1_000_000, 101_000, ts).await.unwrap(),
        400
    );
    assert_eq!(
        first_at_or_after(0, 1_000_000, 100_999, ts).await.unwrap(),
        400
    );
    assert_eq!(
        first_at_or_after(0, 1_000_000, 101_001, ts).await.unwrap(),
        401
    );
    assert_eq!(first_at_or_after(0, 1_000_000, 0, ts).await.unwrap(), 0);
    assert!(
        calls.load(Ordering::Relaxed) < 4 * 25,
        "binary search, not a scan"
    );
    // 2024-10-14T00:00:00Z (spec F3).
    assert_eq!(
        parse_time_ms("2024-10-14T00:00:00Z").unwrap(),
        1_728_864_000_000
    );
    assert_eq!(
        parse_time_ms("2024-10-14T07:00:00+07:00").unwrap(),
        1_728_864_000_000
    );
}
