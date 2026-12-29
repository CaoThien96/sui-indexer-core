//! `suix read --lo --hi` (spec Flow 5, Unit 2): offline only, no network client is built.
//! Decodes every stored checkpoint in the range, recomputes its digests (contents digest in the
//! summary, each transaction, effects and events digest listed in the contents) and checks that
//! `summary.previous_digest` equals the digest of checkpoint n - 1. The validator signature (proto
//! field 4) must be present; verifying it needs the epoch committee and is out of scope.

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::path::Path;
use std::path::PathBuf;
use std::process::ExitCode;

use prost::Message as _;
use sui_rpc::proto::sui::rpc;
use sui_types::digests::CheckpointDigest;
use sui_types::effects::TransactionEffectsAPI;
use sui_types::full_checkpoint_content::Checkpoint;
use sui_types::message_envelope::Message as _;

use crate::config::Config;
use crate::objects;
use crate::objects::ObjectReport;
use crate::store::BLOB_SUFFIX;
use crate::store::FsStore;

/// Uncompressed form of a blob name (`<n>.binpb`), the other form Mysten tooling accepts.
pub const PLAIN_SUFFIX: &str = ".binpb";
const TMP_MARK: &str = ".tmp-";

/// Files in a store directory, by kind. Only the top level is scanned (_metadata and _suix are
/// directories and are skipped).
#[derive(Debug, Default)]
pub struct Scan {
    /// `<n>.binpb.zst`
    pub zst: BTreeSet<u64>,
    /// `<n>.binpb`
    pub plain: BTreeSet<u64>,
    /// Names containing `.tmp-`, with the checkpoint number they start with (if any).
    pub temps: BTreeMap<String, Option<u64>>,
    /// Any other file at the top level.
    pub strays: Vec<String>,
}

impl Scan {
    pub fn duplicates(&self) -> Vec<u64> {
        self.zst.intersection(&self.plain).copied().collect()
    }
}

pub fn scan_dir(root: &Path) -> anyhow::Result<Scan> {
    let mut scan = Scan::default();
    for entry in std::fs::read_dir(root)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.contains(TMP_MARK) {
            let n = name.split('.').next().and_then(|s| s.parse::<u64>().ok());
            scan.temps.insert(name, n);
        } else if let Some(n) = number(&name, BLOB_SUFFIX) {
            scan.zst.insert(n);
        } else if let Some(n) = number(&name, PLAIN_SUFFIX) {
            scan.plain.insert(n);
        } else {
            scan.strays.push(name);
        }
    }
    scan.strays.sort();
    Ok(scan)
}

fn number(name: &str, suffix: &str) -> Option<u64> {
    let digits = name.strip_suffix(suffix)?;
    // Numeric names only: no sign, no leading zeros (a second spelling of one number).
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if digits.len() > 1 && digits.starts_with('0') {
        return None;
    }
    digits.parse().ok()
}

/// What a passing file proves about its checkpoint, for the link to the next one.
#[derive(Debug, Clone)]
pub struct Checked {
    pub digest: CheckpointDigest,
    pub previous_digest: Option<CheckpointDigest>,
    /// Object checks (plan.md Unit 2b); the checkpoint passes only if `objects.failures` is
    /// empty.
    pub objects: ObjectReport,
}

/// Decodes one stored blob for checkpoint `seq` and checks its digests. The error is the reason,
/// without the checkpoint number.
pub fn check_file(path: &Path, compressed: bool, seq: u64) -> Result<Checked, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    let raw = if compressed {
        zstd::decode_all(&bytes[..]).map_err(|e| format!("zstd decode: {e}"))?
    } else {
        bytes
    };
    check_bytes(&raw, seq)
}

/// Checks one uncompressed blob (a masked `rpc::v2::Checkpoint` proto).
pub fn check_bytes(raw: &[u8], seq: u64) -> Result<Checked, String> {
    let proto = rpc::v2::Checkpoint::decode(raw).map_err(|e| format!("proto decode: {e}"))?;
    if proto.signature.is_none() {
        return Err("signature field (4) missing".into());
    }
    let cp = Checkpoint::try_from(&proto).map_err(|e| format!("bcs decode: {e}"))?;
    let summary = cp.summary.data();
    if summary.sequence_number != seq {
        return Err(format!(
            "summary.sequence_number {} does not match the file name",
            summary.sequence_number
        ));
    }
    if summary.content_digest != *cp.contents.digest() {
        return Err("contents digest does not match summary.content_digest".into());
    }
    // try_from zips transactions with contents, so a short list would pass silently.
    if proto.transactions.len() != cp.contents.size() || cp.transactions.len() != cp.contents.size()
    {
        return Err(format!(
            "{} transactions stored, contents lists {}",
            proto.transactions.len(),
            cp.contents.size()
        ));
    }
    for (i, (want, tx)) in cp.contents.iter().zip(&cp.transactions).enumerate() {
        if tx.transaction.digest() != want.transaction {
            return Err(format!("tx {i}: transaction digest mismatch"));
        }
        if tx.effects.digest() != want.effects {
            return Err(format!("tx {i}: effects digest mismatch"));
        }
        if *tx.effects.transaction_digest() != want.transaction {
            return Err(format!("tx {i}: effects.transaction_digest mismatch"));
        }
        if tx.effects.events_digest().copied() != tx.events.as_ref().map(|e| e.digest()) {
            return Err(format!("tx {i}: events digest mismatch"));
        }
    }
    Ok(Checked {
        digest: summary.digest(),
        previous_digest: summary.previous_digest,
        objects: objects::check(&proto, &cp),
    })
}

/// Result of `read_range`.
#[derive(Debug, Default)]
pub struct ReadReport {
    pub lo: u64,
    pub hi: u64,
    /// Checkpoints in the range that had a file and were decoded.
    pub checked: u64,
    /// Of those, the ones whose every digest check passed.
    pub digest_ok: u64,
    /// n in (lo, hi] where n and n - 1 passed and summary(n).previous_digest = digest(n - 1).
    pub link_ok: u64,
    /// (checkpoint, reason): missing file, decode or digest failure, broken link.
    pub failures: Vec<(u64, String)>,
    /// Temp files in the range: reported, never read.
    pub temps: Vec<String>,
    /// Numbers stored in both forms (`n.binpb` and `n.binpb.zst`).
    pub duplicates: Vec<u64>,
    /// Stored objects whose digest was compared with the one the effects declare.
    pub objects_checked: u64,
    /// Stored objects with no declared digest (unchanged loaded runtime objects).
    pub objects_unchecked: u64,
    /// Object failures (also listed in `failures`).
    pub objects_failed: u64,
}

impl ReadReport {
    pub fn ok(&self) -> bool {
        self.failures.is_empty()
            && self.duplicates.is_empty()
            && self.checked == self.hi - self.lo + 1
            && self.digest_ok == self.checked
    }

    pub fn line(&self) -> String {
        format!(
            "checked={} digest_ok={} link_ok={}",
            self.checked, self.digest_ok, self.link_ok
        )
    }

    pub fn objects_line(&self) -> String {
        objects_line(
            self.objects_checked,
            self.objects_unchecked,
            self.objects_failed,
        )
    }
}

pub(crate) fn objects_line(checked: u64, unchecked: u64, failed: u64) -> String {
    format!("objects_checked={checked} objects_unchecked={unchecked} objects_failed={failed}")
}

/// Previous-digest link of checkpoint `n` (which passed its own checks, `c`) to `prev`, the last
/// checkpoint before it that passed. `None` when there is no link to check (`prev` is missing or
/// not n - 1); `Some(None)` when the link holds; `Some(Some(reason))` when it is broken.
pub(crate) fn link_check(
    prev: Option<(u64, CheckpointDigest)>,
    n: u64,
    c: &Checked,
) -> Option<Option<String>> {
    match prev {
        Some((p, d)) if p + 1 == n => Some(
            (c.previous_digest != Some(d))
                .then(|| format!("previous_digest does not match cp {p}")),
        ),
        _ => None,
    }
}

/// Reads and checks every checkpoint in [lo, hi] from the store directory `root`.
pub fn read_range(root: &Path, lo: u64, hi: u64) -> anyhow::Result<ReadReport> {
    anyhow::ensure!(lo <= hi, "--lo {lo} is above --hi {hi}");
    let scan = scan_dir(root)?;
    let mut report = ReadReport {
        lo,
        hi,
        temps: scan
            .temps
            .iter()
            .filter(|(_, n)| n.is_some_and(|n| (lo..=hi).contains(&n)))
            .map(|(name, _)| name.clone())
            .collect(),
        duplicates: scan
            .duplicates()
            .into_iter()
            .filter(|n| (lo..=hi).contains(n))
            .collect(),
        ..Default::default()
    };
    let mut prev: Option<(u64, CheckpointDigest)> = None;
    for n in lo..=hi {
        let (path, compressed) = if scan.zst.contains(&n) {
            (root.join(format!("{n}{BLOB_SUFFIX}")), true)
        } else if scan.plain.contains(&n) {
            (root.join(format!("{n}{PLAIN_SUFFIX}")), false)
        } else {
            report.failures.push((n, "missing".into()));
            prev = None;
            continue;
        };
        report.checked += 1;
        match check_file(&path, compressed, n) {
            Ok(c) if !c.objects.failures.is_empty() => {
                report.objects_checked += c.objects.checked;
                report.objects_unchecked += c.objects.unchecked;
                report.objects_failed += c.objects.failures.len() as u64;
                report
                    .failures
                    .extend(c.objects.failures.into_iter().map(|r| (n, r)));
                prev = None;
            }
            Ok(c) => {
                report.objects_checked += c.objects.checked;
                report.objects_unchecked += c.objects.unchecked;
                report.digest_ok += 1;
                match link_check(prev, n, &c) {
                    Some(None) => report.link_ok += 1,
                    Some(Some(reason)) => report.failures.push((n, reason)),
                    None => {}
                }
                prev = Some((n, c.digest));
            }
            Err(reason) => {
                report.failures.push((n, reason));
                prev = None;
            }
        }
    }
    Ok(report)
}

pub(crate) fn config_path(config: Option<&Path>) -> PathBuf {
    config
        .map(Path::to_path_buf)
        .unwrap_or_else(Config::default_path)
}

/// `suix read --lo --hi`: prints failures and temps to stderr, then the summary line on stdout.
/// Exit 0 when every checkpoint in the range is present and passes, 1 otherwise.
pub async fn run(config: Option<&Path>, lo: u64, hi: u64) -> anyhow::Result<ExitCode> {
    let cfg = Config::load(&config_path(config))?;
    let store = FsStore::open_read_only(&cfg.store_dir)?;
    let report = read_range(store.root(), lo, hi)?;
    for (n, reason) in &report.failures {
        eprintln!("cp {n}: {reason}");
    }
    for n in &report.duplicates {
        eprintln!("cp {n}: duplicate ({n}{PLAIN_SUFFIX} and {n}{BLOB_SUFFIX})");
    }
    for t in &report.temps {
        eprintln!("temp {t} (not read)");
    }
    println!("{}", report.line());
    println!("{}", report.objects_line());
    Ok(if report.ok() {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    })
}
