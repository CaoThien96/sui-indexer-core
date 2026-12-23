//! Backfill chunk planner and `_suix/chunks.tsv` (plan.md Unit 3a, spec C5-A and "Data on disk").
//!
//! Chunks are [L0 - 10,000(k+1), L0 - 10,000k - 1], newest first, clipped at the floor. A chunk is
//! finished only when chunks.tsv has its row; a watermark alone never finishes it.

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::fs::OpenOptions;
use std::io::Write as _;
use std::path::Path;
use std::path::PathBuf;

use anyhow::Context as _;

use crate::coverage::CHUNK_PREFIX;
use crate::store::FsStore;

/// Checkpoints per backfill chunk (spec C5-A).
pub const CHUNK_SIZE: u64 = 10_000;

/// One backfill chunk, inclusive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Chunk {
    pub lo: u64,
    pub hi: u64,
}

/// The chunk to run next and the first checkpoint it still needs (`hi + 1` = nothing left to
/// fetch, only the chunks.tsv row is missing).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Next {
    pub chunk: Chunk,
    pub resume_from: u64,
}

/// One row of chunks.tsv: lo, hi, bytes, finished_at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finished {
    pub lo: u64,
    pub hi: u64,
    pub bytes: u64,
    pub finished_at: String,
}

/// Every chunk of [floor, l0 - 1], newest first.
pub fn plan(l0: u64, floor: u64) -> Vec<Chunk> {
    let mut out = vec![];
    let mut hi_excl = l0;
    while hi_excl > floor {
        let lo = hi_excl.saturating_sub(CHUNK_SIZE).max(floor);
        out.push(Chunk {
            lo,
            hi: hi_excl - 1,
        });
        hi_excl = lo;
    }
    out
}

/// The next chunk to run: a started, unfinished chunk first (it resumes from its watermark + 1),
/// else the newest chunk not in chunks.tsv. `finished` holds the lo of each chunks.tsv row;
/// `watermarks` maps a chunk lo to its committed checkpoint_hi_inclusive.
pub fn next_chunk(
    plan: &[Chunk],
    finished: &BTreeSet<u64>,
    watermarks: &BTreeMap<u64, u64>,
) -> Option<Next> {
    let open = || plan.iter().filter(|c| !finished.contains(&c.lo));
    let started = open().find_map(|c| {
        let wm = *watermarks.get(&c.lo)?;
        Some(Next {
            chunk: *c,
            resume_from: wm.saturating_add(1).clamp(c.lo, c.hi + 1),
        })
    });
    started.or_else(|| {
        open().next().map(|c| Next {
            chunk: *c,
            resume_from: c.lo,
        })
    })
}

/// Committed watermarks of the backfill chunks (`checkpoint_blob@bf-<lo>`), by chunk lo.
pub fn chunk_watermarks(store: &FsStore) -> anyhow::Result<BTreeMap<u64, u64>> {
    let dir = store.root().join("_metadata").join("watermarks");
    let mut out = BTreeMap::new();
    for entry in std::fs::read_dir(&dir).with_context(|| format!("read {}", dir.display()))? {
        let name = entry?.file_name().to_string_lossy().into_owned();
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
        {
            out.insert(lo, hi);
        }
    }
    Ok(out)
}

fn tsv_path(root: &Path) -> PathBuf {
    root.join("_suix").join("chunks.tsv")
}

/// Rows of chunks.tsv; a malformed (torn) line is skipped.
pub fn read_finished(root: &Path) -> anyhow::Result<Vec<Finished>> {
    let path = tsv_path(root);
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        Err(e) => return Err(e).with_context(|| format!("read {}", path.display())),
    };
    Ok(text.lines().filter_map(parse_row).collect())
}

fn parse_row(line: &str) -> Option<Finished> {
    let mut f = line.split('\t');
    let row = Finished {
        lo: f.next()?.parse().ok()?,
        hi: f.next()?.parse().ok()?,
        bytes: f.next()?.parse().ok()?,
        finished_at: f.next()?.to_string(),
    };
    (f.next().is_none() && row.lo <= row.hi && !row.finished_at.is_empty()).then_some(row)
}

/// Appends one row and fsyncs (spec: append-only, fsync per row). A torn tail left by a crash is
/// ended with a newline first so the new row stays on its own line.
pub fn append_finished(root: &Path, row: &Finished) -> anyhow::Result<()> {
    let path = tsv_path(root);
    let torn = std::fs::read(&path).is_ok_and(|b| b.last().is_some_and(|&c| c != b'\n'));
    let mut f = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .with_context(|| format!("open {}", path.display()))?;
    let lead = if torn { "\n" } else { "" };
    writeln!(
        f,
        "{lead}{}\t{}\t{}\t{}",
        row.lo, row.hi, row.bytes, row.finished_at
    )?;
    f.sync_all()?;
    Ok(())
}

/// `YYYY-MM-DDTHH:MM:SSZ` for a Unix time in seconds.
pub fn format_utc(unix_s: u64) -> String {
    let days = (unix_s / 86_400) as i64;
    let rem = unix_s % 86_400;
    let (y, m, d) = civil_from_days(days);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

/// Days since 1970-01-01 to (year, month, day), proleptic Gregorian (H. Hinnant's algorithm).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}
