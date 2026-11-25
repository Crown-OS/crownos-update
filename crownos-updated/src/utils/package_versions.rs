use std::{collections::BTreeMap, path::Path};

use tokio::process::Command;
use update_manifest::{PackageName, restart_needed_by};

use crate::process::capture;

/// Package name to installed version, for the packages whose update can need a restart.
pub type RestartRelevantVersions = BTreeMap<PackageName, String>;

pub async fn restart_relevant_versions(pacman: &Path) -> anyhow::Result<RestartRelevantVersions> {
    let listing = capture(Command::new(pacman).arg("-Q")).await?;
    Ok(parse_restart_relevant(&listing))
}

/// The packages in `after` that are new or have another version than in `before`.
pub fn changed_packages<'a>(
    before: &RestartRelevantVersions,
    after: &'a RestartRelevantVersions,
) -> impl Iterator<Item = &'a PackageName> {
    after
        .iter()
        .filter(|(name, version)| before.get(*name) != Some(*version))
        .map(|(name, _)| name)
}

fn parse_restart_relevant(listing: &str) -> RestartRelevantVersions {
    listing
        .lines()
        .filter_map(|line| {
            let (name, version) = line.split_once(char::is_whitespace)?;
            let name = PackageName::try_from(name).ok()?;
            restart_needed_by(&name)?;
            Some((name, version.trim().to_owned()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_only_packages_that_can_need_a_restart() {
        let versions = parse_restart_relevant(
            "crownbar 1.0-1\nglibc 2.40-1\nnvidia-utils 570.1-2\nbroken-line\n mesa 25-1\n",
        );
        let names: Vec<&str> = versions.keys().map(PackageName::as_str).collect();
        assert_eq!(names, ["glibc", "nvidia-utils"]);
        assert_eq!(versions.values().next().map(String::as_str), Some("2.40-1"));
    }

    #[test]
    fn a_new_version_or_a_new_package_is_a_change() {
        let before = parse_restart_relevant("glibc 2.40-1\nsystemd 257-1\n");
        let after = parse_restart_relevant("glibc 2.41-1\nsystemd 257-1\nnvidia-utils 570-1\n");
        let changed: Vec<&str> = changed_packages(&before, &after)
            .map(PackageName::as_str)
            .collect();
        assert_eq!(changed, ["glibc", "nvidia-utils"]);
    }
}
