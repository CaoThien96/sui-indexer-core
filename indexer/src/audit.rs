//! `suix coverage --audit [--decode]` (spec Flow 4 audit mode, Unit 2): compares the files on
//! disk with the committed watermarks. Reports numbers inside a stored range with no file (gaps),
//! numbers stored in both forms (duplicates), temp files (never counted as stored) and other
//! stray files. With `--decode`, every blob gets read's per-file check plus the previous-digest
//! link to the blob before it.

use std::path::Path;
use std::process::ExitCode;

use serde::Serialize;
use sui_types::digests::CheckpointDigest;

use crate::config::Config;
use crate::coverage::fast_report;
use crate::read::PLAIN_SUFFIX;
use crate::read::check_file;
use crate::read::config_path;
use crate::read::objects_line;
use crate::read::scan_dir;
use crate::store::BLOB_SUFFIX;
use crate::store::FsStore;

#[derive(Serialize, Debug, Default)]
pub struct AuditReport {
    pub store_dir: String,
    /// Stored ranges from the watermarks (same as fast mode), inclusive.
    pub ranges: Vec<[u64; 2]>,
    /// Final blob files (`n.binpb.zst` or `n.binpb`).
    pub files: u64,
    /// Count of numbers inside a stored range with no file.
    pub gaps: u64,
    pub gap_ranges: Vec<[u64; 2]>,
    pub duplicates: Vec<u64>,
    pub temps: Vec<String>,
    pub strays: Vec<String>,
    /// Files above every stored range (written ahead of a watermark; not counted as stored).
    pub beyond_watermark: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decode: Option<DecodeReport>,
}

#[derive(Serialize, Debug, Default)]
pub struct DecodeReport {
    pub decoded: u64,
    pub decode_failures: Vec<(u64, String)>,
    pub link_ok: u64,
    pub link_failures: Vec<(u64, String)>,
    /// Object counts, as in `suix read` (object failures are in `decode_failures`).
    pub objects_checked: u64,
    pub objects_unchecked: u64,
    pub objects_failed: u64,
}

impl AuditReport {
    pub fn ok(&self) -> bool {
        self.gaps == 0
            && self.duplicates.is_empty()
            && self
                .decode
                .as_ref()
                .is_none_or(|d| d.decode_failures.is_empty() && d.link_failures.is_empty())
    }

    pub fn line(&self) -> String {
        let mut s = format!(
            "files={} gaps={} duplicates={} temps={} strays={} beyond_watermark={}",
            self.files,
            self.gaps,
            self.duplicates.len(),
            self.temps.len(),
            self.strays.len(),
            self.beyond_watermark
        );
        if let Some(d) = &self.decode {
            s += &format!(
                " decoded={} decode_failures={} link_ok={} link_failures={}",
                d.decoded,
                d.decode_failures.len(),
                d.link_ok,
                d.link_failures.len()
            );
        }
        s
    }

    /// The object-count line printed after `line()` with `--decode`.
    pub fn objects_line(&self) -> Option<String> {
        self.decode
            .as_ref()
            .map(|d| objects_line(d.objects_checked, d.objects_unchecked, d.objects_failed))
    }
}

/// Audits the store directory `root` (read-only: creates, sweeps and deletes nothing).
pub fn audit(root: &Path, decode: bool) -> anyhow::Result<AuditReport> {
    let fast = fast_report(root)?;
    let scan = scan_dir(root)?;
    let present = |n: u64| scan.zst.contains(&n) || scan.plain.contains(&n);
    let numbers: Vec<u64> = scan.zst.union(&scan.plain).copied().collect();

    let mut gap_ranges: Vec<[u64; 2]> = vec![];
    let mut gaps = 0;
    for &[lo, hi] in &fast.ranges {
        for n in lo..=hi {
            if present(n) {
                continue;
            }
            gaps += 1;
            match gap_ranges.last_mut() {
                Some(last) if last[1] + 1 == n => last[1] = n,
                _ => gap_ranges.push([n, n]),
            }
        }
    }
    let top = fast.ranges.last().map(|r| r[1]);
    let beyond_watermark = numbers
        .iter()
        .filter(|&&n| top.is_none_or(|t| n > t))
        .count() as u64;

    let decode = decode.then(|| {
        let mut d = DecodeReport::default();
        let mut prev: Option<(u64, CheckpointDigest)> = None;
        for &n in &numbers {
            let (name, compressed) = if scan.zst.contains(&n) {
                (format!("{n}{BLOB_SUFFIX}"), true)
            } else {
                (format!("{n}{PLAIN_SUFFIX}"), false)
            };
            d.decoded += 1;
            match check_file(&root.join(name), compressed, n) {
                Ok(c) if !c.objects.failures.is_empty() => {
                    d.objects_checked += c.objects.checked;
                    d.objects_unchecked += c.objects.unchecked;
                    d.objects_failed += c.objects.failures.len() as u64;
                    d.decode_failures
                        .extend(c.objects.failures.into_iter().map(|r| (n, r)));
                    prev = None;
                }
                Ok(c) => {
                    d.objects_checked += c.objects.checked;
                    d.objects_unchecked += c.objects.unchecked;
                    match crate::read::link_check(prev, n, &c) {
                        Some(None) => d.link_ok += 1,
                        Some(Some(reason)) => d.link_failures.push((n, reason)),
                        None => {}
                    }
                    prev = Some((n, c.digest));
                }
                Err(reason) => {
                    d.decode_failures.push((n, reason));
                    prev = None;
                }
            }
        }
        d
    });

    Ok(AuditReport {
        store_dir: root.display().to_string(),
        ranges: fast.ranges,
        files: numbers.len() as u64,
        gaps,
        gap_ranges,
        duplicates: scan.duplicates(),
        temps: scan.temps.into_keys().collect(),
        strays: scan.strays,
        beyond_watermark,
        decode,
    })
}

/// Exit 0 when there are no gaps, no duplicates and (with `--decode`) no decode or link
/// failures; 1 otherwise. Temps and strays are reported, not failures (a running writer may be
/// mid-put).
pub async fn run(config: Option<&Path>, json: bool, decode: bool) -> anyhow::Result<ExitCode> {
    let cfg = Config::load(&config_path(config))?;
    let store = FsStore::open_read_only(&cfg.store_dir)?;
    let report = audit(store.root(), decode)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        for [a, b] in &report.gap_ranges {
            eprintln!("gap [{a}, {b}]");
        }
        for n in &report.duplicates {
            eprintln!("duplicate {n}");
        }
        for t in &report.temps {
            eprintln!("temp {t}");
        }
        for s in &report.strays {
            eprintln!("stray {s}");
        }
        if let Some(d) = &report.decode {
            for (n, reason) in d.decode_failures.iter().chain(&d.link_failures) {
                eprintln!("cp {n}: {reason}");
            }
        }
        println!("{}", report.line());
        if let Some(line) = report.objects_line() {
            println!("{line}");
        }
    }
    Ok(if report.ok() {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    })
}
