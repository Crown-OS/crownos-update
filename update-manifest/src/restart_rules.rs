use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::{PackageName, RestartKind};

const KERNEL_EXTRAS: [&str; 3] = ["-headers", "-dbg", "-docs"];
const REBOOT_KERNELS: [&str; 5] = [
    "linux",
    "linux-lts",
    "linux-zen",
    "linux-aarch64",
    "linux-aurora",
];
const SOFT_REBOOT_PACKAGES: [&str; 7] = [
    "glibc",
    "systemd",
    "systemd-libs",
    "dbus",
    "dbus-broker",
    "dbus-broker-units",
    "crownos-update",
];

/// The restart that an update needs because of the packages it changes, with
/// the packages that cause it.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct RestartNeed {
    pub kind: RestartKind,
    pub packages: Vec<PackageName>,
}

/// The restart that a new version of `package` needs. The running kernel and
/// its drivers cannot change without a reboot; the libraries and services
/// that every process uses need a soft reboot.
#[must_use]
pub fn restart_needed_by(package: &PackageName) -> Option<RestartKind> {
    let name = package.as_str();
    if name.starts_with("linux-firmware") {
        return None;
    }
    let is_kernel_extra = KERNEL_EXTRAS.iter().any(|suffix| name.ends_with(suffix));
    if name.starts_with("linux-cachyos") && is_kernel_extra {
        return None;
    }
    let is_kernel = name.starts_with("linux-cachyos") || REBOOT_KERNELS.contains(&name);
    let is_nvidia_driver = name.starts_with("nvidia") || name.contains("-nvidia");
    if is_kernel || is_nvidia_driver {
        return Some(RestartKind::Reboot);
    }
    SOFT_REBOOT_PACKAGES
        .contains(&name)
        .then_some(RestartKind::SoftReboot)
}

/// The largest restart that any of `names` needs, with the packages that need it.
pub fn restart_need<'a>(names: impl IntoIterator<Item = &'a PackageName>) -> Option<RestartNeed> {
    let needs: Vec<(RestartKind, &PackageName)> = names
        .into_iter()
        .filter_map(|name| restart_needed_by(name).map(|kind| (kind, name)))
        .collect();
    let kind = needs.iter().map(|(kind, _)| *kind).max()?;
    let packages: BTreeSet<&PackageName> = needs
        .iter()
        .filter(|(needed, _)| *needed == kind)
        .map(|(_, name)| *name)
        .collect();
    Some(RestartNeed {
        kind,
        packages: packages.into_iter().cloned().collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn package(name: &str) -> Result<PackageName, crate::PackageNameError> {
        PackageName::try_from(name)
    }

    #[test]
    fn each_package_needs_the_restart_of_its_table_row() -> Result<(), crate::PackageNameError> {
        use RestartKind::{Reboot, SoftReboot};
        let table = [
            ("linux-cachyos", Some(Reboot)),
            ("linux-cachyos-lts", Some(Reboot)),
            ("linux-cachyos-nvidia-open", Some(Reboot)),
            ("linux-cachyos-headers", None),
            ("linux-cachyos-lts-dbg", None),
            ("linux-cachyos-docs", None),
            ("linux-cachyos-nvidia-headers", None),
            ("linux", Some(Reboot)),
            ("linux-lts", Some(Reboot)),
            ("linux-zen", Some(Reboot)),
            ("linux-aarch64", Some(Reboot)),
            ("linux-aarch64-headers", None),
            ("linux-aurora", Some(Reboot)),
            ("linux-api-headers", None),
            ("linux-firmware", None),
            ("linux-firmware-nvidia", None),
            ("nvidia-utils", Some(Reboot)),
            ("nvidia-open-dkms", Some(Reboot)),
            ("lib32-nvidia-utils", Some(Reboot)),
            ("opencl-nvidia", Some(Reboot)),
            ("glibc", Some(SoftReboot)),
            ("systemd", Some(SoftReboot)),
            ("systemd-libs", Some(SoftReboot)),
            ("systemd-sysvcompat", None),
            ("dbus", Some(SoftReboot)),
            ("dbus-broker", Some(SoftReboot)),
            ("dbus-broker-units", Some(SoftReboot)),
            ("dbus-python", None),
            ("crownos-update", Some(SoftReboot)),
            ("crownos-updated", None),
            ("amd-ucode", None),
            ("intel-ucode", None),
            ("mesa", None),
            ("vulkan-radeon", None),
            ("crownbar", None),
        ];
        for (name, expected) in table {
            assert_eq!(restart_needed_by(&package(name)?), expected, "{name}");
        }
        Ok(())
    }

    #[test]
    fn the_largest_restart_wins_and_names_its_packages() -> Result<(), crate::PackageNameError> {
        let names = ["mesa", "glibc", "nvidia-utils", "linux", "nvidia-utils"]
            .map(package)
            .into_iter()
            .collect::<Result<Vec<_>, _>>()?;
        let need = restart_need(&names).map(|need| {
            (
                need.kind,
                need.packages
                    .iter()
                    .map(PackageName::as_str)
                    .collect::<Vec<_>>()
                    .join(","),
            )
        });
        assert_eq!(
            need,
            Some((RestartKind::Reboot, "linux,nvidia-utils".to_owned()))
        );
        let harmless = [package("mesa")?, package("amd-ucode")?];
        assert_eq!(restart_need(&harmless), None);
        assert_eq!(restart_need([]), None);
        Ok(())
    }
}
