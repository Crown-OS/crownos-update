//! The rollback entry of systemd-boot on the ARM platforms.
//! `crownos-esp-kernel` owns the files: `crownos-rollback.efi` is a copy of the
//! unified kernel image with its kernel arguments and device trees, and an
//! addon beside it adds `crownos.recover=<N>`.

use anyhow::bail;
use tokio::fs;
use update_proto::SnapperNumber;

use super::esp_kernel;
use crate::{paths::Paths, utils::same_contents::same_contents};

/// An EFI variable starts with four bytes of attributes.
const EFI_VARIABLE_VALUE: usize = 4;

/// Refuses an update that could not be rolled back, before anything changes.
pub(super) async fn require_ready(paths: &Paths) -> anyhow::Result<()> {
    if secure_boot_is_on(paths).await {
        bail!(
            "Secure Boot is on, and the unsigned rollback entry does not work with it. \
             Without a way back, CrownOS does not install the update"
        );
    }
    if !fs::try_exists(&paths.kernel_image).await.unwrap_or(false) {
        bail!(
            "{} is missing, so the boot menu cannot offer a way back",
            paths.kernel_image.display()
        );
    }
    Ok(())
}

pub(super) async fn write_entry(paths: &Paths, number: SnapperNumber) -> anyhow::Result<()> {
    esp_kernel(paths, &["rollback-entry", &number.to_string()]).await
}

pub(super) async fn remove_entry(paths: &Paths) -> anyhow::Result<()> {
    esp_kernel(paths, &["remove-rollback-entry"]).await
}

/// pacman succeeds when its kernel image hook fails, for example because no
/// device tree fits or the ESP is full. Each release changes the image, so an
/// image that still equals the rollback copy is the old one: it would start
/// without its modules. Building it here again fixes it or tells why not.
pub(super) async fn require_new_kernel(paths: &Paths) -> anyhow::Result<()> {
    if same_contents(&paths.kernel_image, &paths.rollback_kernel_image).await {
        esp_kernel(paths, &["install"]).await?;
    }
    Ok(())
}

async fn secure_boot_is_on(paths: &Paths) -> bool {
    fs::read(&paths.secure_boot)
        .await
        .is_ok_and(|variable| variable.get(EFI_VARIABLE_VALUE) == Some(&1))
}
