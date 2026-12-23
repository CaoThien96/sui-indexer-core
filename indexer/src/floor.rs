//! First checkpoint at or after floor_time behind `suix floor` (plan.md Unit 3a, spec F3): binary
//! search over archive GetCheckpoint (mask `summary.timestamp`), cached in `_suix/state.json`.

use std::future::Future;
use std::path::Path;
use std::process::ExitCode;

use anyhow::Context as _;
use anyhow::bail;
use sui_rpc::field::FieldMask;
use sui_rpc::field::FieldMaskUtil;
use sui_rpc::proto::sui::rpc::v2::GetCheckpointRequest;
use tracing::info;

use crate::config::Config;
use crate::store::FsStore;

/// Milliseconds since the Unix epoch for `YYYY-MM-DDTHH:MM:SS[.fff](Z|+HH:MM|-HH:MM)`.
pub fn parse_time_ms(s: &str) -> anyhow::Result<u64> {
    let bad = || anyhow::anyhow!("floor_time {s:?}: expected YYYY-MM-DDTHH:MM:SS with Z or +HH:MM");
    let b = s.as_bytes();
    if b.len() < 20
        || b[4] != b'-'
        || b[7] != b'-'
        || b[10] != b'T'
        || b[13] != b':'
        || b[16] != b':'
    {
        return Err(bad());
    }
    let num = |r: std::ops::Range<usize>| -> anyhow::Result<i64> {
        s.get(r)
            .filter(|t| t.bytes().all(|c| c.is_ascii_digit()))
            .and_then(|t| t.parse().ok())
            .ok_or_else(bad)
    };
    let (y, mo, d) = (num(0..4)?, num(5..7)?, num(8..10)?);
    let (h, mi, sec) = (num(11..13)?, num(14..16)?, num(17..19)?);
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || sec > 59 {
        return Err(bad());
    }
    let mut rest = &s[19..];
    let mut ms = 0i64;
    if let Some(frac) = rest.strip_prefix('.') {
        let n = frac.bytes().take_while(u8::is_ascii_digit).count();
        if n == 0 {
            return Err(bad());
        }
        let digits = &frac[..n];
        ms = format!("{:0<3}", &digits[..n.min(3)]).parse()?;
        rest = &frac[n..];
    }
    let offset_s = match rest {
        "Z" => 0,
        _ if rest.len() == 6
            && (rest.starts_with('+') || rest.starts_with('-'))
            && &rest[3..4] == ":" =>
        {
            let oh: i64 = rest[1..3].parse().map_err(|_| bad())?;
            let om: i64 = rest[4..6].parse().map_err(|_| bad())?;
            let o = oh * 3600 + om * 60;
            if rest.starts_with('-') { -o } else { o }
        }
        _ => return Err(bad()),
    };
    let secs = days_from_civil(y, mo, d) * 86_400 + h * 3600 + mi * 60 + sec - offset_s;
    u64::try_from(secs * 1000 + ms).map_err(|_| bad())
}

/// Days since 1970-01-01 for a proleptic Gregorian date (H. Hinnant's algorithm).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// First checkpoint in [lo, hi] whose timestamp is >= target_ms. Timestamps are non-decreasing
/// in the checkpoint number. Errors when even `hi` is older than the target.
pub async fn first_at_or_after<F, Fut>(
    lo: u64,
    hi: u64,
    target_ms: u64,
    mut ts: F,
) -> anyhow::Result<u64>
where
    F: FnMut(u64) -> Fut,
    Fut: Future<Output = anyhow::Result<u64>>,
{
    if ts(hi).await? < target_ms {
        bail!("checkpoint {hi} is older than the floor time; nothing to search");
    }
    let (mut lo, mut hi) = (lo, hi);
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if ts(mid).await? >= target_ms {
            hi = mid;
        } else {
            lo = mid + 1;
        }
    }
    Ok(lo)
}

/// Timestamp in ms of one checkpoint, from the archive.
async fn checkpoint_ts_ms(client: &mut sui_rpc::Client, seq: u64) -> anyhow::Result<u64> {
    let req = GetCheckpointRequest::by_sequence_number(seq)
        .with_read_mask(FieldMask::from_paths(["summary.timestamp"]));
    let resp = client
        .ledger_client()
        .get_checkpoint(req)
        .await
        .with_context(|| format!("archive GetCheckpoint {seq}"))?
        .into_inner();
    let t = resp
        .checkpoint
        .and_then(|c| c.summary)
        .and_then(|s| s.timestamp)
        .with_context(|| format!("checkpoint {seq} has no summary.timestamp"))?;
    u64::try_from(t.seconds * 1000 + i64::from(t.nanos) / 1_000_000).context("negative timestamp")
}

/// The floor for `cfg.floor_time`: from state.json when cached for the same floor_time, else by
/// binary search over the archive (and cached when state.json exists).
pub async fn resolve(cfg: &Config, store: Option<&FsStore>) -> anyhow::Result<u64> {
    let state = store.map(FsStore::read_state).transpose()?.flatten();
    if let Some(s) = &state
        && let Some(floor) = s.floor
        && s.floor_time == cfg.floor_time
    {
        return Ok(floor);
    }
    let target = parse_time_ms(&cfg.floor_time)?;
    let client = sui_rpc::Client::new(cfg.archive_url.as_str())?;
    let hi = match &state {
        Some(s) => s.l0,
        None => crate::coverage::fullnode_height(&cfg.archive_url).await?,
    };
    let mut calls = 0u32;
    let floor = first_at_or_after(0, hi, target, |n| {
        calls += 1;
        let mut c = client.clone();
        async move { checkpoint_ts_ms(&mut c, n).await }
    })
    .await?;
    info!(floor, calls, floor_time = %cfg.floor_time, "floor found");
    if let (Some(store), Some(mut s)) = (store, state) {
        s.floor = Some(floor);
        s.floor_time = cfg.floor_time.clone();
        store.write_state(&s)?;
    }
    Ok(floor)
}

/// `suix floor`: prints the floor checkpoint. See `read::run` for `config`.
pub async fn run(config: Option<&Path>) -> anyhow::Result<ExitCode> {
    let cfg = Config::load(&config.map_or_else(Config::default_path, Path::to_path_buf))?;
    let store = FsStore::open_read_only(&cfg.store_dir).ok();
    println!("{}", resolve(&cfg, store.as_ref()).await?);
    Ok(ExitCode::SUCCESS)
}
