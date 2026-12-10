//! Re-fetch a chunk and compare bytes behind `suix verify-chunk` (Unit 3b). Seam from Unit 1c: stub.

use std::path::Path;
use std::process::ExitCode;

use crate::not_built_yet;

/// See `read::run` for `config`.
pub async fn run(_config: Option<&Path>, _lo: u64, _hi: u64) -> anyhow::Result<ExitCode> {
    Ok(not_built_yet("verify-chunk"))
}
