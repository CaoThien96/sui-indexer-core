//! Disk cap (plan.md Unit 5, spec R7 and "Disk cap"): how many bytes the store holds, how much
//! space the volume has left, and when backfill and live must stop. Bytes are file sizes
//! (plan.md:71 default until P1 says otherwise). Nothing here deletes anything: no pruning, ever.
//!
//! - [`recount`] scans the store directory (N1: the persisted live_bytes counter runs about 10%
//!   low after kill -9, and may be edited or corrupted): live and backfill at start, backfill
//!   before each chunk, and `suix coverage`.
//! - In a running live process, [`tracked`] = sum(chunks.tsv) + live_bytes + files of started, unfinished
//!   chunks, so a check costs one chunks.tsv read and at most one chunk of stats per open chunk.
//! - Free space is statvfs on the store volume behind the [`FreeSpace`] seam (tests inject theirs).

use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context as _;
use tracing::warn;

use crate::chunks;
use crate::chunks::CHUNK_SIZE;
use crate::config::Config;
use crate::coverage::CHUNK_PREFIX;
use crate::coverage::merge_ranges;
use crate::store::FsStore;

/// How often live and a running backfill chunk re-check the cap.
pub const CHECK_EVERY: Duration = Duration::from_secs(10);

/// Bytes stored, split by owner. Every final blob file is in exactly one part.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StoreBytes {
    /// Finished backfill chunks (the bytes column of chunks.tsv).
    pub chunks: u64,
    /// Live's files, numbered L0 or higher.
    pub live: u64,
    /// Files of backfill chunks not in chunks.tsv yet.
    pub partial: u64,
}

impl StoreBytes {
    pub fn total(&self) -> u64 {
        self.chunks + self.live + self.partial
    }
}

/// Full recount from disk: one directory scan, file sizes, temps excluded. Live = files >= l0;
/// chunks = chunks.tsv; partial = files below l0 outside every finished chunk.
pub fn recount(store: &FsStore, l0: u64) -> anyhow::Result<StoreBytes> {
    let rows = finished_rows(store)?;
    let done = merge_ranges(
        &rows
            .iter()
            .map(|(&lo, &(hi, _))| (lo, hi))
            .collect::<Vec<_>>(),
    );
    let mut out = StoreBytes {
        chunks: rows.values().map(|&(_, bytes)| bytes).sum(),
        ..Default::default()
    };
    for n in store.list_blobs()? {
        // Finished chunks are counted from chunks.tsv: no stat for their files.
        if n < l0 && in_ranges(&done, n) {
            continue;
        }
        let Some(len) = store.blob_len(n)? else {
            continue;
        };
        if n >= l0 {
            out.live += len;
        } else {
            out.partial += len;
        }
    }
    Ok(out)
}

/// Store bytes between recounts: chunks.tsv + `live_bytes` (the caller's counter) + the files of
/// every started chunk (one with a watermark file) that chunks.tsv does not list yet.
pub fn tracked(store: &FsStore, l0: u64, live_bytes: u64) -> anyhow::Result<StoreBytes> {
    let rows = finished_rows(store)?;
    let mut los: Vec<u64> = rows.keys().copied().collect();
    let started = started_chunks(store)?;
    los.extend(started.iter().copied());
    los.sort_unstable();
    los.dedup();
    let mut partial = 0;
    for lo in started
        .into_iter()
        .filter(|lo| *lo < l0 && !rows.contains_key(lo))
    {
        // A chunk ends where the plan ends it, or below the next known chunk, whichever is lower.
        let next = los.iter().copied().find(|&x| x > lo).unwrap_or(l0).min(l0);
        let hi = (lo + (l0 - 1 - lo) % CHUNK_SIZE).min(next - 1);
        for n in lo..=hi {
            partial += store.blob_len(n)?.unwrap_or(0);
        }
    }
    Ok(StoreBytes {
        chunks: rows.values().map(|&(_, bytes)| bytes).sum(),
        live: live_bytes,
        partial,
    })
}

/// chunks.tsv rows by lo: (hi, bytes). A repeated lo counts once.
fn finished_rows(store: &FsStore) -> anyhow::Result<BTreeMap<u64, (u64, u64)>> {
    Ok(chunks::read_finished(store.root())?
        .into_iter()
        .map(|r| (r.lo, (r.hi, r.bytes)))
        .collect())
}

/// Lo of every chunk with a watermark file, committed or not (the framework writes it at start).
fn started_chunks(store: &FsStore) -> anyhow::Result<Vec<u64>> {
    let dir = store.root().join("_metadata").join("watermarks");
    let entries = match std::fs::read_dir(&dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        Err(e) => return Err(e).with_context(|| format!("read {}", dir.display())),
    };
    let mut out = vec![];
    for entry in entries {
        let name = entry?.file_name().to_string_lossy().into_owned();
        if let Some(lo) = name
            .strip_suffix(".json")
            .and_then(|k| k.strip_prefix(CHUNK_PREFIX))
            .and_then(|s| s.parse::<u64>().ok())
        {
            out.push(lo);
        }
    }
    Ok(out)
}

fn in_ranges(sorted: &[(u64, u64)], n: u64) -> bool {
    let i = sorted.partition_point(|&(lo, _)| lo <= n);
    i > 0 && n <= sorted[i - 1].1
}

/// Free bytes on the volume holding a directory.
pub trait FreeSpace: Send + Sync {
    fn free_bytes(&self, dir: &Path) -> anyhow::Result<u64>;
}

/// The real volume, through statvfs.
pub struct Statvfs;

impl FreeSpace for Statvfs {
    fn free_bytes(&self, dir: &Path) -> anyhow::Result<u64> {
        free_bytes(dir)
    }
}

/// Bytes available to unprivileged users on the volume holding `dir` (statvfs f_bavail * f_frsize).
pub fn free_bytes(dir: &Path) -> anyhow::Result<u64> {
    use std::os::unix::ffi::OsStrExt as _;
    let c = std::ffi::CString::new(dir.as_os_str().as_bytes())?;
    let mut s = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: c is a valid NUL-terminated path and s points to writable statvfs storage.
    let rc = unsafe { libc::statvfs(c.as_ptr(), s.as_mut_ptr()) };
    if rc != 0 {
        return Err(std::io::Error::last_os_error())
            .with_context(|| format!("statvfs {}", dir.display()));
    }
    // SAFETY: statvfs returned 0, so s is initialized.
    let s = unsafe { s.assume_init() };
    // The field types differ by platform (u64 on Linux, u32/c_ulong on macOS).
    #[allow(clippy::unnecessary_cast)]
    Ok(s.f_bavail as u64 * s.f_frsize as u64)
}

/// Where free space comes from and how often a running process re-checks it.
#[derive(Clone)]
pub struct DiskCheck {
    pub free: Arc<dyn FreeSpace>,
    pub every: Duration,
}

impl DiskCheck {
    /// statvfs every [`CHECK_EVERY`].
    pub fn statvfs() -> Self {
        Self {
            free: Arc::new(Statvfs),
            every: CHECK_EVERY,
        }
    }
}

/// Why a cap stopped a process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    /// Store bytes at or over the byte cap.
    Bytes { bytes: u64, max: u64 },
    /// Free space on the volume below the free-space line.
    Free { free: u64, min: u64 },
}

impl fmt::Display for Stop {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Stop::Bytes { bytes, max } => write!(f, "store bytes {bytes} >= {max}"),
            Stop::Free { free, min } => write!(f, "free bytes {free} < {min}"),
        }
    }
}

/// One process's byte cap and free-space line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub max_bytes: u64,
    pub min_free: u64,
}

impl Limits {
    /// backfill_max_bytes and min_free_bytes.
    pub fn backfill(cfg: &Config) -> Self {
        Self {
            max_bytes: cfg.backfill_max_bytes,
            min_free: cfg.min_free_bytes,
        }
    }

    /// store_max_bytes (the total cap) and live_min_free_bytes; backfill_max_bytes does not apply.
    pub fn live(cfg: &Config) -> Self {
        Self {
            max_bytes: cfg.store_max_bytes,
            min_free: cfg.live_min_free_bytes,
        }
    }

    /// Stop at or over the byte cap, or below the free-space line.
    pub fn check(&self, bytes: u64, free: u64) -> Option<Stop> {
        if bytes >= self.max_bytes {
            Some(Stop::Bytes {
                bytes,
                max: self.max_bytes,
            })
        } else if free < self.min_free {
            Some(Stop::Free {
                free,
                min: self.min_free,
            })
        } else {
            None
        }
    }
}

/// Re-checks `limits` every `disk.every` until they say stop, and returns why. A failed read of
/// bytes or free space is logged and retried at the next tick (never a stop on its own).
pub async fn watch(
    dir: PathBuf,
    limits: Limits,
    disk: DiskCheck,
    mut bytes: impl FnMut() -> anyhow::Result<u64> + Send,
) -> Stop {
    loop {
        match (bytes(), disk.free.free_bytes(&dir)) {
            (Ok(b), Ok(f)) => {
                if let Some(stop) = limits.check(b, f) {
                    return stop;
                }
            }
            (Err(e), _) | (_, Err(e)) => warn!("disk cap check: {e:#}"),
        }
        tokio::time::sleep(disk.every).await;
    }
}
