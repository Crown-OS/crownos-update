//! The way back: a snapper snapshot of the root, the kept kernel and a boot
//! entry that starts them.

mod boot_loader;
mod recovered;
mod refind;
mod snapper;
mod stanza;
mod systemd_boot;

use tokio::process::Command;

pub use boot_loader::BootLoader;
pub use recovered::{RecoveredRoot, recovered_root};
pub use snapper::{
    create_rollback_snapshot, delete_snapshot, prune_rollback_snapshots, release_after_snapshot,
    rollback_snapshot_exists,
};

use crate::{paths::Paths, process::capture};

async fn esp_kernel(paths: &Paths, arguments: &[&str]) -> anyhow::Result<()> {
    capture(Command::new(&paths.tools.esp_kernel).args(arguments)).await?;
    Ok(())
}

/// Deletes the subvolumes that earlier rollbacks replaced. The helper never
/// deletes the running root.
pub async fn prune_replaced_roots(paths: &Paths) -> anyhow::Result<()> {
    capture(Command::new(&paths.tools.replaced_roots).args(["prune", "--keep", "0"])).await?;
    Ok(())
}
