//! `suix live` (spec Flow 1): an untasked framework Indexer on FsStore with one concurrent
//! pipeline (copy of the stock blob mask). Streaming = full node (D8); ingestion and gap fill = archive.
//! First start records L0 = full node tip in `_suix/state.json`; later starts resume from the
//! committed watermark. Stops cleanly when free space drops below `live_min_free_bytes`.
//!
//! Archive fetches (ingestion and gap fill) go through [`archive_client`]: one [`Throttle`] per
//! process that follows control.toml (plan.md Unit 4w). Backfill and verify-chunk build theirs the
//! same way. The framework's own ingest concurrency is fixed at max_streams_cap, so the throttle
//! alone decides how many fetches run.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
use std::time::Duration;

use anyhow::Context as _;
use sui_indexer_alt_framework::Indexer;
use sui_indexer_alt_framework::IndexerArgs;
use sui_indexer_alt_framework::ingestion::ArcStreamingClient;
use sui_indexer_alt_framework::ingestion::IngestConcurrencyConfig;
use sui_indexer_alt_framework::ingestion::IngestionConfig;
use sui_indexer_alt_framework::ingestion::ingestion_client::IngestionClient;
use sui_indexer_alt_framework::ingestion::ingestion_client::IngestionClientTrait;
use sui_indexer_alt_framework::ingestion::streaming_client::GrpcStreamingClient;
use sui_indexer_alt_framework::metrics::IngestionMetrics;
use sui_indexer_alt_framework::pipeline::concurrent::ConcurrentConfig;
use sui_indexer_alt_framework::service::Error as ServiceError;
use sui_indexer_alt_framework::service::Service;
use sui_rpc::proto::sui::rpc::v2::GetServiceInfoRequest;
use tokio::sync::watch;
use tracing::error;
use tracing::info;
use tracing::warn;

use crate::blob::BlobPipeline;
use crate::config::Config;
use crate::control;
use crate::control::Control;
use crate::store::FsStore;
use crate::store::State;
use crate::throttle::Throttle;
use crate::throttle::Throttled;

const LIVE_BYTES: &str = "live_bytes";
const LIVE_BYTES_EVERY: Duration = Duration::from_secs(60);
const DISK_CHECK_EVERY: Duration = Duration::from_secs(10);
/// Largest archive answer accepted; the framework's own limit (MAX_GRPC_MESSAGE_SIZE_BYTES is
/// crate-private there).
const MAX_GRPC_MESSAGE_BYTES: usize = 128 * 1024 * 1024;

/// Framework ingestion settings for live and backfill: ingest concurrency fixed at max_streams_cap,
/// so the framework never holds back a fetch the [`Throttle`] would allow.
pub fn ingestion_config(cfg: &Config) -> IngestionConfig {
    IngestionConfig {
        ingest_concurrency: IngestConcurrencyConfig::Fixed {
            value: cfg.max_streams_cap,
        },
        ..Default::default()
    }
}

/// The archive client for live, backfill and verify-chunk: `sui_rpc::Client` on archive_url behind
/// a [`Throttle`] (max_streams_cap, start_streams) that follows control.toml at control_path.
/// Call once per process: every clone of the client shares the one stream budget.
pub fn archive_client(
    cfg: &Config,
    metrics: Arc<IngestionMetrics>,
) -> anyhow::Result<(IngestionClient, Arc<Throttle>)> {
    let inner = sui_rpc::Client::new(cfg.archive_url.as_str())
        .context("archive_url")?
        .with_max_decoding_message_size(MAX_GRPC_MESSAGE_BYTES);
    let control = control::watch(cfg.control_path.clone(), control::POLL_INTERVAL);
    Ok(throttled_client(
        inner,
        cfg.max_streams_cap,
        cfg.start_streams,
        control,
        metrics,
    ))
}

/// `inner` behind a new [`Throttle`] that follows `control`, as a framework client. With
/// `--features fault` the fault layer sits under the throttle, so injected 429s reach it.
pub fn throttled_client<C: IngestionClientTrait + 'static>(
    inner: C,
    cap: usize,
    start: usize,
    control: watch::Receiver<Control>,
    metrics: Arc<IngestionMetrics>,
) -> (IngestionClient, Arc<Throttle>) {
    #[cfg(feature = "fault")]
    let inner = {
        let fault = crate::fault::Fault::new();
        fault.follow(control.clone());
        crate::fault::FaultClient::new(inner, fault)
    };
    let throttle = Throttle::new(cap, start);
    throttle.follow(control);
    let client =
        IngestionClient::from_trait(Arc::new(Throttled::new(inner, throttle.clone())), metrics);
    (client, throttle)
}

pub async fn run(cfg: &Config) -> anyhow::Result<()> {
    let store = FsStore::open(&cfg.store_dir)?;
    let state = match store.read_state()? {
        Some(s) => s,
        None => {
            let s = first_start_state(cfg).await?;
            store.write_state(&s)?;
            info!(l0 = s.l0, chain_id = %s.chain_id, "first start: L0 recorded");
            s
        }
    };
    info!(l0 = state.l0, store_dir = %cfg.store_dir.display(), "suix live starting");

    let bytes = Arc::new(AtomicU64::new(live_bytes_at_start(&store, state.l0)?));
    let ingestion_config = ingestion_config(cfg);
    let registry = prometheus::Registry::new();
    let (archive, _throttle) = archive_client(cfg, IngestionMetrics::new(None, &registry))?;
    let streaming: ArcStreamingClient = Arc::new(GrpcStreamingClient::new(
        cfg.fullnode_url.parse().context("fullnode_url")?,
        ingestion_config.streaming_connection_timeout(),
        ingestion_config.streaming_statement_timeout(),
    ));
    // No separate gap-fill client: gaps before a new stream are filled by the throttled archive
    // client (spec Flow 1).
    let mut indexer = Indexer::with_ingestion_clients(
        store.clone(),
        IndexerArgs {
            first_checkpoint: Some(state.l0),
            ..Default::default()
        },
        archive,
        Some(streaming),
        None,
        ingestion_config,
        None,
        &registry,
    )
    .await?;
    indexer
        .concurrent_pipeline(
            BlobPipeline::new(bytes.clone()),
            ConcurrentConfig::default(),
        )
        .await?;

    let disk_stop = Arc::new(AtomicBool::new(false));
    let aux = Service::new()
        .spawn_aborting(save_bytes_loop(store.clone(), bytes.clone()))
        .spawn_aborting(disk_watchdog(
            cfg.store_dir.clone(),
            cfg.live_min_free_bytes,
            disk_stop.clone(),
        ));
    let result = indexer.run().await?.attach(aux).main().await;

    store.write_counter(LIVE_BYTES, bytes.load(Ordering::Relaxed))?;
    if disk_stop.load(Ordering::SeqCst) {
        info!("live stopped: disk");
        return Ok(());
    }
    match result {
        Ok(()) | Err(ServiceError::Terminated) => {
            info!("live stopped");
            Ok(())
        }
        Err(ServiceError::Aborted) => anyhow::bail!("live aborted (grace period elapsed)"),
        Err(ServiceError::Task(e)) => Err(e.context("live task failed")),
    }
}

/// Live's byte counter at start, recounted from the blobs live owns ([L0, ∞)) and persisted, so
/// increments lost to a SIGKILL between 60 s persists are not lost from the count.
pub fn live_bytes_at_start(store: &FsStore, l0: u64) -> anyhow::Result<u64> {
    let bytes = store.blob_bytes_from(l0)?;
    store.write_counter(LIVE_BYTES, bytes)?;
    Ok(bytes)
}

async fn first_start_state(cfg: &Config) -> anyhow::Result<State> {
    let mut client = sui_rpc::Client::new(cfg.fullnode_url.as_str())?;
    let info = client
        .ledger_client()
        .get_service_info(GetServiceInfoRequest::default())
        .await
        .context("full node GetServiceInfo")?
        .into_inner();
    Ok(State {
        chain_id: info.chain_id.context("service info has no chain_id")?,
        l0: info
            .checkpoint_height
            .context("service info has no checkpoint_height")?,
        floor: None,
        floor_time: cfg.floor_time.clone(),
    })
}

async fn save_bytes_loop(store: FsStore, bytes: Arc<AtomicU64>) -> anyhow::Result<()> {
    loop {
        tokio::time::sleep(LIVE_BYTES_EVERY).await;
        if let Err(e) = store.write_counter(LIVE_BYTES, bytes.load(Ordering::Relaxed)) {
            warn!("write live_bytes: {e:#}");
        }
    }
}

async fn disk_watchdog(
    dir: std::path::PathBuf,
    min_free: u64,
    stop: Arc<AtomicBool>,
) -> anyhow::Result<()> {
    loop {
        match free_bytes(&dir) {
            Ok(free) if free < min_free => {
                error!(free, min_free, "free space below live_min_free_bytes");
                stop.store(true, Ordering::SeqCst);
                anyhow::bail!("live stopped: disk");
            }
            Ok(_) => {}
            Err(e) => warn!("free space check: {e:#}"),
        }
        tokio::time::sleep(DISK_CHECK_EVERY).await;
    }
}

/// Bytes available to unprivileged users on the volume holding `dir`.
pub fn free_bytes(dir: &Path) -> anyhow::Result<u64> {
    use std::os::unix::ffi::OsStrExt as _;
    let c = std::ffi::CString::new(dir.as_os_str().as_bytes())?;
    let mut s = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: c is a valid NUL-terminated path and s points to writable statvfs storage.
    let rc = unsafe { libc::statvfs(c.as_ptr(), s.as_mut_ptr()) };
    if rc != 0 {
        return Err(std::io::Error::last_os_error()).context("statvfs");
    }
    // SAFETY: statvfs returned 0, so s is initialized.
    let s = unsafe { s.assume_init() };
    #[allow(clippy::unnecessary_cast)]
    Ok(s.f_bavail as u64 * s.f_frsize as u64)
}
