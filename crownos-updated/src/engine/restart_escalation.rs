use tokio::fs;
use update_manifest::{RestartKind, restart_need};

use super::{Engine, persisted::InProgressUpdate};
use crate::utils::package_versions::{
    RestartRelevantVersions, changed_packages, restart_relevant_versions,
};

impl Engine {
    /// `None` when the query fails: the update then relies on the preview and
    /// the kernel check.
    pub(super) async fn read_restart_relevant_versions(&self) -> Option<RestartRelevantVersions> {
        restart_relevant_versions(&self.paths.tools.pacman)
            .await
            .inspect_err(|error| tracing::warn!("cannot read the package versions: {error:#}"))
            .ok()
    }

    /// What the installed packages show: the restart of the update, raised to
    /// the restart that the changed packages need, and to a reboot when the
    /// modules of the running kernel are gone. The restart never gets smaller.
    pub(super) async fn restart_found_after_install(
        &self,
        update: &InProgressUpdate,
    ) -> RestartKind {
        let mut restart = update.restart;
        if let Some(before) = &update.watched_versions
            && let Some(after) = self.read_restart_relevant_versions().await
        {
            let changed = restart_need(changed_packages(before, &after));
            restart = restart.max(changed.map_or(restart, |need| need.kind));
        }
        if self.running_kernel_modules_are_gone().await {
            restart = RestartKind::Reboot;
        }
        restart
    }

    /// An installed kernel package removes the modules of the kernel that is
    /// running, whatever its name is.
    async fn running_kernel_modules_are_gone(&self) -> bool {
        let release = match fs::read_to_string(&self.paths.kernel_release).await {
            Ok(release) => release,
            Err(error) => {
                tracing::warn!("cannot read the running kernel release: {error}");
                return false;
            }
        };
        let release = release.trim();
        if release.is_empty() || release.contains('/') {
            return false;
        }
        let modules = self.paths.modules_directory.join(release);
        matches!(fs::try_exists(modules).await, Ok(false))
    }
}
