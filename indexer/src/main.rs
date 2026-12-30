//! suix CLI. Every subcommand from the plan exists; ones built in later units exit 2.

use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use clap::Subcommand;
use suix::config::Config;
use suix::coverage;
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
    Dash,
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
    // Every return writes the exit record (no-op when live/backfill already wrote theirs).
    if let Some(status) = status::current() {
        status.finish(&match &result {
            Ok(_) => "stopped".to_string(),
            Err(e) => status::error_reason(e),
        });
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
        Cmd::Dash => {
            eprintln!("suix dash: not built yet (monitoring-dashboard plan unit server)");
            Ok(ExitCode::from(2))
        }
    }
}
