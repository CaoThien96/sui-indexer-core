//! Dashboard data model: the 1 s sample (monitoring-dashboard plan unit snapshot). One [`Sample`]
//! per second, built from the store's files with suix's own code (the functions `suix coverage`
//! and the disk cap use), the per-process status files, statvfs and the last full node tip.
//! No HTTP here. chunks.tsv and the chunk watermarks are cached by mtime and size; store_bytes is
//! cap::tracked while the live status is fresh, else cap::recount at most once per 60 s.

use std::collections::BTreeMap;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;
use std::time::SystemTime;
use std::time::UNIX_EPOCH;

use serde::Serialize;

use crate::cap;
use crate::cap::FreeSpace;
use crate::chunks;
use crate::chunks::CHUNK_SIZE;
use crate::control;
use crate::coverage;
use crate::coverage::CHUNK_PREFIX;
use crate::coverage::LIVE_PIPELINE;
use crate::dash::alerts;
use crate::dash::alerts::Alert;
use crate::dash::alerts::AlertThresholds;
use crate::dash::history::Instance;
use crate::status;
use crate::status::ArchiveStatus;
use crate::status::ControlApplied;
use crate::status::Exit;
use crate::status::LastError;
use crate::status::ProcState;
use crate::status::Role;
use crate::status::StatusV1;
use crate::store::FsStore;

/// A status file updated within this long is fresh.
pub const FRESH_MS: u64 = 3_000;
/// cap::recount runs at most once per this long.
pub const RECOUNT_EVERY_MS: u64 = 60_000;
/// Tip request timeout.
pub const TIP_TIMEOUT: Duration = Duration::from_secs(2);
/// After a failed tip request, wait this long before the next one.
pub const TIP_BACKOFF_MS: u64 = 5_000;

/// Time source of the sampler (tests inject one).
pub trait Clock: Send + Sync {
    fn now_ms(&self) -> u64;
}

/// The wall clock.
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
    }
}

/// What the sampler needs from suix.toml and the alert flags.
#[derive(Debug, Clone)]
pub struct SamplerConfig {
    pub store_dir: PathBuf,
    pub control_path: PathBuf,
    pub store_max_bytes: u64,
    pub backfill_max_bytes: u64,
    pub alerts: AlertThresholds,
}

/// One sample per second (spec "Sample").
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Sample {
    pub sampled_at_ms: u64,
    pub live: LivePanel,
    pub coverage: CoveragePanel,
    pub backfill: BackfillPanel,
    pub storage: StoragePanel,
    pub processes: ProcessesPanel,
    pub archive: ArchivePanels,
    pub control: ControlPanel,
    pub alerts: Vec<Alert>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LivePanel {
    pub tip: Option<u64>,
    pub tip_at_ms: Option<u64>,
    pub fullnode_error: Option<String>,
    pub live_hi: Option<u64>,
    pub live_hi_timestamp_ms: Option<u64>,
    pub lag_s: Option<f64>,
    pub lag_cp: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CoveragePanel {
    pub l0: Option<u64>,
    pub floor: Option<u64>,
    pub ranges: Vec<[u64; 2]>,
    pub missing: Vec<[u64; 2]>,
    pub stored_checkpoints: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BackfillPanel {
    pub progress: BackfillProgress,
    pub finished_chunks: usize,
    pub plan_chunks: Option<usize>,
    pub current_chunk: Option<CurrentChunk>,
}

/// Backfill progress (spec "Backfill progress").
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BackfillProgress {
    /// floor unknown or no state.json.
    NotStarted,
    Counted {
        n: u64,
        d: u64,
        ratio: f64,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct CurrentChunk {
    pub lo: u64,
    pub hi: u64,
    pub committed_wm: Option<u64>,
    pub chunk_pct: f64,
}

/// (wm - lo + 1) / (hi - lo + 1), 0 when no watermark.
pub fn chunk_pct(lo: u64, hi: u64, wm: Option<u64>) -> f64 {
    let Some(wm) = wm else {
        return 0.0;
    };
    if wm < lo || hi < lo {
        return 0.0;
    }
    let done = wm.min(hi) - lo + 1;
    done as f64 / (hi - lo + 1) as f64
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum StoreBytesSource {
    Tracked,
    Recount,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StoragePanel {
    pub store_bytes: u64,
    pub store_bytes_source: StoreBytesSource,
    pub store_max_bytes: u64,
    pub backfill_max_bytes: u64,
    pub free_bytes: u64,
}

/// Process state per role (spec "Process state").
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case", tag = "state", content = "reason")]
pub enum ProcessState {
    NeverStarted,
    Stopped { reason: String },
    Running,
    NotResponding,
    Killed,
}

impl ProcessState {
    /// The text the page shows.
    pub fn label(&self) -> String {
        match self {
            ProcessState::NeverStarted => "never started".into(),
            ProcessState::Stopped { reason } => format!("stopped: {reason}"),
            ProcessState::Running => "running".into(),
            ProcessState::NotResponding => "not responding".into(),
            ProcessState::Killed => "stopped (no exit record: killed or crashed)".into(),
        }
    }
}

/// Whether a process with `pid` exists (kill(pid, 0); unknown answers count as alive).
fn pid_alive(pid: u32) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return true;
    };
    // SAFETY: kill with signal 0 sends no signal; it only checks that the process exists.
    if unsafe { libc::kill(pid, 0) } == 0 {
        return true;
    }
    std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
}

/// The state of one role from its status file (None = missing or unparsable).
pub fn process_state(status: Option<&StatusV1>, now_ms: u64) -> ProcessState {
    let Some(s) = status else {
        return ProcessState::NeverStarted;
    };
    if s.state == ProcState::Exited {
        let reason = s.exit.as_ref().map_or("unknown", |e| e.reason.as_str());
        return ProcessState::Stopped {
            reason: reason.to_string(),
        };
    }
    if !pid_alive(s.pid) {
        return ProcessState::Killed;
    }
    if now_ms.saturating_sub(s.updated_at_ms) <= FRESH_MS {
        ProcessState::Running
    } else {
        ProcessState::NotResponding
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ProcessPanel {
    pub state: ProcessState,
    pub label: String,
    pub instance: Option<Instance>,
    pub last_error: Option<LastError>,
    pub exit: Option<Exit>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ProcessesPanel {
    pub live: ProcessPanel,
    pub backfill: ProcessPanel,
}

impl ProcessesPanel {
    pub fn get(&self, role: Role) -> &ProcessPanel {
        match role {
            Role::Live => &self.live,
            Role::Backfill => &self.backfill,
        }
    }
}

fn process_panel(status: Option<&StatusV1>, now_ms: u64) -> ProcessPanel {
    let state = process_state(status, now_ms);
    ProcessPanel {
        label: state.label(),
        state,
        instance: status.map(|s| Instance {
            pid: s.pid,
            started_at_ms: s.started_at_ms,
        }),
        last_error: status.and_then(|s| s.last_error.clone()),
        exit: status.and_then(|s| s.exit.clone()),
    }
}

/// Archive values of one process, or "no archive data yet" when its status has `archive: null`
/// or there is no status (simplify-status.md item D).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ArchivePanel {
    NoArchiveDataYet,
    Data(ArchiveStatus),
}

impl ArchivePanel {
    pub fn label(&self) -> Option<&'static str> {
        match self {
            ArchivePanel::NoArchiveDataYet => Some("no archive data yet"),
            ArchivePanel::Data(_) => None,
        }
    }

    fn of(status: Option<&StatusV1>) -> Self {
        match status.and_then(|s| s.archive.clone()) {
            Some(a) => ArchivePanel::Data(a),
            None => ArchivePanel::NoArchiveDataYet,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ArchivePanels {
    pub live: ArchivePanel,
    pub backfill: ArchivePanel,
    /// 429 count in the trailing 24 h, set by the history (None until then).
    pub count_429_window: Option<u64>,
    pub download_bps: Option<f64>,
    pub fetch_cps: Option<f64>,
    /// Streams of both processes, for the history.
    pub streams_total: Option<f64>,
}

/// control_applied of one process, or the null state the spec allows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlAppliedView {
    NoControlAppliedYet,
    Applied(ControlApplied),
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ControlFile {
    pub paused: bool,
    pub max_streams: Option<usize>,
    pub parse_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ControlPanel {
    pub file: ControlFile,
    pub applied_by_live: ControlAppliedView,
    pub applied_by_backfill: ControlAppliedView,
}

fn applied_view(status: Option<&StatusV1>) -> ControlAppliedView {
    match status.and_then(|s| s.control_applied.clone()) {
        Some(c) => ControlAppliedView::Applied(c),
        None => ControlAppliedView::NoControlAppliedYet,
    }
}

/// mtime and size of a file, or None when missing.
fn stamp(path: &Path) -> Option<(SystemTime, u64)> {
    let m = std::fs::metadata(path).ok()?;
    Some((m.modified().ok()?, m.len()))
}

#[derive(Debug, Default)]
struct ChunkCache {
    tsv_stamp: Option<Option<(SystemTime, u64)>>,
    finished: Vec<chunks::Finished>,
    wm_stamp: Option<Vec<(String, Vec<u8>)>>,
    watermarks: BTreeMap<u64, Option<u64>>,
}

/// Last tip from the full node.
#[derive(Debug, Default, Clone)]
pub struct Tip {
    pub height: Option<u64>,
    pub at_ms: Option<u64>,
    pub error: Option<String>,
    in_flight: bool,
    retry_after_ms: u64,
}

/// Download rate window (spec "429 window"): deltas averaged over the last 10 s.
pub const RATE_WINDOW_MS: u64 = 10_000;

/// Per-role counter positions and the deltas of the last [`RATE_WINDOW_MS`].
#[derive(Debug, Default)]
struct Rates {
    last: [Option<(Instance, u64, u64)>; 2],
    /// (at_ms, bytes delta, fetch_ok delta), both roles summed.
    deltas: Vec<(u64, u64, u64)>,
}

impl Rates {
    fn observe(&mut self, at_ms: u64, role: Role, status: Option<&StatusV1>) {
        let Some(s) = status else {
            return;
        };
        let Some(a) = &s.archive else {
            return;
        };
        let instance = Instance {
            pid: s.pid,
            started_at_ms: s.started_at_ms,
        };
        let slot = &mut self.last[usize::from(role == Role::Backfill)];
        let delta = |prev: u64, cur: u64| if cur >= prev { cur - prev } else { cur };
        if let Some((prev, bytes, ok)) = *slot
            && prev == instance
        {
            self.deltas.push((
                at_ms,
                delta(bytes, a.bytes_total),
                delta(ok, a.fetch_ok_total),
            ));
        }
        *slot = Some((instance, a.bytes_total, a.fetch_ok_total));
    }

    /// (download_bps, fetch_cps) over the deltas in (now - 10 s, now].
    fn rates(&mut self, now_ms: u64) -> (Option<f64>, Option<f64>) {
        self.deltas
            .retain(|&(at, _, _)| at > now_ms || now_ms - at <= RATE_WINDOW_MS);
        if self.deltas.is_empty() {
            return (None, None);
        }
        let secs = RATE_WINDOW_MS as f64 / 1000.0;
        let bytes: u64 = self.deltas.iter().map(|d| d.1).sum();
        let ok: u64 = self.deltas.iter().map(|d| d.2).sum();
        (Some(bytes as f64 / secs), Some(ok as f64 / secs))
    }
}

/// Builds one [`Sample`] per call, keeping caches between calls.
pub struct Sampler {
    cfg: SamplerConfig,
    clock: Arc<dyn Clock>,
    free: Arc<dyn FreeSpace>,
    chunks: ChunkCache,
    recount: Option<(u64, u64)>,
    tip: Arc<Mutex<Tip>>,
    rates: Rates,
}

impl Sampler {
    pub fn new(cfg: SamplerConfig, clock: Arc<dyn Clock>, free: Arc<dyn FreeSpace>) -> Self {
        Self {
            cfg,
            clock,
            free,
            chunks: ChunkCache::default(),
            recount: None,
            tip: Arc::new(Mutex::new(Tip::default())),
            rates: Rates::default(),
        }
    }

    fn refresh_chunks(&mut self, store: &FsStore) -> anyhow::Result<()> {
        let root = store.root();
        let tsv = stamp(&root.join("_suix").join("chunks.tsv"));
        if self.chunks.tsv_stamp != Some(tsv) {
            self.chunks.finished = chunks::read_finished(root)?;
            self.chunks.tsv_stamp = Some(tsv);
        }
        let dir = root.join("_metadata").join("watermarks");
        let entries = match std::fs::read_dir(&dir) {
            Ok(e) => e.collect::<Result<Vec<_>, _>>()?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => vec![],
            Err(e) => return Err(e.into()),
        };
        // Cache key: every watermark file's name, mtime and size (a commit rewrites one file in
        // place or by rename; either way that file's stamp changes).
        // Cache key: every watermark file's name and bytes. mtime and size are not enough: on
        // this box's ext4 a rewrite within the timestamp granularity kept both the mtime and the
        // size (and inodes are reused after a rename). Watermark files are ~160 bytes each.
        let mut wm: Vec<(String, Vec<u8>)> = entries
            .iter()
            .map(|e| {
                (
                    e.file_name().to_string_lossy().into_owned(),
                    std::fs::read(e.path()).unwrap_or_default(),
                )
            })
            .collect();
        wm.sort();
        if self.chunks.wm_stamp.as_ref() != Some(&wm) {
            let mut map = BTreeMap::new();
            for (name, bytes) in &wm {
                let Some(key) = name.strip_suffix(".json") else {
                    continue;
                };
                let Some(lo) = key
                    .strip_prefix(CHUNK_PREFIX)
                    .and_then(|s| s.parse::<u64>().ok())
                else {
                    continue;
                };
                map.insert(
                    lo,
                    serde_json::from_slice::<crate::store::WatermarkFile>(bytes)
                        .ok()
                        .and_then(|w| w.checkpoint_hi_inclusive),
                );
            }
            self.chunks.watermarks = map;
            self.chunks.wm_stamp = Some(wm);
        }
        Ok(())
    }

    /// Starts one tip request unless one is in flight or the back-off after an error is running
    /// (single flight, 2 s timeout, 5 s back-off).
    pub fn refresh_tip(&self, fullnode_url: &str) {
        let now = self.clock.now_ms();
        {
            let mut tip = lock(&self.tip);
            if tip.in_flight || now < tip.retry_after_ms {
                return;
            }
            tip.in_flight = true;
        }
        let slot = self.tip.clone();
        let url = fullnode_url.to_string();
        tokio::spawn(async move {
            let result = tokio::time::timeout(TIP_TIMEOUT, coverage::fullnode_height(&url)).await;
            let mut tip = lock(&slot);
            tip.in_flight = false;
            match result {
                Ok(Ok(h)) => {
                    tip.height = Some(h);
                    tip.at_ms = Some(now);
                    tip.error = None;
                }
                Ok(Err(e)) => {
                    tip.error = Some(format!("{e:#}"));
                    tip.retry_after_ms = now + TIP_BACKOFF_MS;
                }
                Err(_) => {
                    tip.error = Some("full node GetServiceInfo: timeout after 2 s".into());
                    tip.retry_after_ms = now + TIP_BACKOFF_MS;
                }
            }
        });
    }

    /// One sampler step.
    pub fn sample(&mut self) -> anyhow::Result<Sample> {
        let now = self.clock.now_ms();
        let root = self.cfg.store_dir.clone();
        let store = FsStore::open_read_only(&root)?;
        let state = store.read_state()?;
        self.refresh_chunks(&store)?;

        // Coverage, as coverage::fast_report computes it.
        let live_wm = store.read_watermark(LIVE_PIPELINE)?;
        let live_hi = live_wm.as_ref().and_then(|w| w.checkpoint_hi_inclusive);
        let mut raw = vec![];
        if let (Some(state), Some(hi)) = (&state, live_hi)
            && hi >= state.l0
        {
            raw.push((state.l0, hi));
        }
        for (&lo, &hi) in &self.chunks.watermarks {
            if let Some(hi) = hi
                && hi >= lo
            {
                raw.push((lo, hi));
            }
        }
        let stored = coverage::merge_ranges(&raw);
        let floor = state.as_ref().and_then(|s| s.floor);
        let missing = match (stored.first(), stored.last()) {
            (Some(first), Some(last)) => {
                coverage::missing_ranges(&stored, floor.unwrap_or(first.0), last.1)
            }
            _ => vec![],
        };
        let live_ts = live_wm
            .as_ref()
            .map(|w| w.timestamp_ms_hi_inclusive)
            .filter(|&t| t > 0);
        let lag_s = live_ts.map(|t| ((now as f64 - t as f64) / 1000.0).max(0.0));
        let l0 = state.as_ref().map(|s| s.l0);

        // Status files.
        let live_status = status::read(&root, Role::Live);
        let backfill_status = status::read(&root, Role::Backfill);
        let processes = ProcessesPanel {
            live: process_panel(live_status.as_ref(), now),
            backfill: process_panel(backfill_status.as_ref(), now),
        };

        // store_bytes.
        let l0_or_0 = l0.unwrap_or(0);
        let fresh_live_bytes = match (&processes.live.state, &live_status) {
            (ProcessState::Running, Some(s)) => s.live.as_ref().map(|l| l.live_bytes),
            _ => None,
        };
        let (store_bytes, store_bytes_source) = match fresh_live_bytes {
            Some(live_bytes) => (
                cap::tracked(&store, l0_or_0, live_bytes)?.total(),
                StoreBytesSource::Tracked,
            ),
            None => {
                let cached = self
                    .recount
                    .filter(|(at, _)| now.saturating_sub(*at) < RECOUNT_EVERY_MS);
                let bytes = match cached {
                    Some((_, b)) => b,
                    None => {
                        let b = cap::recount(&store, l0_or_0)?.total();
                        self.recount = Some((now, b));
                        b
                    }
                };
                (bytes, StoreBytesSource::Recount)
            }
        };
        let free_bytes = self.free.free_bytes(&root)?;

        // Backfill progress.
        let finished: BTreeMap<u64, (u64, u64)> = self
            .chunks
            .finished
            .iter()
            .map(|r| (r.lo, (r.hi, r.bytes)))
            .collect();
        let (progress, plan_chunks) = match (l0, floor) {
            (Some(l0), Some(floor)) if l0 > floor => {
                let t_hi = l0 - 1;
                let plan = chunks::plan(l0, floor);
                let mut covered = vec![];
                for (&lo, &wm) in &self.chunks.watermarks {
                    let Some(wm) = wm else {
                        continue;
                    };
                    // The chunk ends where the plan ends it.
                    let chunk_hi = plan.iter().find(|c| c.lo == lo).map_or_else(
                        || (lo + (t_hi - lo.min(t_hi)) % CHUNK_SIZE).min(t_hi),
                        |c| c.hi,
                    );
                    let hi = wm.min(chunk_hi).min(t_hi);
                    let lo_c = lo.max(floor);
                    if hi >= lo_c && lo <= t_hi {
                        covered.push((lo_c, hi));
                    }
                }
                let n = coverage::merge_ranges(&covered)
                    .iter()
                    .map(|(a, b)| b - a + 1)
                    .sum();
                let d = l0 - floor;
                (
                    BackfillProgress::Counted {
                        n,
                        d,
                        ratio: n as f64 / d as f64,
                    },
                    Some(plan.len()),
                )
            }
            _ => (BackfillProgress::NotStarted, None),
        };
        let current_chunk = current_chunk(
            backfill_status.as_ref(),
            &self.chunks.watermarks,
            &finished,
            l0,
            floor,
        );

        // Archive.
        let archive_live = ArchivePanel::of(live_status.as_ref());
        let archive_backfill = ArchivePanel::of(backfill_status.as_ref());
        let streams: Vec<f64> = [&archive_live, &archive_backfill]
            .iter()
            .filter_map(|p| match p {
                ArchivePanel::Data(a) => Some(a.streams as f64),
                ArchivePanel::NoArchiveDataYet => None,
            })
            .collect();
        let streams_total = (!streams.is_empty()).then(|| streams.iter().sum());
        self.rates.observe(now, Role::Live, live_status.as_ref());
        self.rates
            .observe(now, Role::Backfill, backfill_status.as_ref());
        let (download_bps, fetch_cps) = self.rates.rates(now);

        // Control.
        let file = match std::fs::read_to_string(&self.cfg.control_path) {
            Ok(text) => match toml::from_str::<control::Control>(&text) {
                Ok(c) => ControlFile {
                    paused: c.paused,
                    max_streams: c.max_streams,
                    parse_error: None,
                },
                Err(e) => ControlFile {
                    paused: false,
                    max_streams: None,
                    parse_error: Some(e.to_string()),
                },
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let c = control::Control::default();
                ControlFile {
                    paused: c.paused,
                    max_streams: c.max_streams,
                    parse_error: None,
                }
            }
            Err(e) => ControlFile {
                paused: false,
                max_streams: None,
                parse_error: Some(e.to_string()),
            },
        };
        let control = ControlPanel {
            file,
            applied_by_live: applied_view(live_status.as_ref()),
            applied_by_backfill: applied_view(backfill_status.as_ref()),
        };

        let tip = lock(&self.tip).clone();
        let lag_cp = match (tip.height, live_hi) {
            (Some(t), Some(hi)) => Some(t as i64 - hi as i64),
            _ => None,
        };
        let alerts = alerts::evaluate(
            &self.cfg.alerts,
            lag_s,
            store_bytes,
            self.cfg.store_max_bytes,
            free_bytes,
        )
        .into_vec();

        Ok(Sample {
            sampled_at_ms: now,
            live: LivePanel {
                tip: tip.height,
                tip_at_ms: tip.at_ms,
                fullnode_error: tip.error,
                live_hi,
                live_hi_timestamp_ms: live_ts,
                lag_s,
                lag_cp,
            },
            coverage: CoveragePanel {
                l0,
                floor,
                ranges: stored.iter().map(|&(a, b)| [a, b]).collect(),
                missing: missing.iter().map(|&(a, b)| [a, b]).collect(),
                stored_checkpoints: stored.iter().map(|(a, b)| b - a + 1).sum(),
            },
            backfill: BackfillPanel {
                progress,
                finished_chunks: finished.len(),
                plan_chunks,
                current_chunk,
            },
            storage: StoragePanel {
                store_bytes,
                store_bytes_source,
                store_max_bytes: self.cfg.store_max_bytes,
                backfill_max_bytes: self.cfg.backfill_max_bytes,
                free_bytes,
            },
            processes,
            archive: ArchivePanels {
                live: archive_live,
                backfill: archive_backfill,
                count_429_window: None,
                download_bps,
                fetch_cps,
                streams_total,
            },
            control,
            alerts,
        })
    }
}

/// Current chunk: from the backfill status, else the highest-lo chunk with a watermark and no
/// chunks.tsv row.
fn current_chunk(
    backfill: Option<&StatusV1>,
    watermarks: &BTreeMap<u64, Option<u64>>,
    finished: &BTreeMap<u64, (u64, u64)>,
    l0: Option<u64>,
    floor: Option<u64>,
) -> Option<CurrentChunk> {
    let l0 = l0?;
    let plan = floor.map(|f| chunks::plan(l0, f)).unwrap_or_default();
    let bounds = |lo: u64| {
        plan.iter().find(|c| c.lo == lo).map_or_else(
            || {
                let t_hi = l0.saturating_sub(1);
                (lo + (t_hi - lo.min(t_hi)) % CHUNK_SIZE).min(t_hi)
            },
            |c| c.hi,
        )
    };
    if let Some(chunk) = backfill
        .and_then(|s| s.backfill.as_ref())
        .and_then(|b| b.chunk)
    {
        let wm = watermarks.get(&chunk.lo).copied().flatten();
        return Some(CurrentChunk {
            lo: chunk.lo,
            hi: chunk.hi,
            committed_wm: wm,
            chunk_pct: chunk_pct(chunk.lo, chunk.hi, wm),
        });
    }
    let lo = watermarks
        .keys()
        .copied()
        .filter(|lo| !finished.contains_key(lo))
        .max()?;
    let hi = bounds(lo);
    let wm = watermarks.get(&lo).copied().flatten();
    Some(CurrentChunk {
        lo,
        hi,
        committed_wm: wm,
        chunk_pct: chunk_pct(lo, hi, wm),
    })
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}
