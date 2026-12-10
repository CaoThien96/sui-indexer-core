//! Offline decode and digest-chain check behind `suix read` (Unit 2). Seam from Unit 1c: stub.

use std::path::Path;
use std::process::ExitCode;

use crate::not_built_yet;

/// `config` is the `--config` path as given on the CLI (None = default search), unresolved, so
/// a stub never fails on a missing config; the unit that builds this command loads it.
pub async fn run(_config: Option<&Path>, _lo: u64, _hi: u64) -> anyhow::Result<ExitCode> {
    Ok(not_built_yet("read"))
}
