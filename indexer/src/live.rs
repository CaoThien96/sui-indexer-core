//! `suix live` (spec Flow 1): an untasked framework Indexer on FsStore with one concurrent
//! pipeline (copy of the stock blob mask). Streaming = full node (D8); ingestion and gap fill = archive.
//! First start records L0 = full node tip in `_suix/state.json`; later starts resume from the
//! committed watermark. Keeps committing past `backfill_max_bytes`; stops cleanly (watermark
//! committed, exit 0, log `live stopped: disk`) at `store_max_bytes` or when free space drops below
//! `live_min_free_bytes` (plan.md Unit 5, [`cap`]). Nothing is deleted.
//!
//! Archive fetches (ingestion and gap fill) go through [`archive_client`]: one [`Throttle`] per
//! process that follows control.toml (plan.md Unit 4w). Backfill and verify-chunk build theirs the
//! same way. The framework's own ingest concurrency is fixed at max_streams_cap, so the throttle
//! alone decides how many fetches run.

use std::sync::Arc;
use std::sync::OnceLock;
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
use crate::cap;
use crate::cap::DiskCheck;
use crate::cap::Limits;
use crate::cap::Stop;
use crate::config::Config;
use crate::control;
use crate::control::Control;
use crate::status;
use crate::status::Role;
use crate::status::Status;
use crate::store::FsStore;
use crate::store::State;
use crate::throttle::Throttle;
use crate::throttle::Throttled;

const LIVE_BYTES: &str = "live_bytes";
const LIVE_BYTES_EVERY: Duration = Duration::from_secs(60);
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
/// Call once per process: every clone of the client shares the one stream budget. Also returns
/// the archive response body byte counter ([`status::ByteCount`] on the client).
pub fn archive_client(
    cfg: &Config,
    metrics: Arc<IngestionMetrics>,
) -> anyhow::Result<(IngestionClient, Arc<Throttle>, Arc<AtomicU64>)> {
    let bytes = Arc::new(AtomicU64::new(0));
    let inner = sui_rpc::Client::new(cfg.archive_url.as_str())
        .context("archive_url")?
        .with_max_decoding_message_size(MAX_GRPC_MESSAGE_BYTES)
        .request_layer(
            tower::ServiceBuilder::new()
                .layer(sui_http::middleware::callback::CallbackLayer::new(
                    crate::status::ByteCount::new(bytes.clone()),
                ))
                .map_request(|r: sui_http::http::Request<_>| r.map(tonic::body::Body::new)),
        );
    let control = control::watch(cfg.control_path.clone(), control::POLL_INTERVAL);
    let (client, throttle) = throttled_client(
        inner,
        cfg.max_streams_cap,
        cfg.start_streams,
        control,
        metrics,
    );
    Ok((client, throttle, bytes))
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

/// How `suix live` ended without an error (both exit 0).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LiveEnd {
    /// Signal or framework end.
    Stopped,
    /// The disk cap stopped it (store_max_bytes or live_min_free_bytes); watermark committed.
    Disk(Stop),
}

pub async fn run(cfg: &Config) -> anyhow::Result<()> {
    let store = FsStore::open(&cfg.store_dir)?;
    // Outside the Service below: a failing status write never stops live (main writes the exit
    // record on an error return).
    let status = status::install(Status::new(&cfg.store_dir, Role::Live));
    let _writer = status.spawn(status::WRITE_EVERY);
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

    let ingestion_config = ingestion_config(cfg);
    let registry = prometheus::Registry::new();
    let (archive, throttle, bytes) = archive_client(cfg, IngestionMetrics::new(None, &registry))?;
    status.set_archive(throttle, bytes);
    let streaming: ArcStreamingClient = Arc::new(GrpcStreamingClient::new(
        cfg.fullnode_url.parse().context("fullnode_url")?,
        ingestion_config.streaming_connection_timeout(),
        ingestion_config.streaming_statement_timeout(),
    ));
    match run_with(
        cfg,
        store,
        state.l0,
        archive,
        Some(streaming),
        DiskCheck::statvfs(),
    )
    .await?
    {
        LiveEnd::Disk(stop) => {
            info!(%stop, "live stopped: disk");
            status.finish(&format!("disk: {stop}"));
        }
        LiveEnd::Stopped => {
            info!("live stopped");
            status.finish("stopped");
        }
    }
    Ok(())
}

/// The live pipeline from `l0` on `store` with the given clients, until a signal or the disk cap
/// (re-checked every `disk.every` against [`Limits::live`]). No separate gap-fill client: gaps
/// before a new stream are filled by the archive client (spec Flow 1).
pub async fn run_with(
    cfg: &Config,
    store: FsStore,
    l0: u64,
    archive: IngestionClient,
    streaming: Option<ArcStreamingClient>,
    disk: DiskCheck,
) -> anyhow::Result<LiveEnd> {
    let bytes = Arc::new(AtomicU64::new(live_bytes_at_start(&store, l0)?));
    if let Some(status) = status::current() {
        status.set_live_bytes(bytes.clone());
    }
    let at_start = cap::tracked(&store, l0, bytes.load(Ordering::Relaxed))?;
    info!(
        chunks = at_start.chunks,
        live = at_start.live,
        partial = at_start.partial,
        total = at_start.total(),
        store_max_bytes = cfg.store_max_bytes,
        "store bytes at start"
    );
    let registry = prometheus::Registry::new();
    let mut indexer = Indexer::with_ingestion_clients(
        store.clone(),
        IndexerArgs {
            first_checkpoint: Some(l0),
            ..Default::default()
        },
        archive,
        streaming,
        None,
        ingestion_config(cfg),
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

    let disk_stop = Arc::new(OnceLock::new());
    let aux = Service::new()
        .spawn_aborting(save_bytes_loop(store.clone(), bytes.clone()))
        .spawn_aborting(disk_watchdog(
            store.clone(),
            l0,
            bytes.clone(),
            Limits::live(cfg),
            disk,
            disk_stop.clone(),
        ));
    let result = indexer.run().await?.attach(aux).main().await;

    store.write_counter(LIVE_BYTES, bytes.load(Ordering::Relaxed))?;
    if let Some(&stop) = disk_stop.get() {
        return Ok(LiveEnd::Disk(stop));
    }
    match result {
        Ok(()) | Err(ServiceError::Terminated) => Ok(LiveEnd::Stopped),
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

/// Fails (which stops live gracefully, committing the watermark) once the live limits say stop.
/// Store bytes = chunks.tsv + live's counter + files of open backfill chunks ([`cap::tracked`]).
async fn disk_watchdog(
    store: FsStore,
    l0: u64,
    live: Arc<AtomicU64>,
    limits: Limits,
    disk: DiskCheck,
    stopped: Arc<OnceLock<Stop>>,
) -> anyhow::Result<()> {
    let dir = store.root().to_path_buf();
    let stop = cap::watch(dir, limits, disk, || {
        Ok(cap::tracked(&store, l0, live.load(Ordering::Relaxed))?.total())
    })
    .await;
    error!(%stop, "disk cap: stopping live");
    let _ = stopped.set(stop);
    anyhow::bail!("live stopped: disk ({stop})")
}
