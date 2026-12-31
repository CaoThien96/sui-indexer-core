//! Unit server (monitoring-dashboard plan.md unit 4, spec "HTTP surface", D7, "History",
//! "429 window"): `suix dash` on an ephemeral 127.0.0.1 port over a fixture store and a temp
//! history dir. Tests (a)-(j) of the plan. Requests are raw HTTP/1.1 over TCP so the tests can
//! send any Host, Origin and Content-Type.

use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
use std::time::Duration;
use std::time::Instant;
use std::time::SystemTime;
use std::time::UNIX_EPOCH;

use suix::cap::FreeSpace;
use suix::control::Control;
use suix::dash::alerts::AlertThresholds;
use suix::dash::control::WriteError;
use suix::dash::history::History;
use suix::dash::history::HistoryRecord;
use suix::dash::server::Dash;
use suix::dash::server::DashConfig;
use suix::dash::server::ListenRefused;
use suix::dash::server::status_for;
use suix::dash::snapshot::Clock;
use suix::dash::snapshot::SamplerConfig;
use suix::dash::snapshot::SystemClock;
use suix::status::ArchiveStatus;
use suix::status::ControlApplied;
use suix::status::Exit;
use suix::status::LiveStatus;
use suix::status::ProcState;
use suix::status::Role;
use suix::status::StatusV1;
use suix::store::FsStore;
use suix::store::State;
use tokio::io::AsyncBufReadExt as _;
use tokio::io::AsyncReadExt as _;
use tokio::io::AsyncWriteExt as _;
use tokio::io::BufReader;
use tokio::net::TcpStream;

const GB: u64 = 1_000_000_000;
const HOUR_MS: u64 = 3_600_000;
const CAP: usize = 8;
const CONTROL: &str = "# knobs\npaused = false\nmax_streams = 4\n";

/// Every element id the page binds (app.js looks each one up by id).
const PAGE_IDS: &[&str] = &[
    "sampled-at",
    "conn-state",
    "alert-lag",
    "alert-store",
    "alert-free",
    "live-state",
    "live-tip",
    "live-hi",
    "live-lag-s",
    "live-lag-cp",
    "live-fullnode-error",
    "backfill-state",
    "backfill-progress",
    "backfill-progress-detail",
    "backfill-chunks",
    "backfill-current-chunk",
    "backfill-budget",
    "backfill-exit",
    "coverage-l0",
    "coverage-floor",
    "coverage-stored",
    "coverage-ranges",
    "coverage-missing",
    "storage-bytes",
    "storage-source",
    "storage-max",
    "storage-backfill-max",
    "storage-free",
    "storage-meter",
    "proc-live-state",
    "proc-live-error",
    "proc-backfill-state",
    "proc-backfill-error",
    "archive-live",
    "archive-backfill",
    "archive-429",
    "archive-429-note",
    "archive-download",
    "archive-fetch",
    "control-paused",
    "control-max-streams",
    "control-parse-error",
    "control-applied-live",
    "control-applied-backfill",
    "pause-copy",
    "btn-pause",
    "btn-resume",
    "streams-input",
    "btn-streams-set",
    "control-result",
    "chart-lag",
    "chart-store",
    "chart-rate",
    "chart-429",
];

// ---------- helpers ----------

struct ManualClock(AtomicU64);

impl ManualClock {
    fn new(now_ms: u64) -> Arc<Self> {
        Arc::new(Self(AtomicU64::new(now_ms)))
    }

    fn set(&self, now_ms: u64) {
        self.0.store(now_ms, Ordering::SeqCst);
    }

    fn get(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
}

impl Clock for ManualClock {
    fn now_ms(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
}

struct FixedFree(Mutex<u64>);

impl FreeSpace for FixedFree {
    fn free_bytes(&self, _dir: &Path) -> anyhow::Result<u64> {
        Ok(*self.0.lock().unwrap())
    }
}

fn free() -> Arc<FixedFree> {
    Arc::new(FixedFree(Mutex::new(123 * GB)))
}

fn wall_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

fn watermark(store: &FsStore, key: &str, hi: u64, ts_ms: u64) {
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

fn status(role: Role, updated_at_ms: u64, fetch_429_total: u64) -> StatusV1 {
    StatusV1 {
        v: 1,
        role,
        pid: std::process::id(),
        started_at_ms: 1_000,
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
            fetch_ok_total: 10,
            fetch_429_total,
            fetch_err_total: 0,
            bytes_total: 1_000,
        }),
        control_applied: Some(ControlApplied {
            max_streams: Some(4),
            paused: false,
        }),
        live: (role == Role::Live).then_some(LiveStatus { live_bytes: 300 }),
        backfill: None,
    }
}

fn write_status(store: &Path, s: &StatusV1) {
    let path = suix::status::status_path(store, s.role);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, serde_json::to_vec(s).unwrap()).unwrap();
}

/// A store with state.json, a live watermark, a few blobs, a fresh live status and control.toml.
struct Fixture {
    _dir: tempfile::TempDir,
    store: PathBuf,
    history: PathBuf,
    control: PathBuf,
}

fn fixture(now_ms: u64) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let store_dir = dir.path().join("store");
    let store = FsStore::open(&store_dir).unwrap();
    store
        .write_state(&State {
            chain_id: "test".into(),
            l0: 1_000_000,
            floor: Some(975_000),
            floor_time: "2024-10-14T00:00:00Z".into(),
        })
        .unwrap();
    watermark(&store, "checkpoint_blob", 1_000_300, now_ms - 2_000);
    for n in [1_000_000, 1_000_300] {
        store.put_blob(n, &[7u8; 100]).unwrap();
    }
    write_status(&store_dir, &status(Role::Live, now_ms, 0));
    let control = dir.path().join("control.toml");
    std::fs::write(&control, CONTROL).unwrap();
    Fixture {
        history: dir.path().join("history"),
        store: store_dir,
        control,
        _dir: dir,
    }
}

fn cfg(f: &Fixture, listen: &str, tick_every: Option<Duration>) -> DashConfig {
    DashConfig {
        listen: listen.into(),
        history_dir: f.history.clone(),
        sampler: SamplerConfig {
            store_dir: f.store.clone(),
            control_path: f.control.clone(),
            store_max_bytes: 50 * GB,
            backfill_max_bytes: 47 * GB,
            alerts: AlertThresholds::default(),
        },
        // Nothing listens there: the tip request fails fast and the page shows fullnode_error.
        fullnode_url: "http://127.0.0.1:9".into(),
        max_streams_cap: CAP,
        tip_every: Duration::from_secs(1),
        tick_every,
    }
}

async fn start(f: &Fixture, clock: Arc<dyn Clock>) -> Dash {
    Dash::start(cfg(f, "127.0.0.1:0", None), clock, free())
        .await
        .expect("dash starts")
}

struct Resp {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

impl Resp {
    fn json(&self) -> serde_json::Value {
        serde_json::from_str(&self.body).unwrap_or_else(|e| panic!("{e}: {}", self.body))
    }
}

/// One HTTP/1.1 request with Connection: close; the Host header is sent as given.
async fn http(
    dash: &Dash,
    method: &str,
    path: &str,
    host: &str,
    headers: &[(&str, &str)],
    body: Option<&str>,
) -> Resp {
    let mut s = TcpStream::connect(dash.addr()).await.unwrap();
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n");
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    if let Some(b) = body {
        req.push_str(&format!("Content-Length: {}\r\n", b.len()));
    }
    req.push_str("\r\n");
    if let Some(b) = body {
        req.push_str(b);
    }
    s.write_all(req.as_bytes()).await.unwrap();
    let mut raw = vec![];
    tokio::time::timeout(Duration::from_secs(10), s.read_to_end(&mut raw))
        .await
        .expect("answer within 10 s")
        .unwrap();
    let text = String::from_utf8_lossy(&raw).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let mut lines = head.lines();
    let status = lines
        .next()
        .and_then(|l| l.split(' ').nth(1))
        .and_then(|c| c.parse().ok())
        .unwrap_or_else(|| panic!("no status line: {text}"));
    let headers = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string()))
        .collect();
    Resp {
        status,
        headers,
        body: body.to_string(),
    }
}

fn host(dash: &Dash) -> String {
    format!("127.0.0.1:{}", dash.addr().port())
}

async fn get(dash: &Dash, path: &str) -> Resp {
    http(dash, "GET", path, &host(dash), &[], None).await
}

async fn post_control(dash: &Dash, body: &str) -> Resp {
    let token = dash.token().to_string();
    http(
        dash,
        "POST",
        "/api/control",
        &host(dash),
        &[
            ("X-Suix-Dash-Token", &token),
            ("Content-Type", "application/json"),
        ],
        Some(body),
    )
    .await
}

fn control_file(f: &Fixture) -> Control {
    toml::from_str(&std::fs::read_to_string(&f.control).unwrap()).unwrap()
}

fn no_dash_new(f: &Fixture) -> bool {
    std::fs::read_dir(f.control.parent().unwrap())
        .unwrap()
        .flatten()
        .all(|e| !e.file_name().to_string_lossy().contains(".dash-new"))
}

fn json_path<'a>(v: &'a serde_json::Value, path: &str) -> Option<&'a serde_json::Value> {
    path.split('.').try_fold(v, |v, k| v.get(k))
}

// ---------- (a) ----------

#[tokio::test]
async fn a_non_loopback_listen_is_refused_with_exit_code_2() {
    let now = wall_ms();
    let f = fixture(now);
    for listen in ["0.0.0.0:0", "[::]:0"] {
        let err = match Dash::start(cfg(&f, listen, None), ManualClock::new(now), free()).await {
            Ok(_) => panic!("{listen} must be refused"),
            Err(e) => e,
        };
        assert!(
            err.downcast_ref::<ListenRefused>().is_some(),
            "{listen}: {err:#}"
        );
    }

    // The binary: `suix dash --listen 0.0.0.0:0` exits 2 before binding anything.
    let config = f.store.parent().unwrap().join("suix.toml");
    std::fs::write(
        &config,
        format!(
            "store_dir = \"{}\"\narchive_url = \"http://127.0.0.1:9\"\nfullnode_url = \"http://127.0.0.1:9\"\ncontrol_path = \"{}\"\n",
            f.store.display(),
            f.control.display()
        ),
    )
    .unwrap();
    for listen in ["0.0.0.0:0", "[::]:0"] {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_suix"))
            .arg("--config")
            .arg(&config)
            .args(["dash", "--listen", listen, "--history-dir"])
            .arg(&f.history)
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(2), "{listen}: {stderr}");
        assert!(stderr.contains("loopback"), "{listen}: {stderr}");
    }
}

// ---------- (b) ----------

#[tokio::test]
async fn b_foreign_host_gets_421_on_every_route_and_local_hosts_200() {
    let now = wall_ms();
    let f = fixture(now);
    let dash = start(&f, ManualClock::new(now)).await;
    dash.tick().await.unwrap();
    let token = dash.token().to_string();
    for (method, path) in [
        ("GET", "/"),
        ("GET", "/api/status"),
        ("GET", "/api/events"),
        ("GET", "/api/history"),
        ("POST", "/api/control"),
        ("GET", "/no-such-route"),
    ] {
        let r = http(
            &dash,
            method,
            path,
            "evil.example",
            &[
                ("X-Suix-Dash-Token", &token),
                ("Content-Type", "application/json"),
            ],
            (method == "POST").then_some("{\"paused\":true}"),
        )
        .await;
        assert_eq!(r.status, 421, "{method} {path}");
    }
    // Same port, wrong host name; right name, wrong port.
    for bad in [
        "evil.example:".to_string() + &dash.addr().port().to_string(),
        "127.0.0.1:1".to_string(),
    ] {
        let r = http(&dash, "GET", "/api/status", &bad, &[], None).await;
        assert_eq!(r.status, 421, "{bad}");
    }
    assert_eq!(control_file(&f), toml::from_str(CONTROL).unwrap());
    let port = dash.addr().port();
    for h in [format!("127.0.0.1:{port}"), format!("localhost:{port}")] {
        for path in ["/", "/api/status", "/api/history"] {
            let r = http(&dash, "GET", path, &h, &[], None).await;
            assert_eq!(r.status, 200, "{h} {path}");
        }
    }
    dash.shutdown().await;
}

// ---------- (c) ----------

#[tokio::test]
async fn c_control_needs_token_own_origin_and_json() {
    let now = wall_ms();
    let f = fixture(now);
    let dash = start(&f, ManualClock::new(now)).await;
    let h = host(&dash);
    let token = dash.token().to_string();
    let own_origin = format!("http://{h}");
    let body = "{\"paused\":true}";
    let mut answers = vec![];

    let r = http(
        &dash,
        "POST",
        "/api/control",
        &h,
        &[("Content-Type", "application/json")],
        Some(body),
    )
    .await;
    assert_eq!(r.status, 403, "no token");
    answers.push(r);
    let r = http(
        &dash,
        "POST",
        "/api/control",
        &h,
        &[
            ("X-Suix-Dash-Token", "wrong"),
            ("Content-Type", "application/json"),
        ],
        Some(body),
    )
    .await;
    assert_eq!(r.status, 403, "wrong token");
    answers.push(r);
    let r = http(
        &dash,
        "POST",
        "/api/control",
        &h,
        &[
            ("X-Suix-Dash-Token", &token),
            ("Origin", "http://evil.example"),
            ("Content-Type", "application/json"),
        ],
        Some(body),
    )
    .await;
    assert_eq!(r.status, 403, "foreign origin");
    answers.push(r);
    let r = http(
        &dash,
        "POST",
        "/api/control",
        &h,
        &[
            ("X-Suix-Dash-Token", &token),
            ("Content-Type", "text/plain"),
        ],
        Some(body),
    )
    .await;
    assert!(
        r.status == 403 || r.status == 415,
        "text/plain: {}",
        r.status
    );
    answers.push(r);
    assert_eq!(std::fs::read_to_string(&f.control).unwrap(), CONTROL);

    // Valid, with the page's own Origin: 200 with the new file values, file changed.
    let r = http(
        &dash,
        "POST",
        "/api/control",
        &h,
        &[
            ("X-Suix-Dash-Token", &token),
            ("Origin", &own_origin),
            ("Content-Type", "application/json"),
        ],
        Some(body),
    )
    .await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.json()["paused"], true);
    assert_eq!(r.json()["max_streams"], 4);
    assert!(control_file(&f).paused);
    answers.push(r);

    // cap + 1: 400, file unchanged.
    let before = std::fs::read(&f.control).unwrap();
    let r = post_control(&dash, &format!("{{\"max_streams\":{}}}", CAP + 1)).await;
    assert_eq!(r.status, 400, "{}", r.body);
    assert_eq!(std::fs::read(&f.control).unwrap(), before);
    answers.push(r);

    answers.push(get(&dash, "/").await);
    answers.push(get(&dash, "/api/history").await);
    for r in &answers {
        assert!(
            r.headers
                .iter()
                .all(|(k, _)| !k.starts_with("access-control-")),
            "CORS header in {:?}",
            r.headers
        );
    }
    dash.shutdown().await;
}

// ---------- (d) ----------

#[tokio::test]
async fn d_status_has_every_sample_field_and_page_has_token_and_ids() {
    let now = wall_ms();
    let f = fixture(now);
    let mut exited = status(Role::Backfill, now, 0);
    exited.state = ProcState::Exited;
    exited.exit = Some(Exit {
        at_ms: now,
        reason: "cap reached: store 47000000000 bytes".into(),
    });
    write_status(&f.store, &exited);
    let dash = start(&f, ManualClock::new(now)).await;
    dash.tick().await.unwrap();

    let r = get(&dash, "/api/status").await;
    assert_eq!(r.status, 200);
    assert!(
        r.headers
            .iter()
            .any(|(k, v)| k == "content-type" && v.starts_with("application/json"))
    );
    let v = r.json();
    for path in [
        "sampled_at_ms",
        "live.tip",
        "live.tip_at_ms",
        "live.fullnode_error",
        "live.live_hi",
        "live.live_hi_timestamp_ms",
        "live.lag_s",
        "live.lag_cp",
        "coverage.l0",
        "coverage.floor",
        "coverage.ranges",
        "coverage.missing",
        "coverage.stored_checkpoints",
        "backfill.progress",
        "backfill.current_chunk",
        "storage.store_bytes",
        "storage.store_bytes_source",
        "storage.store_max_bytes",
        "storage.backfill_max_bytes",
        "storage.free_bytes",
        "processes.live.state",
        "processes.live.label",
        "processes.live.last_error",
        "processes.live.exit",
        "processes.backfill.state",
        "processes.backfill.label",
        "processes.backfill.last_error",
        "processes.backfill.exit",
        "archive.live",
        "archive.backfill",
        "archive.count_429_window",
        "archive.download_bps",
        "archive.fetch_cps",
        "control.file.paused",
        "control.file.max_streams",
        "control.file.parse_error",
        "control.applied_by_live",
        "control.applied_by_backfill",
        "alerts",
    ] {
        assert!(json_path(&v, path).is_some(), "missing {path} in {v}");
    }
    assert_eq!(v["live"]["live_hi"], 1_000_300);
    assert_eq!(v["storage"]["free_bytes"], 123 * GB);
    assert_eq!(v["alerts"].as_array().unwrap().len(), 3);
    // Stopped nests the reason ({"state":"stopped","reason":{"reason":..}}); the page shows label.
    assert_eq!(v["processes"]["backfill"]["state"]["state"], "stopped");
    assert_eq!(
        v["processes"]["backfill"]["label"],
        "stopped: cap reached: store 47000000000 bytes"
    );
    assert_eq!(v["processes"]["live"]["label"], "running");

    let page = get(&dash, "/").await;
    assert_eq!(page.status, 200);
    assert!(
        page.headers
            .iter()
            .any(|(k, v)| k == "content-type" && v.starts_with("text/html"))
    );
    assert!(page.body.contains(dash.token()), "token not in page");
    for id in PAGE_IDS {
        assert!(
            page.body.contains(&format!("id=\"{id}\"")),
            "no element id {id}"
        );
        assert!(
            page.body.contains(&format!("'{id}'")),
            "app.js does not bind {id}"
        );
    }
    // The page renders the process state from label, not the nested state object.
    assert!(
        page.body.contains(".label"),
        "page does not use the state label"
    );
    // Pause copy from the spec.
    assert!(
        page.body
            .contains("Pause stops archive fetches only (backfill and live gap fill).")
    );
    dash.shutdown().await;
}

// ---------- (e) ----------

/// Reads SSE events (chunked body) and returns the first sample with live_hi == want.
async fn wait_live_hi(reader: &mut BufReader<TcpStream>, want: u64) -> serde_json::Value {
    let mut buf = String::new();
    loop {
        let mut size = String::new();
        reader.read_line(&mut size).await.unwrap();
        let size = usize::from_str_radix(size.trim(), 16).expect("chunk size");
        assert!(size > 0, "event stream ended");
        let mut chunk = vec![0; size + 2];
        reader.read_exact(&mut chunk).await.unwrap();
        buf.push_str(&String::from_utf8_lossy(&chunk[..size]));
        while let Some(end) = buf.find("\n\n") {
            let event: String = buf.drain(..end + 2).collect();
            for line in event.lines() {
                if let Some(data) = line.strip_prefix("data:") {
                    let v: serde_json::Value = serde_json::from_str(data.trim()).unwrap();
                    if v["live"]["live_hi"] == want {
                        return v;
                    }
                }
            }
        }
    }
}

#[tokio::test]
async fn e_events_deliver_a_watermark_change_within_1_5_s() {
    let now = wall_ms();
    let f = fixture(now);
    let dash = Dash::start(
        cfg(&f, "127.0.0.1:0", Some(Duration::from_secs(1))),
        Arc::new(SystemClock),
        free(),
    )
    .await
    .unwrap();
    let s = TcpStream::connect(dash.addr()).await.unwrap();
    let mut reader = BufReader::new(s);
    let req = format!(
        "GET /api/events HTTP/1.1\r\nHost: {}\r\nAccept: text/event-stream\r\n\r\n",
        host(&dash)
    );
    reader.get_mut().write_all(req.as_bytes()).await.unwrap();
    let mut line = String::new();
    reader.read_line(&mut line).await.unwrap();
    assert!(line.contains(" 200 "), "{line}");
    loop {
        line.clear();
        reader.read_line(&mut line).await.unwrap();
        if line == "\r\n" {
            break;
        }
        let l = line.to_ascii_lowercase();
        assert!(!l.starts_with("access-control-"), "{line}");
    }
    tokio::time::timeout(Duration::from_secs(5), wait_live_hi(&mut reader, 1_000_300))
        .await
        .expect("first sample");

    let store = FsStore::open(&f.store).unwrap();
    let mut worst = Duration::ZERO;
    for hi in 1_000_301..1_000_304 {
        let changed = Instant::now();
        watermark(&store, "checkpoint_blob", hi, wall_ms() - 1_000);
        tokio::time::timeout(Duration::from_secs(5), wait_live_hi(&mut reader, hi))
            .await
            .expect("event for the new live_hi");
        worst = worst.max(changed.elapsed());
    }
    eprintln!("worst watermark -> event: {worst:?}");
    assert!(worst <= Duration::from_millis(1_500), "{worst:?}");
    dash.shutdown().await;
}

// ---------- (f) ----------

#[tokio::test]
async fn f_history_returns_at_most_1440_buckets_none_older_than_24_h() {
    let now = wall_ms();
    let f = fixture(now);
    {
        let mut h = History::open(&f.history, now).unwrap();
        // 25 h of samples every 30 s.
        let mut t = now - 25 * HOUR_MS;
        while t <= now {
            h.append_record(&HistoryRecord {
                sampled_at_ms: t,
                lag_s: Some(1.0),
                store_bytes: 5,
                free_bytes: 6,
                download_bps: Some(7.0),
                streams: Some(4.0),
                delta_429: 1,
            })
            .unwrap();
            t += 30_000;
        }
    }
    let dash = start(&f, ManualClock::new(now)).await;
    let r = get(&dash, "/api/history").await;
    assert_eq!(r.status, 200);
    let v = r.json();
    let buckets = v["buckets"].as_array().unwrap();
    assert!(buckets.len() <= 1_440, "{} buckets", buckets.len());
    assert!(buckets.len() >= 1_439, "{} buckets", buckets.len());
    for b in buckets {
        let start = b["start_ms"].as_u64().unwrap();
        assert!(
            start + 24 * HOUR_MS >= now,
            "bucket {start} older than 24 h"
        );
        assert!(start <= now);
    }
    dash.shutdown().await;
}

// ---------- (f2) ----------

#[tokio::test]
async fn f2_history_on_a_minute_boundary_has_exactly_1440_buckets() {
    let wall = wall_ms();
    // now is an exact multiple of 60,000 ms, so the cutoff now - 24 h is a bucket start.
    let now = (wall / 60_000) * 60_000;
    let f = fixture(now);
    {
        let mut h = History::open(&f.history, now).unwrap();
        // One record per minute from now - 24 h through now, inclusive.
        let mut t = now - 24 * HOUR_MS;
        while t <= now {
            h.append_record(&HistoryRecord {
                sampled_at_ms: t,
                lag_s: Some(1.0),
                store_bytes: 5,
                free_bytes: 6,
                download_bps: Some(7.0),
                streams: Some(4.0),
                delta_429: 1,
            })
            .unwrap();
            t += 60_000;
        }
    }
    let dash = start(&f, ManualClock::new(now)).await;
    let r = get(&dash, "/api/history").await;
    assert_eq!(r.status, 200);
    let v = r.json();
    let buckets = v["buckets"].as_array().unwrap();
    assert_eq!(buckets.len(), 1_440, "{} buckets", buckets.len());
    let cutoff = now - 24 * HOUR_MS;
    for b in buckets {
        assert!(b["start_ms"].as_u64().unwrap() > cutoff);
    }
    dash.shutdown().await;
}

// ---------- (g) ----------

#[tokio::test]
async fn g_tick_p99_is_at_most_100_ms_on_an_open_10000_file_chunk() {
    let now = wall_ms();
    let f = fixture(now);
    let store = FsStore::open(&f.store).unwrap();
    // One started, unfinished chunk [990000, 999999] of 10,000 blob files (cap::tracked stats
    // every file of an open chunk), committed up to 994999.
    for n in 990_000..1_000_000 {
        store.put_blob(n, &[1u8; 64]).unwrap();
    }
    watermark(&store, "checkpoint_blob@bf-990000", 994_999, 0);
    let clock = ManualClock::new(now);
    let dash = start(&f, clock.clone()).await;
    let first = dash.tick().await.unwrap();
    assert_eq!(
        first.storage.store_bytes_source,
        suix::dash::snapshot::StoreBytesSource::Tracked
    );
    let mut times = vec![];
    for i in 0..200u64 {
        clock.set(now + i * 1_000);
        write_status(&f.store, &status(Role::Live, now + i * 1_000, 0));
        let t = Instant::now();
        dash.tick().await.unwrap();
        times.push(t.elapsed());
    }
    times.sort();
    let p99 = times[197];
    eprintln!(
        "tick p50 {:?} p99 {:?} max {:?}",
        times[99], p99, times[199]
    );
    assert!(p99 <= Duration::from_millis(100), "tick p99 {p99:?}");
    dash.shutdown().await;
}

// ---------- (h) ----------

#[tokio::test]
async fn h_count_429_window_is_filled_and_survives_a_restart() {
    let now = wall_ms();
    let f = fixture(now);
    let clock = ManualClock::new(now);
    let dash = start(&f, clock.clone()).await;
    for (i, total) in [0u64, 2, 5].into_iter().enumerate() {
        let t = now + i as u64 * 1_000;
        clock.set(t);
        write_status(&f.store, &status(Role::Live, t, total));
        let s = dash.tick().await.unwrap();
        let v = get(&dash, "/api/status").await.json();
        assert!(
            !v["archive"]["count_429_window"].is_null(),
            "null after tick {i}"
        );
        assert_eq!(
            s.archive.count_429_window,
            v["archive"]["count_429_window"].as_u64()
        );
    }
    let v = get(&dash, "/api/status").await.json();
    assert_eq!(v["archive"]["count_429_window"], 5);
    dash.shutdown().await;

    clock.set(now + 10_000);
    write_status(&f.store, &status(Role::Live, now + 10_000, 5));
    let dash = start(&f, clock.clone()).await;
    dash.tick().await.unwrap();
    let v = get(&dash, "/api/status").await.json();
    assert_eq!(v["archive"]["count_429_window"], 5);
    dash.shutdown().await;
}

// ---------- (i) ----------

#[tokio::test]
async fn i_minute_prune_drops_a_record_that_crosses_24_h_without_a_restart() {
    let wall = wall_ms();
    // Ten minutes into an hour two hours ago.
    let t0 = (wall / HOUR_MS) * HOUR_MS - 2 * HOUR_MS + 600_000;
    let f = fixture(t0);
    {
        let mut h = History::open(&f.history, t0).unwrap();
        h.append_record(&HistoryRecord {
            sampled_at_ms: t0,
            lag_s: Some(1.0),
            store_bytes: 5,
            free_bytes: 6,
            download_bps: None,
            streams: None,
            delta_429: 7,
        })
        .unwrap();
    }
    let segment = f.history.join(suix::dash::history::segment_name(t0));
    assert!(segment.exists());
    let clock = ManualClock::new(t0 + 60_000);
    write_status(&f.store, &status(Role::Live, clock.get(), 0));
    let dash = start(&f, clock.clone()).await;
    dash.tick().await.unwrap();
    let v = get(&dash, "/api/status").await.json();
    assert_eq!(v["archive"]["count_429_window"], 7);
    let bucket0 = t0 - t0 % 60_000;
    let has_t0 = |v: &serde_json::Value| {
        v["buckets"]
            .as_array()
            .unwrap()
            .iter()
            .any(|b| b["start_ms"].as_u64() == Some(bucket0))
    };
    assert!(has_t0(&get(&dash, "/api/history").await.json()));

    // 25 h later, same server: the record and its segment are gone.
    clock.set(t0 + 25 * HOUR_MS);
    write_status(&f.store, &status(Role::Live, clock.get(), 0));
    dash.tick().await.unwrap();
    let v = get(&dash, "/api/status").await.json();
    assert_eq!(v["archive"]["count_429_window"], 0);
    assert!(!has_t0(&get(&dash, "/api/history").await.json()));
    assert!(
        !segment.exists(),
        "segment {} not pruned",
        segment.display()
    );
    dash.shutdown().await;
}

// ---------- (j) ----------

#[test]
fn j_write_error_mapping() {
    assert_eq!(status_for(&WriteError::OutOfRange), 400);
    assert_eq!(status_for(&WriteError::Invalid), 409);
    assert_eq!(status_for(&WriteError::Conflict), 409);
    assert_eq!(status_for(&WriteError::Write(anyhow::anyhow!("disk"))), 500);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn j_one_shared_writer_two_concurrent_posts_both_land() {
    let now = wall_ms();
    let f = fixture(now);
    let dash = start(&f, ManualClock::new(now)).await;
    for round in 0..50 {
        std::fs::write(&f.control, CONTROL).unwrap();
        let (a, b) = tokio::join!(
            post_control(&dash, "{\"paused\":true}"),
            post_control(&dash, "{\"max_streams\":3}")
        );
        assert_eq!(a.status, 200, "round {round}: {}", a.body);
        assert_eq!(b.status, 200, "round {round}: {}", b.body);
        let c = control_file(&f);
        assert!(c.paused, "round {round}");
        assert_eq!(c.max_streams, Some(3), "round {round}");
        assert!(no_dash_new(&f), "round {round}");
    }

    std::fs::write(&f.control, CONTROL).unwrap();
    for body in [
        "{\"max_streams\":-1}",
        "{\"max_streams\":2.5}",
        "{\"max_streams\":\"3\"}",
        "{\"max_streams\":0}",
        "{\"paused\":\"yes\"}",
        "{}",
        "not json",
    ] {
        let r = post_control(&dash, body).await;
        assert_eq!(r.status, 400, "{body}: {}", r.body);
        assert_eq!(
            std::fs::read_to_string(&f.control).unwrap(),
            CONTROL,
            "{body}"
        );
    }

    let broken = "paused = [\n";
    std::fs::write(&f.control, broken).unwrap();
    let r = post_control(&dash, "{\"paused\":true}").await;
    assert_eq!(r.status, 409, "{}", r.body);
    assert!(r.body.contains("fix control.toml by hand"), "{}", r.body);
    assert_eq!(std::fs::read_to_string(&f.control).unwrap(), broken);
    assert!(no_dash_new(&f));
    dash.shutdown().await;
}
