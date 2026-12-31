//! suix CLI. Every subcommand from the plan exists; ones built in later units exit 2.

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context as _;

use clap::Parser;
use clap::Subcommand;
use suix::cap;
use suix::config::Config;
use suix::coverage;
use suix::dash::alerts::AlertThresholds;
use suix::dash::server;
use suix::dash::snapshot::SamplerConfig;
use suix::dash::snapshot::SystemClock;
use suix::status;
use suix::status::LastErrorLayer;
use suix::status::LastErrors;
use tracing_subscriber::layer::SubscriberExt as _;
use tracing_subscriber::util::SubscriberInitExt as _;

#[derive(Parser, Debug)]
#[command(
    name = "suix",
    about = "Durable raw-checkpoint indexer for Sui mainnet"
)]
struct Cli {
    /// Config file. Default: ./suix.toml, config/suix.toml, then config/suix.example.toml.
    #[arg(long, global = true)]
    config: Option<PathBuf>,

    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand, Debug)]
enum Cmd {
    /// Follow mainnet from L0 onward (full node stream, archive gap fill).
    Live,
    /// Fill [floor, L0 - 1] newest to oldest in chunks (Unit 3).
    Backfill,
    /// Stored and missing ranges, bytes and lag.
    Coverage {
        #[arg(long)]
        json: bool,
        /// Check files on disk (Unit 2).
        #[arg(long)]
        audit: bool,
        /// With --audit: decode and digest-check each file (Unit 2).
        #[arg(long, requires = "audit")]
        decode: bool,
    },
    /// Offline decode and digest chain check (Unit 2).
    Read {
        #[arg(long)]
        lo: u64,
        #[arg(long)]
        hi: u64,
    },
    /// Re-fetch a chunk from the archive and compare bytes (Unit 3).
    VerifyChunk {
        #[arg(long)]
        lo: u64,
        #[arg(long)]
        hi: u64,
    },
    /// Find the first checkpoint at or after floor_time (Unit 3).
    Floor,
    /// Monitoring dashboard on 127.0.0.1 (monitoring-dashboard plan unit server).
    Dash {
        /// Listen address; only 127.0.0.1:<port> is accepted.
        #[arg(long, default_value = suix::dash::server::DEFAULT_LISTEN)]
        listen: String,
        /// History segments directory. Default: ~/.suix-dash/history.
        #[arg(long)]
        history_dir: Option<PathBuf>,
        /// Lag alert fires while lag_s is above this.
        #[arg(long, default_value_t = 60.0)]
        alert_lag_s: f64,
        /// Store alert fires while store_bytes is at or above this % of store_max_bytes.
        #[arg(long, default_value_t = 90.0)]
        alert_store_pct: f64,
        /// Free space alert fires while free bytes are below this.
        #[arg(long, default_value_t = 10_000_000_000)]
        alert_free_bytes: u64,
        /// Full node tip request interval in seconds.
        #[arg(long, default_value_t = 1)]
        tip_every_s: u64,
    },
}

#[tokio::main]
async fn main() -> ExitCode {
    // Same filter and stderr format as before, plus the layer that keeps the last WARN/ERROR for
    // the status file.
    tracing_subscriber::registry()
        .with(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with(tracing_subscriber::fmt::layer().with_writer(std::io::stderr))
        .with(LastErrorLayer::new(LastErrors::global().clone()))
        .init();

    let cli = Cli::parse();
    let result = run(cli).await;
    // An error return writes the exit record.
    if let (Err(e), Some(status)) = (&result, status::current()) {
        status.finish(&status::error_reason(e));
    }
    match result {
        Ok(code) => code,
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::FAILURE
        }
    }
}

async fn run(cli: Cli) -> anyhow::Result<ExitCode> {
    let load = || Config::load(&cli.config.clone().unwrap_or_else(Config::default_path));
    let config = cli.config.as_deref();
    match cli.cmd {
        Cmd::Live => {
            suix::live::run(&load()?).await?;
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Coverage {
            audit: true,
            json,
            decode,
        } => suix::audit::run(config, json, decode).await,
        Cmd::Coverage { json, .. } => {
            let cfg = load()?;
            let mut report = coverage::fast_report(&cfg.store_dir)?;
            coverage::add_fullnode_lag(&mut report, &cfg.fullnode_url).await;
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                coverage::print_text(&report);
            }
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Backfill => suix::backfill::run(config).await,
        Cmd::Read { lo, hi } => suix::read::run(config, lo, hi).await,
        Cmd::VerifyChunk { lo, hi } => suix::verify::run(config, lo, hi).await,
        Cmd::Floor => suix::floor::run(config).await,
        Cmd::Dash {
            listen,
            history_dir,
            alert_lag_s,
            alert_store_pct,
            alert_free_bytes,
            tip_every_s,
        } => {
            // A non-loopback --listen is refused before anything is read (spec D7).
            if let Err(e) = server::check_listen(&listen) {
                eprintln!("error: {e:#}");
                return Ok(ExitCode::from(2));
            }
            let cfg = load()?;
            let history_dir = match history_dir {
                Some(d) => d,
                None => PathBuf::from(
                    std::env::var_os("HOME").context("HOME is not set; pass --history-dir")?,
                )
                .join(".suix-dash")
                .join("history"),
            };
            let dash = server::Dash::start(
                server::DashConfig {
                    listen,
                    history_dir,
                    sampler: SamplerConfig {
                        store_dir: cfg.store_dir,
                        control_path: cfg.control_path,
                        store_max_bytes: cfg.store_max_bytes,
                        backfill_max_bytes: cfg.backfill_max_bytes,
                        alerts: AlertThresholds {
                            lag_s: alert_lag_s,
                            store_pct: alert_store_pct,
                            free_bytes: alert_free_bytes,
                        },
                    },
                    fullnode_url: cfg.fullnode_url,
                    max_streams_cap: cfg.max_streams_cap,
                    tip_every: Duration::from_secs(tip_every_s.max(1)),
                    tick_every: Some(Duration::from_secs(1)),
                },
                Arc::new(SystemClock),
                Arc::new(cap::Statvfs),
            )
            .await?;
            dash.run().await?;
            Ok(ExitCode::SUCCESS)
        }
    }
}
