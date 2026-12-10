//! Chunked backfill of [floor, L0 - 1] behind `suix backfill` (Unit 3a). Seam from Unit 1c: stub.

use std::path::Path;
use std::process::ExitCode;

use crate::not_built_yet;

/// See `read::run` for `config`.
pub async fn run(_config: Option<&Path>) -> anyhow::Result<ExitCode> {
    Ok(not_built_yet("backfill"))
}
