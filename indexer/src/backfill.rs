//! Chunked backfill of [floor, L0 - 1] behind `suix backfill` (plan.md Unit 3a, spec Flow 2).
//!
//! Each chunk runs as a bounded, **untasked** Indexer on the shared FsStore (plan.md Risks
//! fallback). A tasked indexer cannot backfill below L0: the framework drops every checkpoint
//! under the main pipeline's reader_lo, which live sets to L0 (framework
//! pipeline/concurrent/collector.rs:145 and main_reader_lo.rs), so the watermark advanced with no
//! files written (seen on a real run). The chunk keeps its own watermark key
//! `checkpoint_blob@bf-<lo>` through ChunkStore, and stores the same bytes as live (blob.rs).
//!
//! Every chunk fetches through one throttled archive client per process ([`live::archive_client`],
//! plan.md Unit 4w), so the stream count and control.toml edits carry over from chunk to chunk.
//!
//! Disk cap (plan.md Unit 5, [`cap`]): store bytes are recounted from disk before each chunk;
//! at or over `backfill_max_bytes`, or below `min_free_bytes` free, no new chunk starts and backfill
//! exits 0 with `cap reached`. While a chunk runs, only free space below `min_free_bytes` cancels it
//! (graceful stop, watermark committed, resumed next start). Nothing is deleted.

use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::OnceLock;
use std::sync::atomic::AtomicU64;
use std::time::Instant;

use anyhow::Context as _;
use anyhow::bail;
use sui_indexer_alt_framework::Indexer;
use sui_indexer_alt_framework::IndexerArgs;
use sui_indexer_alt_framework::ingestion::ingestion_client::IngestionClient;
use sui_indexer_alt_framework::metrics::IngestionMetrics;
use sui_indexer_alt_framework::pipeline::Processor;
use sui_indexer_alt_framework::pipeline::concurrent::BatchStatus;
use sui_indexer_alt_framework::pipeline::concurrent::ConcurrentConfig;
use sui_indexer_alt_framework::pipeline::concurrent::Handler;
use sui_indexer_alt_framework::service::Error as ServiceError;
use sui_indexer_alt_framework::service::Service;
use sui_indexer_alt_framework::store::CommitterWatermark;
use sui_indexer_alt_framework::store::ConcurrentConnection;
use sui_indexer_alt_framework::store::ConcurrentStore;
use sui_indexer_alt_framework::store::Connection;
use sui_indexer_alt_framework::store::InitWatermark;
use sui_indexer_alt_framework::store::PrunerWatermark;
use sui_indexer_alt_framework::store::ReaderWatermark;
use sui_indexer_alt_framework::store::Store;
use sui_types::full_checkpoint_content::Checkpoint;
use tracing::error;
use tracing::info;

use crate::blob::BlobPipeline;
use crate::blob::CheckpointBlob;
use crate::cap;
use crate::cap::DiskCheck;
use crate::cap::Limits;
use crate::cap::Stop;
use crate::chunks;
use crate::chunks::Chunk;
use crate::chunks::Next;
use crate::config::Config;
use crate::coverage::CHUNK_PREFIX;
use crate::live;
use crate::status;
use crate::status::ChunkStatus;
use crate::status::Role;
use crate::status::Status;
use crate::store::FsConnection;
use crate::store::FsStore;

/// Pipeline name of a chunk indexer. Never written to disk: ChunkStore maps it to the chunk's own
/// watermark key `checkpoint_blob@bf-<lo>` (what coverage reads).
const BF_PIPELINE: &str = "checkpoint_blob_bf";

/// See `read::run` for `config`.
pub async fn run(config: Option<&Path>) -> anyhow::Result<ExitCode> {
    let cfg = Config::load(&config.map_or_else(Config::default_path, Path::to_path_buf))?;
    // Read-only open: no temp sweep, because a running `suix live` may be mid-put in this dir.
    let store = FsStore::open_read_only(&cfg.store_dir)?;
    let state = store
        .read_state()?
        .context("no _suix/state.json: run suix live first (it records L0)")?;
    // Not in any chunk's Service: a failing status write never stops backfill (main writes the exit
    // record on an error return).
    let status = status::install(Status::new(&cfg.store_dir, Role::Backfill));
    let _writer = status.spawn(status::WRITE_EVERY);
    let floor = crate::floor::resolve(&cfg, Some(&store)).await?;
    let plan = chunks::plan(state.l0, floor);
    status.set_backfill(floor, plan.len());
    info!(
        l0 = state.l0,
        floor,
        chunks = plan.len(),
        "suix backfill starting"
    );
    let (archive, throttle, bytes) = live::archive_client(
        &cfg,
        IngestionMetrics::new(None, &prometheus::Registry::new()),
    )?;
    status.set_archive(throttle, bytes);
    let outcome = run_chunks(
        &cfg,
        &store,
        state.l0,
        &plan,
        &archive,
        &DiskCheck::statvfs(),
    )
    .await?;
    status.finish(&match outcome {
        Outcome::Complete => "complete".to_string(),
        Outcome::Stopped => "stopped".to_string(),
        Outcome::Cap(stop) => format!("cap reached: {stop}"),
    });
    Ok(ExitCode::SUCCESS)
}

/// How a backfill run ended without an error (all exit 0).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Every chunk of the plan is in chunks.tsv.
    Complete,
    /// A signal stopped the running chunk (watermark committed).
    Stopped,
    /// The disk cap: no new chunk started, or low free space cancelled the running one.
    Cap(Stop),
}

/// The chunk loop over `plan` with the disk cap: before each chunk that still needs fetching,
/// store bytes and free space are checked against [`Limits::backfill`]; while it runs, free space
/// is re-checked every `disk.every`.
pub async fn run_chunks(
    cfg: &Config,
    store: &FsStore,
    l0: u64,
    plan: &[Chunk],
    archive: &IngestionClient,
    disk: &DiskCheck,
) -> anyhow::Result<Outcome> {
    let at_start = cap::recount(store, l0)?;
    info!(
        chunks = at_start.chunks,
        live = at_start.live,
        partial = at_start.partial,
        total = at_start.total(),
        backfill_max_bytes = cfg.backfill_max_bytes,
        "store bytes recounted"
    );
    let limits = Limits::backfill(cfg);
    let mut first = true;
    loop {
        let finished = chunks::read_finished(store.root())?
            .into_iter()
            .map(|r| r.lo)
            .collect();
        let wms = chunks::chunk_watermarks(store)?;
        let Some(next) = chunks::next_chunk(plan, &finished, &wms) else {
            if let Some(status) = status::current() {
                status.set_chunk(None);
            }
            info!("backfill complete");
            return Ok(Outcome::Complete);
        };
        if next.resume_from <= next.chunk.hi {
            // Recounted from disk before every chunk: the persisted live_bytes counter can be stale
            // low (kill -9, N1) or high (edited or corrupted), and one scan per chunk is cheap.
            let bytes = if first {
                at_start
            } else {
                cap::recount(store, l0)?
            };
            let free = disk.free.free_bytes(store.root())?;
            if let Some(stop) = limits.check(bytes.total(), free) {
                info!(code = "CAP", %stop, "cap reached");
                return Ok(Outcome::Cap(stop));
            }
        }
        first = false;
        if let Some(status) = status::current() {
            status.set_chunk(Some(ChunkStatus {
                lo: next.chunk.lo,
                hi: next.chunk.hi,
                resume_from: next.resume_from,
            }));
        }
        match run_chunk(cfg, store, archive, next, disk).await? {
            ChunkEnd::Finished => {}
            ChunkEnd::Signal => return Ok(Outcome::Stopped),
            ChunkEnd::Disk(stop) => {
                let lo = next.chunk.lo;
                info!(code = "CAP", lo, %stop, "cap reached; bf-{lo} resumes from its watermark next start");
                return Ok(Outcome::Cap(stop));
            }
        }
    }
}

/// How one chunk's indexer ended.
enum ChunkEnd {
    Finished,
    Signal,
    Disk(Stop),
}

/// Runs one chunk to its hi and records it in chunks.tsv, unless a signal or low free space
/// stops it first.
async fn run_chunk(
    cfg: &Config,
    store: &FsStore,
    archive: &IngestionClient,
    next: Next,
    disk: &DiskCheck,
) -> anyhow::Result<ChunkEnd> {
    let chunks::Chunk { lo, hi } = next.chunk;
    let started = Instant::now();
    if next.resume_from <= hi {
        if next.resume_from > lo {
            info!(lo, hi, from = next.resume_from, "resume bf-{lo}");
        } else {
            info!(lo, hi, "start bf-{lo}");
        }
        match index_chunk(cfg, store, archive, lo, hi, disk).await? {
            ChunkEnd::Finished => {}
            ChunkEnd::Signal => {
                info!(
                    lo,
                    "backfill stopped; bf-{lo} resumes from its watermark next start"
                );
                return Ok(ChunkEnd::Signal);
            }
            stop @ ChunkEnd::Disk(_) => return Ok(stop),
        }
    }
    let key = format!("{CHUNK_PREFIX}{lo}");
    let wm = store
        .read_watermark(&key)?
        .and_then(|w| w.checkpoint_hi_inclusive);
    if wm != Some(hi) {
        bail!("chunk bf-{lo} stopped at watermark {wm:?}, expected {hi}");
    }
    let mut bytes = 0;
    for n in lo..=hi {
        bytes += store
            .blob_len(n)?
            .with_context(|| format!("chunk bf-{lo}: watermark is {hi} but {n} has no file"))?;
    }
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?;
    chunks::append_finished(
        store.root(),
        &chunks::Finished {
            lo,
            hi,
            bytes,
            finished_at: chunks::format_utc(now.as_secs()),
        },
    )?;
    info!(
        lo,
        hi,
        bytes,
        secs = started.elapsed().as_secs(),
        "chunk done bf-{lo}"
    );
    Ok(ChunkEnd::Finished)
}

/// Bounded untasked Indexer over [lo, hi], archive only (through the shared throttled client).
/// A signal or free space below min_free_bytes stops it gracefully, and the framework commits the
/// watermark on the way out. The byte cap never cancels a running chunk (it finishes, spec "Disk cap").
async fn index_chunk(
    cfg: &Config,
    store: &FsStore,
    archive: &IngestionClient,
    lo: u64,
    hi: u64,
    disk: &DiskCheck,
) -> anyhow::Result<ChunkEnd> {
    let registry = prometheus::Registry::new();
    let mut indexer = Indexer::with_ingestion_clients(
        ChunkStore::new(store.clone(), lo),
        IndexerArgs {
            first_checkpoint: Some(lo),
            last_checkpoint: Some(hi),
            ..Default::default()
        },
        archive.clone(),
        None,
        None,
        live::ingestion_config(cfg),
        None,
        &registry,
    )
    .await?;
    indexer
        .concurrent_pipeline(
            ChunkPipeline(BlobPipeline::new(Arc::new(AtomicU64::new(0)))),
            ConcurrentConfig::default(),
        )
        .await?;
    let disk_stop = Arc::new(OnceLock::new());
    let watchdog = Service::new().spawn_aborting(free_space_watchdog(
        store.root().to_path_buf(),
        cfg.min_free_bytes,
        disk.clone(),
        disk_stop.clone(),
        lo,
    ));
    let result = indexer.run().await?.attach(watchdog).main().await;
    if let Some(&stop) = disk_stop.get() {
        return Ok(ChunkEnd::Disk(stop));
    }
    match result {
        Ok(()) => Ok(ChunkEnd::Finished),
        Err(ServiceError::Terminated) => Ok(ChunkEnd::Signal),
        Err(ServiceError::Aborted) => bail!("chunk bf-{lo} aborted (grace period elapsed)"),
        Err(ServiceError::Task(e)) => Err(e.context(format!("chunk bf-{lo} failed"))),
    }
}

/// Fails (which stops the chunk gracefully, committing its watermark) once free space on the store
/// volume is below `min_free`.
async fn free_space_watchdog(
    dir: std::path::PathBuf,
    min_free: u64,
    disk: DiskCheck,
    stopped: Arc<OnceLock<Stop>>,
    lo: u64,
) -> anyhow::Result<()> {
    let limits = Limits {
        max_bytes: u64::MAX,
        min_free,
    };
    let stop = cap::watch(dir, limits, disk, || Ok(0)).await;
    error!(lo, %stop, "disk cap: cancelling bf-{lo}");
    let _ = stopped.set(stop);
    bail!("bf-{lo} cancelled: {stop}")
}

/// The live blob pipeline under the chunk pipeline name; process, batch and commit are blob.rs's.
struct ChunkPipeline(BlobPipeline);

#[async_trait::async_trait]
impl Processor for ChunkPipeline {
    const NAME: &'static str = BF_PIPELINE;
    type Value = CheckpointBlob;

    async fn process(&self, checkpoint: &Arc<Checkpoint>) -> anyhow::Result<Vec<CheckpointBlob>> {
        self.0.process(checkpoint).await
    }
}

#[async_trait::async_trait]
impl Handler for ChunkPipeline {
    type Store = ChunkStore;
    type Batch = <BlobPipeline as Handler>::Batch;

    fn batch(
        &self,
        batch: &mut Self::Batch,
        values: &mut std::vec::IntoIter<CheckpointBlob>,
    ) -> BatchStatus {
        self.0.batch(batch, values)
    }

    async fn commit<'a>(
        &self,
        batch: &Self::Batch,
        conn: &mut ChunkConnection,
    ) -> anyhow::Result<usize> {
        self.0.commit(batch, &mut conn.fs).await
    }
}

/// FsStore seen through one chunk's watermark key: `checkpoint_blob_bf` becomes
/// `checkpoint_blob@bf-<lo>`. Pruning is off for chunks, so the pruner calls are refused.
#[derive(Clone)]
struct ChunkStore {
    fs: FsStore,
    key: Arc<str>,
}

struct ChunkConnection {
    fs: FsConnection,
    key: Arc<str>,
}

impl ChunkStore {
    pub fn new(fs: FsStore, lo: u64) -> Self {
        Self {
            fs,
            key: format!("{CHUNK_PREFIX}{lo}").into(),
        }
    }
}

impl ChunkConnection {
    fn key(&self, pipeline_task: &str) -> anyhow::Result<Arc<str>> {
        anyhow::ensure!(
            pipeline_task == BF_PIPELINE,
            "chunk store serves only {BF_PIPELINE}, not {pipeline_task}"
        );
        Ok(self.key.clone())
    }
}

#[async_trait::async_trait]
impl Store for ChunkStore {
    type Connection<'c> = ChunkConnection;

    async fn connect<'c>(&'c self) -> anyhow::Result<ChunkConnection> {
        Ok(ChunkConnection {
            fs: self.fs.connect().await?,
            key: self.key.clone(),
        })
    }
}

#[async_trait::async_trait]
impl ConcurrentStore for ChunkStore {
    type ConcurrentConnection<'c> = ChunkConnection;
}

#[async_trait::async_trait]
impl Connection for ChunkConnection {
    async fn init_watermark(
        &mut self,
        pipeline_task: &str,
        checkpoint_hi_inclusive: Option<u64>,
    ) -> anyhow::Result<Option<InitWatermark>> {
        let key = self.key(pipeline_task)?;
        self.fs.init_watermark(&key, checkpoint_hi_inclusive).await
    }

    async fn accepts_chain_id(
        &mut self,
        pipeline_task: &str,
        chain_id: [u8; 32],
    ) -> anyhow::Result<bool> {
        let key = self.key(pipeline_task)?;
        self.fs.accepts_chain_id(&key, chain_id).await
    }

    async fn committer_watermark(
        &mut self,
        pipeline_task: &str,
    ) -> anyhow::Result<Option<CommitterWatermark>> {
        let key = self.key(pipeline_task)?;
        self.fs.committer_watermark(&key).await
    }

    async fn set_committer_watermark(
        &mut self,
        pipeline_task: &str,
        watermark: CommitterWatermark,
    ) -> anyhow::Result<bool> {
        let key = self.key(pipeline_task)?;
        self.fs.set_committer_watermark(&key, watermark).await
    }
}

#[async_trait::async_trait]
impl ConcurrentConnection for ChunkConnection {
    async fn reader_watermark(
        &mut self,
        pipeline: &str,
    ) -> anyhow::Result<Option<ReaderWatermark>> {
        let key = self.key(pipeline)?;
        self.fs.reader_watermark(&key).await
    }

    async fn pruner_watermark(
        &mut self,
        pipeline: &'static str,
        _delay: std::time::Duration,
    ) -> anyhow::Result<Option<PrunerWatermark>> {
        bail!("no pruning on backfill chunks ({pipeline})")
    }

    async fn set_reader_watermark(
        &mut self,
        pipeline: &'static str,
        _reader_lo: u64,
    ) -> anyhow::Result<bool> {
        bail!("no pruning on backfill chunks ({pipeline})")
    }

    async fn set_pruner_watermark(
        &mut self,
        pipeline: &'static str,
        _pruner_hi: u64,
    ) -> anyhow::Result<bool> {
        bail!("no pruning on backfill chunks ({pipeline})")
    }
}
