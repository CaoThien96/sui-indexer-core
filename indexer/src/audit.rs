//! Files-on-disk audit behind `suix coverage --audit [--decode]` (Unit 2). Seam from Unit 1c: stub.

use std::path::Path;
use std::process::ExitCode;

use crate::not_built_yet;

/// See `read::run` for `config`.
pub async fn run(_config: Option<&Path>, _json: bool, _decode: bool) -> anyhow::Result<ExitCode> {
    Ok(not_built_yet("coverage --audit"))
}
