use anyhow::bail;
use tokio::fs;
use update_manifest::{Platform, ReleaseVersion};
use update_proto::SnapperNumber;

use super::{esp_kernel, refind, systemd_boot};
use crate::paths::Paths;

/// The boot loader whose menu holds the rollback entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BootLoader {
    Refind,
    SystemdBoot,
}

impl BootLoader {
    /// Aurora owns the boot chain of Apple silicon and gives CrownOS no
    /// rollback entry, so that platform has no loader to use here.
    pub fn of(platform: Platform) -> anyhow::Result<Self> {
        match platform {
            Platform::X86_64 | Platform::MacIntel => Ok(Self::Refind),
            Platform::Arm64 | Platform::Snapdragon => Ok(Self::SystemdBoot),
            Platform::AppleSilicon => bail!(
                "Aurora starts this Mac, and CrownOS cannot add a way back to its boot menu yet. \
                 The update was not installed"
            ),
        }
    }

    /// Fails when this computer could not boot a rollback. An x86_64 system
    /// finds a missing rEFInd when it writes the entry; an Intel Mac must not
    /// get as far as a snapshot, because macOS shares its disk.
    pub async fn require_ready(self, paths: &Paths, platform: Platform) -> anyhow::Result<()> {
        match self {
            Self::SystemdBoot => systemd_boot::require_ready(paths).await,
            Self::Refind if platform == Platform::MacIntel => {
                if !fs::try_exists(&paths.refind_directory)
                    .await
                    .unwrap_or(false)
                {
                    bail!(
                        "{} is missing, so the boot menu cannot offer a way back",
                        paths.refind_directory.display()
                    );
                }
                Ok(())
            }
            Self::Refind => Ok(()),
        }
    }

    /// Copies the current kernel to its rollback place on the ESP.
    pub async fn keep_kernel(self, paths: &Paths) -> anyhow::Result<()> {
        esp_kernel(paths, &["keep"]).await
    }

    /// Fails when the boot menu would start the old kernel after the upgrade.
    /// Only systemd-boot can tell the old image from the new one.
    pub async fn require_new_kernel(self, paths: &Paths) -> anyhow::Result<()> {
        match self {
            Self::Refind => Ok(()),
            Self::SystemdBoot => systemd_boot::require_new_kernel(paths).await,
        }
    }

    pub async fn write_rollback_entry(
        self,
        paths: &Paths,
        from: &ReleaseVersion,
        number: SnapperNumber,
    ) -> anyhow::Result<()> {
        match self {
            Self::Refind => refind::write_entry(paths, from, number).await,
            Self::SystemdBoot => systemd_boot::write_entry(paths, number).await,
        }
    }

    /// Removes the menu entry. A failed `keep` can delete the old kernel
    /// first, and an entry that names it would not boot.
    pub async fn remove_rollback_entry(self, paths: &Paths) -> anyhow::Result<()> {
        match self {
            Self::Refind => refind::remove_entry(paths).await,
            Self::SystemdBoot => systemd_boot::remove_entry(paths).await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_platform_has_its_own_boot_policy() {
        let loader = |platform| BootLoader::of(platform).ok();
        assert_eq!(loader(Platform::X86_64), Some(BootLoader::Refind));
        assert_eq!(loader(Platform::MacIntel), Some(BootLoader::Refind));
        assert_eq!(loader(Platform::Arm64), Some(BootLoader::SystemdBoot));
        assert_eq!(loader(Platform::Snapdragon), Some(BootLoader::SystemdBoot));
        assert_eq!(loader(Platform::AppleSilicon), None);
    }
}
