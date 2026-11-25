use update_manifest::{PackageName, RestartNeed, restart_need};

use super::{Engine, pacman::Transaction};
use crate::process::capture;

impl Engine {
    /// The restart that the downloaded update needs, from the packages pacman
    /// would install. A preview that fails is not a failed download: the
    /// check after the install still finds the restart, and an earlier
    /// result for the same release (`previous`) stays.
    pub(super) async fn preview_restart_need(
        &self,
        new_packages: &[PackageName],
        previous: Option<RestartNeed>,
    ) -> Option<RestartNeed> {
        match self.previewed_packages(new_packages).await {
            Ok(packages) => restart_need(&packages),
            Err(error) => {
                tracing::warn!("cannot preview the update: {error:#}");
                previous
            }
        }
    }

    async fn previewed_packages(
        &self,
        new_packages: &[PackageName],
    ) -> anyhow::Result<Vec<PackageName>> {
        let mut command = self
            .pacman_command(Transaction::Preview, new_packages)
            .await?;
        let listing = capture(command.env("LC_ALL", "C")).await?;
        Ok(package_names(&listing))
    }
}

/// pacman can print notes beside the names; only a valid name is kept.
fn package_names(listing: &str) -> Vec<PackageName> {
    listing
        .lines()
        .filter_map(|line| PackageName::try_from(line.trim()).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_lines_that_are_package_names_are_kept() {
        let names = package_names("linux-cachyos\n:: Synchronizing\nwarning: x y\n  mesa  \n\n");
        let names: Vec<&str> = names.iter().map(PackageName::as_str).collect();
        assert_eq!(names, ["linux-cachyos", "mesa"]);
    }
}
