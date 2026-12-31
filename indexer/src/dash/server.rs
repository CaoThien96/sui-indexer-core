//! `suix dash` HTTP server, SSE and page (monitoring-dashboard plan unit server, spec "HTTP
//! surface", D7, "History", "429 window").
//!
//! - Binds 127.0.0.1 only; any other --listen is refused before anything is read ([ListenRefused],
//!   `suix dash` exits 2).
//! - Every request: Host must be `127.0.0.1:<port>` or `localhost:<port>`, else 421. POST
//!   /api/control also needs the per-start token header, an own Origin (when present) and a JSON
//!   content type, else 403. No CORS headers.
//! - One sampler step per tick (1 s): Sampler::sample, History::append, count_429_window from the
//!   history, the minute prune, then /api/status and the SSE broadcast get the sample. "tick p99" is
//!   logged every minute.
//! - One [ControlWriter] in the shared state, called on a blocking thread (simplify control ruling 1).

use std::convert::Infallible;
use std::io::Read as _;
use std::net::IpAddr;
use std::net::Ipv4Addr;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::sync::RwLock;
use std::time::Duration;
use std::time::Instant;

use anyhow::Context as _;
use axum::Json;
use axum::Router;
use axum::body::Bytes;
use axum::extract::Request;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::http::StatusCode;
use axum::http::header;
use axum::middleware;
use axum::middleware::Next;
use axum::response::Html;
use axum::response::IntoResponse;
use axum::response::Response;
use axum::response::sse::Event;
use axum::response::sse::KeepAlive;
use axum::response::sse::Sse;
use axum::routing::get;
use axum::routing::post;
use serde_json::json;
use tokio::sync::broadcast;
use tokio::task::JoinHandle;
use tokio_stream::StreamExt as _;
use tokio_stream::wrappers::BroadcastStream;
use tracing::info;
use tracing::warn;

use crate::cap::FreeSpace;
use crate::dash::control::Change;
use crate::dash::control::ControlWriter;
use crate::dash::control::WriteError;
use crate::dash::history::History;
use crate::dash::history::WINDOW_MS;
use crate::dash::snapshot::Clock;
use crate::dash::snapshot::Sample;
use crate::dash::snapshot::Sampler;
use crate::dash::snapshot::SamplerConfig;

/// Default --listen.
pub const DEFAULT_LISTEN: &str = "127.0.0.1:8790";
/// The header that carries the per-start token on POST.
const TOKEN_HEADER: &str = "x-suix-dash-token";
/// History prune interval (spec History: "every minute: same prune").
const PRUNE_EVERY_MS: u64 = 60_000;
/// "tick p99" log interval.
const TICK_LOG_EVERY: Duration = Duration::from_secs(60);
/// At most one "tick failed" WARN per this long.
const WARN_EVERY: Duration = Duration::from_secs(60);

const INDEX_HTML: &str = include_str!("assets/index.html");
const APP_JS: &str = include_str!("assets/app.js");

/// --listen is not 127.0.0.1 (spec D7): `suix dash` exits 2.
#[derive(Debug)]
pub struct ListenRefused(pub String);

impl std::fmt::Display for ListenRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "refusing --listen {}: suix dash listens on loopback 127.0.0.1 only",
            self.0
        )
    }
}

impl std::error::Error for ListenRefused {}

/// The listen address, or [ListenRefused] for anything but 127.0.0.1:<port>.
pub fn check_listen(listen: &str) -> anyhow::Result<SocketAddr> {
    match listen.parse::<SocketAddr>() {
        Ok(addr) if addr.ip() == IpAddr::V4(Ipv4Addr::LOCALHOST) => Ok(addr),
        _ => Err(ListenRefused(listen.to_string()).into()),
    }
}

/// What `suix dash` needs: suix.toml values and the flags.
#[derive(Debug, Clone)]
pub struct DashConfig {
    pub listen: String,
    pub history_dir: PathBuf,
    pub sampler: SamplerConfig,
    pub fullnode_url: String,
    pub max_streams_cap: usize,
    /// Tip request interval (--tip-every-s).
    pub tip_every: Duration,
    /// Sampler interval; None = no sampler task (tests call [Dash::tick]).
    pub tick_every: Option<Duration>,
}

/// HTTP status of a control write error (spec "HTTP surface").
pub fn status_for(e: &WriteError) -> StatusCode {
    match e {
        WriteError::OutOfRange => StatusCode::BAD_REQUEST,
        WriteError::Invalid | WriteError::Conflict => StatusCode::CONFLICT,
        WriteError::Write(_) => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

fn write_error_message(e: &WriteError, cap: usize) -> String {
    match e {
        WriteError::OutOfRange => format!("max_streams must be an integer in 1..={cap}"),
        WriteError::Invalid => {
            "control.toml on disk does not parse; nothing written; fix control.toml by hand".into()
        }
        WriteError::Conflict => "control.toml changed on disk during the write; nothing written; \
             try again, or fix control.toml by hand"
            .into(),
        // The rename may have happened before the error (directory fsync), so this does not say
        // "nothing written"; the page shows the file's real values every second.
        WriteError::Write(e) => {
            format!("control write failed: {e:#}; the page shows control.toml's current values")
        }
    }
}

#[derive(Default)]
struct TickStats {
    last_prune_ms: Option<u64>,
    durations_ms: Vec<f64>,
    since: Option<Instant>,
}

struct AppState {
    hosts: [String; 2],
    origins: [String; 2],
    token: String,
    page: String,
    control_path: PathBuf,
    max_streams_cap: usize,
    writer: ControlWriter,
    clock: Arc<dyn Clock>,
    fullnode_url: String,
    tip_every_ms: u64,
    last_tip_ms: Mutex<Option<u64>>,
    sampler: Mutex<Sampler>,
    history: Mutex<History>,
    latest: RwLock<Option<String>>,
    events: broadcast::Sender<String>,
    ticks: Mutex<TickStats>,
}

impl AppState {
    /// Starts a tip request when --tip-every-s has passed (the sampler keeps it single flight with
    /// its own back-off).
    fn maybe_refresh_tip(&self) {
        let now = self.clock.now_ms();
        let mut last = lock(&self.last_tip_ms);
        if last.is_none_or(|l| now < l || now - l >= self.tip_every_ms) {
            *last = Some(now);
            lock(&self.sampler).refresh_tip(&self.fullnode_url);
        }
    }

    /// One sampler step (blocking file I/O).
    fn step(&self) -> anyhow::Result<Sample> {
        let started = Instant::now();
        let mut sample = lock(&self.sampler).sample()?;
        let now = sample.sampled_at_ms;
        {
            let mut ticks = lock(&self.ticks);
            let mut history = lock(&self.history);
            if ticks
                .last_prune_ms
                .is_none_or(|p| now < p || now - p >= PRUNE_EVERY_MS)
            {
                history.prune(now);
                ticks.last_prune_ms = Some(now);
            }
            if let Err(e) = history.append(&sample) {
                warn!("dash history append failed: {e:#}");
            }
            sample.archive.count_429_window = Some(history.count_429(now));
        }
        let text = serde_json::to_string(&sample)?;
        *self.latest.write().unwrap_or_else(|p| p.into_inner()) = Some(text.clone());
        // No subscriber is not an error.
        let _ = self.events.send(text);
        self.record_tick(started.elapsed());
        Ok(sample)
    }

    fn record_tick(&self, took: Duration) {
        let mut t = lock(&self.ticks);
        t.durations_ms.push(took.as_secs_f64() * 1000.0);
        let since = *t.since.get_or_insert_with(Instant::now);
        if since.elapsed() >= TICK_LOG_EVERY {
            let mut d = std::mem::take(&mut t.durations_ms);
            d.sort_by(f64::total_cmp);
            let i = (d.len() * 99).div_ceil(100).saturating_sub(1);
            info!("tick p99 {:.1} ms over {} ticks", d[i], d.len());
            t.since = Some(Instant::now());
        }
    }

    fn post_allowed(&self, headers: &HeaderMap) -> bool {
        let token_ok = headers
            .get(TOKEN_HEADER)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v == self.token);
        let origin_ok = match headers.get(header::ORIGIN) {
            None => true,
            Some(o) => o
                .to_str()
                .is_ok_and(|o| self.origins.iter().any(|a| a == o)),
        };
        let json_ok = headers
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| {
                v.split(';')
                    .next()
                    .is_some_and(|m| m.trim().eq_ignore_ascii_case("application/json"))
            });
        token_ok && origin_ok && json_ok
    }
}

async fn tick(state: &Arc<AppState>) -> anyhow::Result<Sample> {
    state.maybe_refresh_tip();
    let st = state.clone();
    tokio::task::spawn_blocking(move || st.step()).await?
}

/// A running dashboard.
pub struct Dash {
    addr: SocketAddr,
    state: Arc<AppState>,
    server: JoinHandle<std::io::Result<()>>,
    ticker: Option<JoinHandle<()>>,
}

impl Dash {
    /// Refuses a non-loopback listen, opens the history, binds, and starts serving (and the
    /// sampler task when `tick_every` is set).
    pub async fn start(
        cfg: DashConfig,
        clock: Arc<dyn Clock>,
        free: Arc<dyn FreeSpace>,
    ) -> anyhow::Result<Dash> {
        let addr = check_listen(&cfg.listen)?;
        let history = History::open(&cfg.history_dir, clock.now_ms())?;
        let listener = tokio::net::TcpListener::bind(addr)
            .await
            .with_context(|| format!("bind {addr}"))?;
        let addr = listener.local_addr()?;
        let port = addr.port();
        let token = new_token()?;
        let page = INDEX_HTML
            .replace("__SUIX_DASH_TOKEN__", &token)
            .replace("/*__SUIX_DASH_APP_JS__*/", APP_JS);
        let state = Arc::new(AppState {
            hosts: [format!("127.0.0.1:{port}"), format!("localhost:{port}")],
            origins: [
                format!("http://127.0.0.1:{port}"),
                format!("http://localhost:{port}"),
            ],
            token,
            page,
            control_path: cfg.sampler.control_path.clone(),
            max_streams_cap: cfg.max_streams_cap,
            writer: ControlWriter::new(),
            fullnode_url: cfg.fullnode_url.clone(),
            tip_every_ms: u64::try_from(cfg.tip_every.as_millis())
                .unwrap_or(u64::MAX)
                .max(1),
            last_tip_ms: Mutex::new(None),
            sampler: Mutex::new(Sampler::new(cfg.sampler.clone(), clock.clone(), free)),
            clock,
            history: Mutex::new(history),
            latest: RwLock::new(None),
            events: broadcast::channel(16).0,
            ticks: Mutex::new(TickStats::default()),
        });
        let app = router(state.clone());
        let server = tokio::spawn(async move { axum::serve(listener, app).await });
        let ticker = cfg.tick_every.map(|every| {
            let st = state.clone();
            tokio::spawn(async move {
                let mut iv = tokio::time::interval(every);
                iv.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                let mut last_warn: Option<Instant> = None;
                loop {
                    iv.tick().await;
                    if let Err(e) = tick(&st).await
                        && last_warn.is_none_or(|w| w.elapsed() >= WARN_EVERY)
                    {
                        warn!("dash sample failed: {e:#}");
                        last_warn = Some(Instant::now());
                    }
                }
            })
        });
        info!("suix dash listening on http://{addr}/");
        Ok(Dash {
            addr,
            state,
            server,
            ticker,
        })
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// The per-start token the page sends on POST.
    pub fn token(&self) -> &str {
        &self.state.token
    }

    /// One sampler step, as the 1 s sampler task runs it.
    pub async fn tick(&self) -> anyhow::Result<Sample> {
        tick(&self.state).await
    }

    /// Serves until Ctrl-C or until the server stops.
    pub async fn run(mut self) -> anyhow::Result<()> {
        tokio::select! {
            r = &mut self.server => r??,
            r = tokio::signal::ctrl_c() => r?,
        }
        self.shutdown().await;
        Ok(())
    }

    /// Stops the sampler and the server (open SSE streams are dropped).
    pub async fn shutdown(self) {
        if let Some(t) = self.ticker {
            t.abort();
            let _ = t.await;
        }
        self.server.abort();
        let _ = self.server.await;
    }
}

fn router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/", get(page))
        .route("/api/status", get(status))
        .route("/api/events", get(events))
        .route("/api/history", get(history))
        .route("/api/control", post(control))
        .layer(middleware::from_fn_with_state(state.clone(), host_guard))
        .with_state(state)
}

/// 421 unless Host is 127.0.0.1:<port> or localhost:<port> (DNS rebinding, spec D7).
async fn host_guard(State(st): State<Arc<AppState>>, req: Request, next: Next) -> Response {
    let ok = req
        .headers()
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .is_some_and(|h| st.hosts.iter().any(|a| a.eq_ignore_ascii_case(h)));
    if !ok {
        return (StatusCode::MISDIRECTED_REQUEST, "unknown Host\n").into_response();
    }
    next.run(req).await
}

async fn page(State(st): State<Arc<AppState>>) -> Response {
    ([(header::CACHE_CONTROL, "no-store")], Html(st.page.clone())).into_response()
}

async fn status(State(st): State<Arc<AppState>>) -> Response {
    let latest = st.latest.read().unwrap_or_else(|p| p.into_inner()).clone();
    match latest {
        Some(text) => (
            [
                (header::CONTENT_TYPE, "application/json"),
                (header::CACHE_CONTROL, "no-store"),
            ],
            text,
        )
            .into_response(),
        None => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"error": "no sample yet"})),
        )
            .into_response(),
    }
}

async fn events(State(st): State<Arc<AppState>>) -> Response {
    // Subscribe first so no sample falls between the latest and the stream.
    let rx = st.events.subscribe();
    let first = st.latest.read().unwrap_or_else(|p| p.into_inner()).clone();
    let stream = tokio_stream::iter(first)
        .chain(BroadcastStream::new(rx).filter_map(Result::ok))
        .map(|text| Ok::<_, Infallible>(Event::default().event("sample").data(text)));
    Sse::new(stream)
        .keep_alive(KeepAlive::default())
        .into_response()
}

async fn history(State(st): State<Arc<AppState>>) -> Response {
    let now = st.clock.now_ms();
    let cutoff = now.saturating_sub(WINDOW_MS);
    // A bucket that starts before now - 24 h is dropped, so at most 1,440 remain.
    let buckets: Vec<_> = lock(&st.history)
        .buckets(now)
        .into_iter()
        .filter(|b| b.start_ms > cutoff)
        .collect();
    Json(json!({
        "now_ms": now,
        "bucket_ms": crate::dash::history::BUCKET_MS,
        "buckets": buckets,
    }))
    .into_response()
}

/// The body: exactly one of {"paused": bool} or {"max_streams": integer}.
fn parse_change(body: &[u8]) -> Result<Change, String> {
    let v: serde_json::Value =
        serde_json::from_slice(body).map_err(|e| format!("body is not JSON: {e}"))?;
    let obj = v.as_object().ok_or("body must be a JSON object")?;
    if obj.len() != 1 {
        return Err("body must have exactly one of paused or max_streams".into());
    }
    if let Some(p) = obj.get("paused") {
        return p
            .as_bool()
            .map(Change::Paused)
            .ok_or_else(|| "paused must be true or false".into());
    }
    if let Some(n) = obj.get("max_streams") {
        return n
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .map(Change::MaxStreams)
            .ok_or_else(|| "max_streams must be a positive integer".into());
    }
    Err("body must have exactly one of paused or max_streams".into())
}

fn error(code: StatusCode, message: String) -> Response {
    (code, Json(json!({"error": message}))).into_response()
}

async fn control(State(st): State<Arc<AppState>>, headers: HeaderMap, body: Bytes) -> Response {
    if !st.post_allowed(&headers) {
        return error(
            StatusCode::FORBIDDEN,
            "control requests must come from the dashboard page (token, Origin, JSON)".into(),
        );
    }
    let change = match parse_change(&body) {
        Ok(c) => c,
        Err(m) => return error(StatusCode::BAD_REQUEST, m),
    };
    let st2 = st.clone();
    let result = tokio::task::spawn_blocking(move || {
        st2.writer
            .write(&st2.control_path, st2.max_streams_cap, change)
    })
    .await;
    match result {
        Ok(Ok(c)) => {
            Json(json!({"paused": c.paused, "max_streams": c.max_streams})).into_response()
        }
        Ok(Err(e)) => error(status_for(&e), write_error_message(&e, st.max_streams_cap)),
        Err(e) => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("control write task failed: {e}"),
        ),
    }
}

/// 128 random bits from /dev/urandom, hex.
fn new_token() -> anyhow::Result<String> {
    let mut b = [0u8; 16];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut b))
        .context("read /dev/urandom for the page token")?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}
