//! suix.toml (plan.md Files: config.rs). Sizes are decimal bytes (spec "Disk cap").

use std::path::Path;
use std::path::PathBuf;

use anyhow::Context as _;
use serde::Deserialize;

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// Store directory. A leading `~/` means $HOME; a relative path is relative to the config file.
    pub store_dir: PathBuf,
    /// Archive gRPC endpoint (ingestion and gap fill), e.g. https://archive.mainnet.sui.io:443.
    pub archive_url: String,
    /// Full node gRPC endpoint (live stream and tip, D8), e.g. https://fullnode.mainnet.sui.io:443.
    pub fullnode_url: String,
    #[serde(default = "default_floor_time")]
    pub floor_time: String,
    #[serde(default = "default_max_streams_cap")]
    pub max_streams_cap: usize,
    #[serde(default = "default_start_streams")]
    pub start_streams: usize,
    /// Total cap; live stops at it (D9: 50 GB).
    #[serde(default = "default_store_max_bytes")]
    pub store_max_bytes: u64,
    #[serde(default = "default_backfill_max_bytes")]
    pub backfill_max_bytes: u64,
    #[serde(default = "default_min_free_bytes")]
    pub min_free_bytes: u64,
    #[serde(default = "default_live_min_free_bytes")]
    pub live_min_free_bytes: u64,
    /// control.toml path; relative to the config file.
    #[serde(default = "default_control_path")]
    pub control_path: PathBuf,
}

fn default_floor_time() -> String {
    "2024-10-14T00:00:00Z".into()
}
fn default_max_streams_cap() -> usize {
    8
}
fn default_start_streams() -> usize {
    4
}
fn default_store_max_bytes() -> u64 {
    50_000_000_000
}
fn default_backfill_max_bytes() -> u64 {
    47_000_000_000
}
fn default_min_free_bytes() -> u64 {
    7_000_000_000
}
fn default_live_min_free_bytes() -> u64 {
    5_000_000_000
}
fn default_control_path() -> PathBuf {
    PathBuf::from("control.toml")
}

impl Config {
    pub fn load(path: &Path) -> anyhow::Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("read config {}", path.display()))?;
        let mut cfg: Config =
            toml::from_str(&text).with_context(|| format!("parse config {}", path.display()))?;
        let base = path.parent().unwrap_or(Path::new("."));
        cfg.store_dir = resolve(base, &cfg.store_dir);
        cfg.control_path = resolve(base, &cfg.control_path);
        anyhow::ensure!(cfg.max_streams_cap >= 1, "max_streams_cap must be >= 1");
        anyhow::ensure!(
            cfg.backfill_max_bytes <= cfg.store_max_bytes,
            "backfill_max_bytes must be <= store_max_bytes"
        );
        Ok(cfg)
    }

    /// Default config search when --config is not given: ./suix.toml, config/suix.toml,
    /// config/suix.example.toml (first that exists).
    pub fn default_path() -> PathBuf {
        ["suix.toml", "config/suix.toml", "config/suix.example.toml"]
            .iter()
            .map(PathBuf::from)
            .find(|p| p.is_file())
            .unwrap_or_else(|| PathBuf::from("config/suix.toml"))
    }
}

fn resolve(base: &Path, p: &Path) -> PathBuf {
    if let Ok(rest) = p.strip_prefix("~")
        && let Some(home) = std::env::var_os("HOME")
    {
        return PathBuf::from(home).join(rest);
    }
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        base.join(p)
    }
}
