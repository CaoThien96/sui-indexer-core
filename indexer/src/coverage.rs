//! `suix coverage` fast mode (spec Flow 4): stored and missing ranges from committed watermarks
//! (live [L0, wm] and backfill chunks [lo, wm]) plus chunks.tsv bytes, and live lag.

use std::path::Path;
use std::time::SystemTime;
use std::time::UNIX_EPOCH;

use serde::Serialize;
use sui_rpc::proto::sui::rpc::v2::GetServiceInfoRequest;

use crate::store::FsStore;

/// Live pipeline watermark key (Mysten's blob pipeline name).
pub const LIVE_PIPELINE: &str = "checkpoint_blob";
/// Prefix of backfill chunk watermark keys: `checkpoint_blob@bf-<lo>`.
pub const CHUNK_PREFIX: &str = "checkpoint_blob@bf-";

#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct Coverage {
    pub store_dir: String,
    pub l0: Option<u64>,
    pub floor: Option<u64>,
    /// Stored ranges, inclusive, merged and sorted.
    pub ranges: Vec<[u64; 2]>,
    /// Missing ranges inside [floor (or lowest stored), live hi], inclusive.
    pub missing: Vec<[u64; 2]>,
    pub stored_checkpoints: u64,
    /// live_bytes + finished chunk bytes (chunks.tsv).
    pub store_bytes: u64,
    pub live_hi: Option<u64>,
    pub live_hi_timestamp_ms: Option<u64>,
    /// now - timestamp of the live high checkpoint, seconds.
    pub lag_s: Option<f64>,
    pub fullnode_height: Option<u64>,
    /// fullnode checkpoint height - live hi.
    pub lag_cp_fullnode: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fullnode_error: Option<String>,
}

/// Sorts and merges overlapping or adjacent inclusive ranges.
pub fn merge_ranges(ranges: &[(u64, u64)]) -> Vec<(u64, u64)> {
    let mut v: Vec<(u64, u64)> = ranges.iter().copied().filter(|(lo, hi)| lo <= hi).collect();
    v.sort_unstable();
    let mut out: Vec<(u64, u64)> = Vec::with_capacity(v.len());
    for (lo, hi) in v {
        match out.last_mut() {
            Some(last) if lo <= last.1.saturating_add(1) => last.1 = last.1.max(hi),
            _ => out.push((lo, hi)),
        }
    }
    out
}

/// Gaps of `stored` (merged, sorted) inside the inclusive window [lo, hi].
pub fn missing_ranges(stored: &[(u64, u64)], lo: u64, hi: u64) -> Vec<(u64, u64)> {
    let mut out = vec![];
    let mut next = lo;
    for &(a, b) in stored {
        if b < next {
            continue;
        }
        if a > hi {
            break;
        }
        if a > next {
            out.push((next, a - 1));
        }
        next = b.saturating_add(1);
        if next > hi {
            return out;
        }
    }
    if next <= hi {
        out.push((next, hi));
    }
    out
}

/// Offline report from the store directory only.
pub fn fast_report(root: &Path) -> anyhow::Result<Coverage> {
    let store = FsStore::open_read_only(root)?;
    let state = store.read_state()?;
    let mut raw = vec![];

    let live = store.read_watermark(LIVE_PIPELINE)?;
    let live_hi = live.as_ref().and_then(|w| w.checkpoint_hi_inclusive);
    if let (Some(state), Some(hi)) = (&state, live_hi)
        && hi >= state.l0
    {
        raw.push((state.l0, hi));
    }

    let wm_dir = root.join("_metadata").join("watermarks");
    let entries = match std::fs::read_dir(&wm_dir) {
        Ok(e) => e.collect::<Result<Vec<_>, _>>()?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => vec![],
        Err(e) => return Err(e.into()),
    };
    for entry in entries {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(key) = name.strip_suffix(".json") else {
            continue;
        };
        let Some(lo) = key
            .strip_prefix(CHUNK_PREFIX)
            .and_then(|s| s.parse::<u64>().ok())
        else {
            continue;
        };
        if let Some(hi) = store
            .read_watermark(key)?
            .and_then(|w| w.checkpoint_hi_inclusive)
            && hi >= lo
        {
            raw.push((lo, hi));
        }
    }

    let stored = merge_ranges(&raw);
    let floor = state.as_ref().and_then(|s| s.floor);
    let missing = match (stored.first(), stored.last()) {
        (Some(first), Some(last)) => missing_ranges(&stored, floor.unwrap_or(first.0), last.1),
        _ => vec![],
    };
    let live_ts = live
        .as_ref()
        .map(|w| w.timestamp_ms_hi_inclusive)
        .filter(|&t| t > 0);
    let now_ms = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as f64;

    Ok(Coverage {
        store_dir: root.display().to_string(),
        l0: state.as_ref().map(|s| s.l0),
        floor,
        ranges: stored.iter().map(|&(a, b)| [a, b]).collect(),
        missing: missing.iter().map(|&(a, b)| [a, b]).collect(),
        stored_checkpoints: stored.iter().map(|(a, b)| b - a + 1).sum(),
        store_bytes: store.read_counter("live_bytes")? + chunk_bytes(root)?,
        live_hi,
        live_hi_timestamp_ms: live_ts,
        lag_s: live_ts.map(|t| ((now_ms - t as f64) / 1000.0).max(0.0)),
        fullnode_height: None,
        lag_cp_fullnode: None,
        fullnode_error: None,
    })
}

/// Sum of the bytes column of `_suix/chunks.tsv` (lo, hi, bytes, finished_at); 0 when absent.
fn chunk_bytes(root: &Path) -> anyhow::Result<u64> {
    let path = root.join("_suix").join("chunks.tsv");
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(e.into()),
    };
    Ok(text
        .lines()
        .filter_map(|l| l.split('\t').nth(2)?.parse::<u64>().ok())
        .sum())
}

/// Adds the full node's checkpoint height and the live lag in checkpoints.
pub async fn add_fullnode_lag(report: &mut Coverage, fullnode_url: &str) {
    match fullnode_height(fullnode_url).await {
        Ok(h) => {
            report.fullnode_height = Some(h);
            report.lag_cp_fullnode = report.live_hi.map(|hi| h as i64 - hi as i64);
        }
        Err(e) => report.fullnode_error = Some(format!("{e:#}")),
    }
}

pub async fn fullnode_height(url: &str) -> anyhow::Result<u64> {
    let mut client = sui_rpc::Client::new(url)?;
    let info = client
        .ledger_client()
        .get_service_info(GetServiceInfoRequest::default())
        .await?
        .into_inner();
    info.checkpoint_height
        .ok_or_else(|| anyhow::anyhow!("service info has no checkpoint_height"))
}

pub fn print_text(r: &Coverage) {
    println!("store_dir           {}", r.store_dir);
    println!("l0                  {}", fmt_opt(r.l0));
    println!("floor               {}", fmt_opt(r.floor));
    println!("stored ranges       {}", fmt_ranges(&r.ranges));
    println!("missing ranges      {}", fmt_ranges(&r.missing));
    println!("stored checkpoints  {}", r.stored_checkpoints);
    println!("store bytes         {}", r.store_bytes);
    println!("live hi             {}", fmt_opt(r.live_hi));
    match r.lag_s {
        Some(s) => println!("lag vs now          {s:.1} s"),
        None => println!("lag vs now          -"),
    }
    match (r.fullnode_height, r.lag_cp_fullnode, &r.fullnode_error) {
        (Some(h), Some(l), _) => println!("lag vs fullnode     {l} cp (height {h})"),
        (_, _, Some(e)) => println!("lag vs fullnode     unavailable: {e}"),
        _ => println!("lag vs fullnode     -"),
    }
}

fn fmt_opt(v: Option<u64>) -> String {
    v.map_or("-".into(), |v| v.to_string())
}

fn fmt_ranges(r: &[[u64; 2]]) -> String {
    if r.is_empty() {
        return "none".into();
    }
    r.iter()
        .map(|[a, b]| format!("[{a}, {b}]"))
        .collect::<Vec<_>>()
        .join(" ")
}
