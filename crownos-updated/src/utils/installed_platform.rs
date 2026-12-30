use std::env::consts::ARCH;

use anyhow::Context;
use tokio::task::spawn_blocking;
use update_manifest::{Architecture, Platform};

use crate::paths::Paths;

/// The platform of this system, checked against the architecture of the
/// running kernel. A kernel before Linux 6.1 does not tell its architecture;
/// this program is then native code of it.
pub async fn installed_platform(paths: &Paths) -> anyhow::Result<Platform> {
    let running: Architecture = tokio::fs::read_to_string(&paths.architecture)
        .await
        .map_or_else(|_| ARCH.parse(), |text| text.trim().parse())?;
    let file = paths.platform.clone();
    let platform = spawn_blocking(move || update_manifest::installed_platform(&file, running))
        .await
        .context("the platform check stopped")??;
    Ok(platform)
}
