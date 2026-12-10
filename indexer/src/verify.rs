//! `suix verify-chunk` (plan.md Unit 3b, spec Flow 6, decisions.tsv O1): re-fetch [lo, hi] from
//! the archive, run the same blob pipeline, and compare with the stored bytes.
//!
//! Compare rule (O1): identical bytes = equal; else, when both sides have top-level field 4 (the
//! validator signature) and every other top-level field is byte-identical in the same order =
//! sig_only; anything else, including field 4 missing on either side = mismatched. The split is
//! wire level (tag, length, payload); nothing is decoded and re-encoded.

use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::AtomicU64;

use anyhow::Context as _;
use sui_indexer_alt_framework::ingestion::ingestion_client::IngestionClient;
use sui_indexer_alt_framework::ingestion::ingestion_client::IngestionClientArgs;
use sui_indexer_alt_framework::metrics::IngestionMetrics;
use sui_indexer_alt_framework::pipeline::Processor;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use tracing::warn;

use crate::blob::BlobPipeline;
use crate::config::Config;
use crate::store::FsStore;

/// Top-level field of `rpc::v2::Checkpoint` holding the validator signature.
pub const SIGNATURE_FIELD: u32 = 4;

/// Archive fetches in flight (plan.md Unit 3b; Unit 4w moves this to the throttle wrapper).
const FETCH_PERMITS: usize = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Equal,
    SigOnly,
    /// `field` is the first top-level field that differs (0 = not parseable as protobuf).
    Mismatch {
        field: u32,
    },
}

fn varint(b: &[u8], pos: &mut usize) -> Option<u64> {
    let mut v = 0u64;
    for shift in (0..64).step_by(7) {
        let byte = *b.get(*pos)?;
        *pos += 1;
        v |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Some(v);
        }
    }
    None
}

/// Splits a protobuf message into its top-level records: (field number, the record's raw bytes
/// including its tag). None if the bytes are not a well-formed message (groups are refused).
pub fn split_fields(b: &[u8]) -> Option<Vec<(u32, &[u8])>> {
    let mut out = vec![];
    let mut pos = 0;
    while pos < b.len() {
        let start = pos;
        let key = varint(b, &mut pos)?;
        let field = u32::try_from(key >> 3).ok().filter(|&f| f > 0)?;
        match key & 7 {
            0 => {
                varint(b, &mut pos)?;
            }
            1 => pos = pos.checked_add(8)?,
            2 => {
                let len = usize::try_from(varint(b, &mut pos)?).ok()?;
                pos = pos.checked_add(len)?;
            }
            5 => pos = pos.checked_add(4)?,
            _ => return None,
        }
        out.push((field, b.get(start..pos)?));
    }
    Some(out)
}

/// O1 compare of a stored blob with a fresh one (both uncompressed).
pub fn compare(stored: &[u8], fresh: &[u8]) -> Verdict {
    if stored == fresh {
        return Verdict::Equal;
    }
    let (Some(a), Some(b)) = (split_fields(stored), split_fields(fresh)) else {
        return Verdict::Mismatch { field: 0 };
    };
    let has_sig = |r: &[(u32, &[u8])]| r.iter().any(|(f, _)| *f == SIGNATURE_FIELD);
    if !has_sig(&a) || !has_sig(&b) {
        return Verdict::Mismatch {
            field: SIGNATURE_FIELD,
        };
    }
    let (a, b) = (without_signature(a), without_signature(b));
    let n = a.len().max(b.len());
    match (0..n).find(|&i| a.get(i) != b.get(i)) {
        None => Verdict::SigOnly,
        Some(i) => Verdict::Mismatch {
            field: a.get(i).or(b.get(i)).map_or(0, |(f, _)| *f),
        },
    }
}

fn without_signature(r: Vec<(u32, &[u8])>) -> Vec<(u32, &[u8])> {
    r.into_iter()
        .filter(|(f, _)| *f != SIGNATURE_FIELD)
        .collect()
}

#[derive(Default)]
struct Counts {
    compared: u64,
    equal: u64,
    sig_only: u64,
    mismatched: u64,
    missing: u64,
}

/// See `read::run` for `config`.
pub async fn run(config: Option<&Path>, lo: u64, hi: u64) -> anyhow::Result<ExitCode> {
    anyhow::ensure!(lo <= hi, "--lo {lo} is above --hi {hi}");
    let cfg = Config::load(&config.map_or_else(Config::default_path, Path::to_path_buf))?;
    let store = FsStore::open_read_only(&cfg.store_dir)?;
    let registry = prometheus::Registry::new();
    let client = IngestionClient::new(
        IngestionClientArgs {
            rpc_api_url: Some(cfg.archive_url.parse().context("archive_url")?),
            ..Default::default()
        },
        IngestionMetrics::new(None, &registry),
    )?;
    let pipeline = Arc::new(BlobPipeline::new(Arc::new(AtomicU64::new(0))));
    let permits = Arc::new(Semaphore::new(FETCH_PERMITS));

    let mut counts = Counts::default();
    let mut tasks = JoinSet::new();
    for n in lo..=hi {
        let (store, client, pipeline, permits) = (
            store.clone(),
            client.clone(),
            pipeline.clone(),
            permits.clone(),
        );
        tasks.spawn(async move {
            let Some(zst) = store.get_blob(n)? else {
                return anyhow::Ok((n, None));
            };
            let stored = zstd::decode_all(&zst[..]).with_context(|| format!("decompress {n}"))?;
            let fresh = {
                let _permit = permits.acquire().await?;
                client
                    .checkpoint(n)
                    .await
                    .with_context(|| format!("archive fetch {n}"))?
                    .checkpoint
            };
            let blob = pipeline
                .process(&fresh)
                .await?
                .pop()
                .context("pipeline produced no blob")?;
            Ok((n, Some(compare(&stored, &blob.proto_bytes))))
        });
        // Bound queued work: at most a few hundred tasks waiting on permits.
        while tasks.len() >= 256 {
            tally(tasks.join_next().await, &mut counts)?;
        }
    }
    while let Some(r) = tasks.join_next().await {
        tally(Some(r), &mut counts)?;
    }
    println!(
        "compared={} equal={} sig_only={} mismatched={} missing={}",
        counts.compared, counts.equal, counts.sig_only, counts.mismatched, counts.missing
    );
    let n = hi - lo + 1;
    let ok = counts.mismatched == 0 && counts.missing == 0 && counts.equal + counts.sig_only == n;
    Ok(if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

type Joined = Option<Result<anyhow::Result<(u64, Option<Verdict>)>, tokio::task::JoinError>>;

fn tally(joined: Joined, c: &mut Counts) -> anyhow::Result<()> {
    let Some(joined) = joined else { return Ok(()) };
    let (n, verdict) = joined??;
    match verdict {
        None => {
            c.missing += 1;
            warn!(checkpoint = n, "missing: no stored blob");
        }
        Some(v) => {
            c.compared += 1;
            match v {
                Verdict::Equal => c.equal += 1,
                Verdict::SigOnly => c.sig_only += 1,
                Verdict::Mismatch { field } => {
                    c.mismatched += 1;
                    warn!(checkpoint = n, field, "mismatched");
                }
            }
        }
    }
    Ok(())
}
