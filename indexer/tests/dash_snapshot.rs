//! Unit snapshot (monitoring-dashboard plan.md unit 2, spec "Dashboard", "Backfill progress",
//! "429 window"): the dashboard data model with no HTTP. Tests (a)-(e) of the plan plus the
//! "no archive data yet" state (simplify-status.md item D), with an injected clock and FreeSpace.

use std::path::Path;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
use std::time::SystemTime;
use std::time::UNIX_EPOCH;

use suix::cap;
use suix::cap::FreeSpace;
use suix::coverage;
use suix::dash::alerts;
use suix::dash::alerts::AlertThresholds;
use suix::dash::history::Delta429;
use suix::dash::history::History;
use suix::dash::history::HistoryRecord;
use suix::dash::history::Instance;
use suix::dash::snapshot::ArchivePanel;
use suix::dash::snapshot::BackfillProgress;
use suix::dash::snapshot::Clock;
use suix::dash::snapshot::ControlAppliedView;
use suix::dash::snapshot::ProcessState;
use suix::dash::snapshot::Sampler;
use suix::dash::snapshot::SamplerConfig;
use suix::dash::snapshot::StoreBytesSource;
use suix::dash::snapshot::process_state;
use suix::status::ArchiveStatus;
use suix::status::ControlApplied;
use suix::status::Exit;
use suix::status::LiveStatus;
use suix::status::ProcState;
use suix::status::Role;
use suix::status::StatusV1;
use suix::store::FsStore;
use suix::store::State;

const GB: u64 = 1_000_000_000;
const HOUR_MS: u64 = 3_600_000;

// ---------- helpers ----------

/// A clock the test sets by hand.
struct ManualClock(AtomicU64);

impl ManualClock {
    fn new(now_ms: u64) -> Arc<Self> {
        Arc::new(Self(AtomicU64::new(now_ms)))
    }

    fn set(&self, now_ms: u64) {
        self.0.store(now_ms, Ordering::SeqCst);
    }
}

impl Clock for ManualClock {
    fn now_ms(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
}

/// Free space the test sets by hand.
struct FixedFree(Mutex<u64>);

impl FixedFree {
    fn new(bytes: u64) -> Arc<Self> {
        Arc::new(Self(Mutex::new(bytes)))
    }
}

impl FreeSpace for FixedFree {
    fn free_bytes(&self, _dir: &Path) -> anyhow::Result<u64> {
        Ok(*self.0.lock().unwrap())
    }
}

fn wall_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

fn sampler(store: &Path, clock: Arc<ManualClock>, free: Arc<FixedFree>) -> Sampler {
    Sampler::new(
        SamplerConfig {
            store_dir: store.to_path_buf(),
            control_path: store.join("control.toml"),
            store_max_bytes: 50 * GB,
            backfill_max_bytes: 47 * GB,
            alerts: AlertThresholds::default(),
        },
        clock,
        free,
    )
}

fn write_state(store: &FsStore, l0: u64, floor: Option<u64>) {
    store
        .write_state(&State {
            chain_id: "test".into(),
            l0,
            floor,
            floor_time: "2024-10-14T00:00:00Z".into(),
        })
        .unwrap();
}

/// A watermark file as the framework leaves it after committing up to `hi`.
fn watermark(store: &FsStore, key: &str, hi: Option<u64>, ts_ms: u64) {
    let hi = hi.map_or("null".to_string(), |h| h.to_string());
    // The framework commits a watermark by temp file and rename.
    let path = store.watermark_path(key);
    let tmp = path.with_extension("json.rewrite");
    std::fs::write(
        &tmp,
        format!(
            "{{\"epoch_hi_inclusive\":0,\"checkpoint_hi_inclusive\":{hi},\"tx_hi\":0,\"timestamp_ms_hi_inclusive\":{ts_ms},\"reader_lo\":0,\"pruner_hi\":0,\"pruner_timestamp_ms\":0}}"
        ),
    )
    .unwrap();
    std::fs::rename(&tmp, &path).unwrap();
}

fn chunk_watermark(store: &FsStore, lo: u64, hi: Option<u64>) {
    watermark(store, &format!("checkpoint_blob@bf-{lo}"), hi, 0);
}

fn put(store: &FsStore, seq: u64, len: usize) {
    store.put_blob(seq, &vec![7u8; len]).unwrap();
}

fn status(role: Role, pid: u32, started_at_ms: u64, updated_at_ms: u64) -> StatusV1 {
    StatusV1 {
        v: 1,
        role,
        pid,
        started_at_ms,
        updated_at_ms,
        state: ProcState::Running,
        exit: None,
        last_error: None,
        archive: Some(ArchiveStatus {
            streams: 4,
            ceiling: 8,
            in_flight: 1,
            paused: false,
            pause_left_ms: None,
            fetch_ok_total: 0,
            fetch_429_total: 0,
            fetch_err_total: 0,
            bytes_total: 0,
        }),
        control_applied: Some(ControlApplied {
            max_streams: None,
            paused: false,
        }),
        live: (role == Role::Live).then_some(LiveStatus { live_bytes: 0 }),
        backfill: None,
    }
}

fn write_status(store: &Path, s: &StatusV1) {
    let path = suix::status::status_path(store, s.role);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, serde_json::to_vec(s).unwrap()).unwrap();
}

/// A pid that belonged to a process which has exited and been reaped.
fn dead_pid() -> u32 {
    let mut child = std::process::Command::new("true").spawn().unwrap();
    let pid = child.id();
    child.wait().unwrap();
    pid
}

// ---------- (a) ----------

#[test]
fn a_sample_equals_coverage_fast_report_and_recount_without_a_writer() {
    let dir = tempfile::tempdir().unwrap();
    let store = FsStore::open(dir.path()).unwrap();
    write_state(&store, 1_000_000, Some(975_000));
    let now = wall_ms();
    watermark(&store, "checkpoint_blob", Some(1_000_300), now - 12_000);
    chunk_watermark(&store, 990_000, Some(999_999));
    chunk_watermark(&store, 980_000, Some(984_999));
    for n in [980_000, 984_999, 990_000, 999_999, 1_000_000, 1_000_300] {
        put(&store, n, 100 + (n % 50) as usize);
    }

    let clock = ManualClock::new(now);
    let mut s = sampler(dir.path(), clock.clone(), FixedFree::new(123 * GB));
    let sample = s.sample().unwrap();
    let report = coverage::fast_report(dir.path()).unwrap();

    assert_eq!(sample.coverage.l0, report.l0);
    assert_eq!(sample.coverage.floor, report.floor);
    assert_eq!(sample.coverage.ranges, report.ranges);
    assert_eq!(sample.coverage.missing, report.missing);
    assert_eq!(
        sample.coverage.stored_checkpoints,
        report.stored_checkpoints
    );
    assert_eq!(sample.live.live_hi, report.live_hi);
    assert_eq!(
        sample.live.live_hi_timestamp_ms,
        report.live_hi_timestamp_ms
    );
    // Same clock: the lag from the injected clock equals coverage's lag from the wall clock.
    let lag = sample.live.lag_s.expect("lag_s");
    let cov_lag = report.lag_s.expect("coverage lag_s");
    assert!(
        (lag - cov_lag).abs() < 1.0,
        "lag {lag} vs coverage {cov_lag}"
    );
    assert!((11.0..14.0).contains(&lag), "lag {lag}");

    // No live status: store_bytes is a recount.
    assert_eq!(sample.storage.store_bytes_source, StoreBytesSource::Recount);
    assert_eq!(sample.storage.store_bytes, report.store_bytes);
    let recount = cap::recount(&store, 1_000_000).unwrap().total();
    assert_eq!(sample.storage.store_bytes, recount);
    assert_eq!(sample.storage.free_bytes, 123 * GB);
    assert_eq!(sample.storage.store_max_bytes, 50 * GB);
    assert_eq!(sample.storage.backfill_max_bytes, 47 * GB);
}

#[test]
fn a_fresh_live_status_gives_tracked_store_bytes_from_live_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let store = FsStore::open(dir.path()).unwrap();
    write_state(&store, 1_000_000, Some(975_000));
    let now = wall_ms();
    watermark(&store, "checkpoint_blob", Some(1_000_010), now - 1_000);
    for n in 1_000_000..=1_000_010 {
        put(&store, n, 100);
    }
    chunk_watermark(&store, 980_000, Some(980_002));
    for n in 980_000..=980_002 {
        put(&store, n, 50);
    }

    // live_bytes deliberately differs from the live files on disk, so tracked != recount.
    let mut live = status(Role::Live, std::process::id(), now - 60_000, now);
    live.live = Some(LiveStatus { live_bytes: 5_000 });
    write_status(dir.path(), &live);

    let clock = ManualClock::new(now);
    let mut s = sampler(dir.path(), clock.clone(), FixedFree::new(123 * GB));
    let sample = s.sample().unwrap();
    assert_eq!(sample.storage.store_bytes_source, StoreBytesSource::Tracked);
    let tracked = cap::tracked(&store, 1_000_000, 5_000).unwrap().total();
    assert_eq!(sample.storage.store_bytes, tracked);
    assert_ne!(tracked, cap::recount(&store, 1_000_000).unwrap().total());

    // The live status goes stale: back to recount.
    clock.set(now + 10_000);
    let sample = s.sample().unwrap();
    assert_eq!(sample.storage.store_bytes_source, StoreBytesSource::Recount);
    assert_eq!(
        sample.storage.store_bytes,
        cap::recount(&store, 1_000_000).unwrap().total()
    );
}

// ---------- (b) ----------

#[test]
fn b_backfill_progress_is_not_started_without_a_floor() {
    let dir = tempfile::tempdir().unwrap();
    let store = FsStore::open(dir.path()).unwrap();
    write_state(&store, 1_000_000, None);
    chunk_watermark(&store, 990_000, Some(999_999));
    let mut s = sampler(
        dir.path(),
        ManualClock::new(wall_ms()),
        FixedFree::new(123 * GB),
    );
    let sample = s.sample().unwrap();
    assert_eq!(sample.backfill.progress, BackfillProgress::NotStarted);

    // No state.json at all: not started too.
    let empty = tempfile::tempdir().unwrap();
    FsStore::open(empty.path()).unwrap();
    let mut s = sampler(
        empty.path(),
        ManualClock::new(wall_ms()),
        FixedFree::new(123 * GB),
    );
    assert_eq!(
        s.sample().unwrap().backfill.progress,
        BackfillProgress::NotStarted
    );
}

#[test]
fn b_backfill_progress_counts_committed_chunk_watermarks_clipped_to_t() {
    let dir = tempfile::tempdir().unwrap();
    let store = FsStore::open(dir.path()).unwrap();
    write_state(&store, 1_000_000, Some(975_000));
    let now = wall_ms();
    // Live range [l0, live_hi] is outside T and never counts.
    watermark(&store, "checkpoint_blob", Some(1_000_500), now - 1_000);
    chunk_watermark(&store, 990_000, Some(999_999));
    chunk_watermark(&store, 980_000, Some(984_999));

    let mut s = sampler(dir.path(), ManualClock::new(now), FixedFree::new(123 * GB));
    let sample = s.sample().unwrap();
    match sample.backfill.progress {
        BackfillProgress::Counted { n, d, ratio } => {
            assert_eq!(n, 15_000);
            assert_eq!(d, 25_000);
            assert!((ratio - 0.6).abs() < 1e-9, "ratio {ratio}");
        }
        other => panic!("expected counted progress, got {other:?}"),
    }
    // The partial chunk [980000, 989999] committed up to 984999 is 50 %.
    let partial = suix::dash::snapshot::chunk_pct(980_000, 989_999, Some(984_999));
    assert!((partial - 0.5).abs() < 1e-9, "chunk_pct {partial}");
    assert_eq!(suix::dash::snapshot::chunk_pct(980_000, 989_999, None), 0.0);

    // A watermark above the chunk hi is clipped: the partial chunk's watermark at 995000
    // counts only to 989999.
    chunk_watermark(&store, 980_000, Some(995_000));
    let sample = s.sample().unwrap();
    match sample.backfill.progress {
        BackfillProgress::Counted { n, d, .. } => {
            assert_eq!(n, 20_000);
            assert_eq!(d, 25_000);
        }
        other => panic!("expected counted progress, got {other:?}"),
    }
}

// ---------- (c) ----------

#[test]
fn c_process_state_has_the_five_states_of_the_spec() {
    let now = 1_800_000_000_000;
    let me = std::process::id();

    assert_eq!(process_state(None, now), ProcessState::NeverStarted);
    assert_eq!(process_state(None, now).label(), "never started");

    let mut exited = status(Role::Live, me, now - 100_000, now - 50_000);
    exited.state = ProcState::Exited;
    exited.exit = Some(Exit {
        at_ms: now - 50_000,
        reason: "stopped".into(),
    });
    assert_eq!(
        process_state(Some(&exited), now),
        ProcessState::Stopped {
            reason: "stopped".into()
        }
    );
    assert_eq!(
        process_state(Some(&exited), now).label(),
        "stopped: stopped"
    );

    let fresh = status(Role::Live, me, now - 100_000, now - 3_000);
    assert_eq!(process_state(Some(&fresh), now), ProcessState::Running);
    assert_eq!(process_state(Some(&fresh), now).label(), "running");

    let stale = status(Role::Live, me, now - 100_000, now - 3_001);
    assert_eq!(
        process_state(Some(&stale), now),
        ProcessState::NotResponding
    );
    assert_eq!(process_state(Some(&stale), now).label(), "not responding");

    let gone = status(Role::Live, dead_pid(), now - 100_000, now - 500);
    assert_eq!(process_state(Some(&gone), now), ProcessState::Killed);
    assert_eq!(
        process_state(Some(&gone), now).label(),
        "stopped (no exit record: killed or crashed)"
    );
}

#[test]
fn c_sampler_reports_process_state_per_role_from_the_status_files() {
    let dir = tempfile::tempdir().unwrap();
    let store = FsStore::open(dir.path()).unwrap();
    write_state(&store, 1_000_000, Some(975_000));
    let now = wall_ms();
    write_status(
        dir.path(),
        &status(Role::Live, std::process::id(), now - 60_000, now),
    );
    let mut s = sampler(dir.path(), ManualClock::new(now), FixedFree::new(123 * GB));
    let sample = s.sample().unwrap();
    assert_eq!(sample.processes.live.state, ProcessState::Running);
    assert_eq!(sample.processes.backfill.state, ProcessState::NeverStarted);
}

// ---------- (d) ----------

#[test]
fn d_alerts_fire_at_the_spec_boundaries() {
    let t = AlertThresholds::default();
    assert_eq!(t.lag_s, 60.0);
    assert_eq!(t.store_pct, 90.0);
    assert_eq!(t.free_bytes, 10 * GB);
    let max = 50 * GB;

    let lag = |v: Option<f64>| alerts::evaluate(&t, v, 0, max, 100 * GB).lag;
    assert!(!lag(Some(60.0)).firing, "lag 60.0 must not fire");
    assert!(lag(Some(60.1)).firing, "lag 60.1 must fire");
    let none = lag(None);
    assert!(none.firing, "lag None must fire");
    assert_eq!(none.value_text.as_deref(), Some("no live data"));

    let store = |b: u64| alerts::evaluate(&t, Some(1.0), b, max, 100 * GB).store;
    assert!(store(45 * GB).firing, "store exactly 90 % must fire");
    assert!(!store(45 * GB - 1).firing, "store just under 90 %");

    let free = |f: u64| alerts::evaluate(&t, Some(1.0), 0, max, f).free;
    assert!(!free(10 * GB).firing, "free exactly 10 GB must not fire");
    assert!(
        free(10 * GB - 1).firing,
        "free 1 byte under 10 GB must fire"
    );
}

#[test]
fn d_sample_carries_the_three_alerts() {
    let dir = tempfile::tempdir().unwrap();
    let store = FsStore::open(dir.path()).unwrap();
    write_state(&store, 1_000_000, Some(975_000));
    let mut s = sampler(
        dir.path(),
        ManualClock::new(wall_ms()),
        FixedFree::new(10 * GB),
    );
    let sample = s.sample().unwrap();
    let ids: Vec<&str> = sample.alerts.iter().map(|a| a.id.as_str()).collect();
    assert_eq!(ids, vec!["lag", "store", "free"]);
    // No live watermark: lag alert firing.
    assert!(sample.alerts[0].firing);
    assert!(!sample.alerts[2].firing, "free exactly 10 GB");
}

// ---------- (e) ----------

#[test]
fn e_429_deltas_follow_the_instance_rule_and_the_24_h_window() {
    let t0 = 1_800_000_000_000;
    let a = Instance {
        pid: 100,
        started_at_ms: t0,
    };
    let mut d = Delta429::default();
    assert_eq!(d.observe(t0, a, 0), 0);
    assert_eq!(d.observe(t0 + 1_000, a, 2), 2);
    assert_eq!(d.observe(t0 + 2_000, a, 5), 3);
    let dir = tempfile::tempdir().unwrap();
    let mut h = History::open(dir.path(), t0).unwrap();
    let record = |at_ms: u64, delta_429: u64| HistoryRecord {
        sampled_at_ms: at_ms,
        lag_s: None,
        store_bytes: 0,
        free_bytes: 0,
        download_bps: None,
        streams: None,
        delta_429,
    };
    h.append_record(&record(t0, 0)).unwrap();
    h.append_record(&record(t0 + 1_000, 2)).unwrap();
    h.append_record(&record(t0 + 2_000, 3)).unwrap();
    assert_eq!(h.count_429(t0 + 2_000), 5);

    // New pid: the full value counts.
    let b = Instance {
        pid: 200,
        started_at_ms: t0 + 3_000,
    };
    assert_eq!(d.observe(t0 + 3_000, b, 1), 1);
    h.append_record(&record(t0 + 3_000, 1)).unwrap();
    assert_eq!(h.count_429(t0 + 3_000), 6);

    // Samples older than 24 h leave the window: the first three samples (sum 5).
    let later = t0 + 2_000 + 24 * HOUR_MS + 1;
    assert_eq!(h.count_429(later), 1);
    // Exactly 24 h old is still in the window: only the sample at t0 + 3 s (delta 1).
    assert_eq!(h.count_429(t0 + 3_000 + 24 * HOUR_MS), 1);
}

#[test]
fn e_429_deltas_survive_a_history_reload() {
    let dir = tempfile::tempdir().unwrap();
    let store_dir = tempfile::tempdir().unwrap();
    let store = FsStore::open(store_dir.path()).unwrap();
    write_state(&store, 1_000_000, Some(975_000));
    let t0 = wall_ms();
    let clock = ManualClock::new(t0);
    let mut s = sampler(store_dir.path(), clock.clone(), FixedFree::new(123 * GB));
    let mut h = History::open(dir.path(), t0).unwrap();

    let mut live = status(Role::Live, 100, t0 - 5_000, t0);
    for (i, c) in [0, 2, 5].into_iter().enumerate() {
        let at = t0 + i as u64 * 1_000;
        clock.set(at);
        live.updated_at_ms = at;
        live.archive.as_mut().unwrap().fetch_429_total = c;
        write_status(store_dir.path(), &live);
        h.append(&s.sample().unwrap()).unwrap();
    }
    assert_eq!(h.count_429(t0 + 2_000), 5);

    let mut backfill = status(Role::Backfill, 300, t0, t0 + 3_000);
    backfill.archive.as_mut().unwrap().fetch_429_total = 4;
    write_status(store_dir.path(), &backfill);
    let mut live2 = status(Role::Live, 200, t0 + 3_000, t0 + 3_000);
    live2.archive.as_mut().unwrap().fetch_429_total = 1;
    write_status(store_dir.path(), &live2);
    clock.set(t0 + 3_000);
    h.append(&s.sample().unwrap()).unwrap();
    // live new pid +1, backfill first seen +4.
    assert_eq!(h.count_429(t0 + 3_000), 10);

    drop(h);
    let h = History::open(dir.path(), t0 + 4_000).unwrap();
    assert_eq!(h.count_429(t0 + 4_000), 10);
}

// ---------- archive: null (simplify-status.md item D) ----------

#[test]
fn archive_null_is_shown_as_no_archive_data_yet() {
    let dir = tempfile::tempdir().unwrap();
    let store = FsStore::open(dir.path()).unwrap();
    write_state(&store, 1_000_000, Some(975_000));
    let now = wall_ms();
    // live failed at first start, before its archive client existed (smoke.txt).
    let mut live = status(Role::Live, std::process::id(), now - 1_000, now);
    live.state = ProcState::Exited;
    live.exit = Some(Exit {
        at_ms: now,
        reason: "error: full node GetServiceInfo: connection refused".into(),
    });
    live.archive = None;
    live.control_applied = None;
    write_status(dir.path(), &live);

    let mut s = sampler(dir.path(), ManualClock::new(now), FixedFree::new(123 * GB));
    let sample = s.sample().unwrap();
    assert_eq!(sample.archive.live, ArchivePanel::NoArchiveDataYet);
    assert_eq!(sample.archive.live.label(), Some("no archive data yet"));
    assert_eq!(
        sample.control.applied_by_live,
        ControlAppliedView::NoControlAppliedYet
    );
    // Backfill never wrote a status: no archive data yet either.
    assert_eq!(sample.archive.backfill, ArchivePanel::NoArchiveDataYet);

    // With an archive object the panel carries its values.
    let mut live = status(Role::Live, std::process::id(), now - 1_000, now);
    live.archive.as_mut().unwrap().streams = 6;
    write_status(dir.path(), &live);
    let sample = s.sample().unwrap();
    match &sample.archive.live {
        ArchivePanel::Data(a) => assert_eq!(a.streams, 6),
        other => panic!("expected archive data, got {other:?}"),
    }
    assert_eq!(sample.archive.live.label(), None);
}
