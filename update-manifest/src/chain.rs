//! A stable install steps through every tagged release in order: the next
//! target is the first release after the installed one. A testing install
//! stays on testing and follows the newest testing build.

use crate::{Channel, ChannelPath, Platform, ReleaseManifest, ReleaseVersion, RepositoryLayout};

const CROWNOS_SECTION: &str = "[crownos]";
const SERVER_KEY: &str = "Server";
const ARCHITECTURE_SUFFIX: &str = "/$arch";
const SCHEME_END: &str = "://";

/// The release to install next, from the manifest of
/// [`index_channel`]`(installed_channel)`.
#[must_use]
pub fn next_release<'a>(
    installed: &ReleaseVersion,
    installed_channel: Channel,
    index: &'a ReleaseManifest,
) -> Option<&'a ReleaseVersion> {
    match installed_channel {
        Channel::Testing => (index.version > *installed).then_some(&index.version),
        Channel::Stable | Channel::Release(_) => {
            index.releases.iter().find(|release| *release > installed)
        }
    }
}

#[must_use]
pub fn channel_of(version: &ReleaseVersion) -> Channel {
    if version.is_testing() {
        Channel::Testing
    } else {
        Channel::Release(version.number)
    }
}

/// The moving channel whose manifest lists the releases after `installed`.
#[must_use]
pub fn index_channel(installed: Channel) -> Channel {
    match installed {
        Channel::Release(_) => Channel::Stable,
        moving => moving,
    }
}

/// The channel the `[crownos]` `Server` line of a pacman.conf points at.
pub fn installed_channel(pacman_conf: &str) -> Option<ChannelPath> {
    crownos_server_urls(pacman_conf).find_map(|url| {
        let (base, channel) = split_server_url(url)?;
        Some(layout_of(base).channel(channel.parse().ok()?))
    })
}

/// The first platform of the `[crownos]` `Server` lines that is not
/// `installed`. pacman falls back to every one of these lines, so one line of
/// another platform is enough to install its packages.
pub fn foreign_platform(pacman_conf: &str, installed: Platform) -> Option<Platform> {
    crownos_server_urls(pacman_conf)
        .filter_map(split_server_url)
        .map(|(base, _)| layout_of(base).platform())
        .find(|platform| *platform != installed)
}

/// The `Server` values of the `[crownos]` section, in order.
fn crownos_server_urls(pacman_conf: &str) -> impl Iterator<Item = &str> {
    let mut in_crownos = false;
    pacman_conf.lines().filter_map(move |line| {
        let line = line.trim();
        if line.starts_with('[') {
            in_crownos = line == CROWNOS_SECTION;
            return None;
        }
        in_crownos.then(|| server_value(line)).flatten()
    })
}

/// The value of a `Server = ...` line.
pub fn server_value(line: &str) -> Option<&str> {
    let (key, value) = line.trim().split_once('=')?;
    (key.trim() == SERVER_KEY).then(|| value.trim())
}

/// `https://repo.crownos.org/v0.4.0/$arch` → (`https://repo.crownos.org`, `v0.4.0`).
/// The platform directory, when there is one, stays in the first part.
pub fn split_server_url(url: &str) -> Option<(&str, &str)> {
    url.strip_suffix(ARCHITECTURE_SUFFIX)?.rsplit_once('/')
}

pub fn server_url(base: &str, channel: Channel) -> String {
    format!("{base}/{channel}{ARCHITECTURE_SUFFIX}")
}

/// `https://repo.crownos.org/arm64` names a platform. A host or a mirror
/// directory with another name belongs to a repository of the legacy layout.
fn layout_of(base: &str) -> RepositoryLayout {
    base.rsplit_once('/')
        .filter(|(repository, _)| repository.contains(SCHEME_END))
        .and_then(|(_, directory)| directory.parse().ok())
        .map_or(RepositoryLayout::Legacy, RepositoryLayout::ByPlatform)
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn index(version: &str, releases: &[&str]) -> Result<ReleaseManifest, crate::ManifestError> {
        let releases = releases
            .iter()
            .map(|release| format!("\"{release}\""))
            .collect::<Vec<_>>()
            .join(", ");
        ReleaseManifest::parse(
            format!(
                "version = \"{version}\"\nbuild_id = \"x\"\nchannel = \"stable\"\n\
                 releases = [{releases}]\npackages = []\n"
            )
            .as_bytes(),
        )
    }

    fn next(
        installed: &str,
        channel: &str,
        index: &ReleaseManifest,
    ) -> Result<Option<String>, Box<dyn std::error::Error>> {
        Ok(next_release(&installed.parse()?, channel.parse()?, index).map(ToString::to_string))
    }

    #[test]
    fn a_stable_install_takes_the_first_greater_release() -> TestResult {
        let stable = index("0.4.2", &["0.4.0", "0.4.1", "0.4.2"])?;
        assert_eq!(next("0.4.0", "v0.4.0", &stable)?.as_deref(), Some("0.4.1"));
        assert_eq!(next("0.3.9", "v0.3.9", &stable)?.as_deref(), Some("0.4.0"));
        assert_eq!(next("0.4.1", "stable", &stable)?.as_deref(), Some("0.4.2"));
        assert_eq!(next("0.4.2", "v0.4.2", &stable)?, None);
        Ok(())
    }

    #[test]
    fn a_testing_install_follows_the_newest_testing_build() -> TestResult {
        let testing = index(
            "0.4.1.r2.gabcdef0",
            &["0.4.0", "0.4.1", "0.4.1.r2.gabcdef0"],
        )?;
        assert_eq!(
            next("0.4.0.r3.g1234567", "testing", &testing)?.as_deref(),
            Some("0.4.1.r2.gabcdef0")
        );
        assert_eq!(next("0.4.1.r2.gabcdef0", "testing", &testing)?, None);
        assert_eq!(next("0.4.1.r5.g7654321", "testing", &testing)?, None);
        Ok(())
    }

    #[test]
    fn channels_follow_the_version_kind() -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(channel_of(&"0.4.1".parse()?).to_string(), "v0.4.1");
        assert_eq!(channel_of(&"0.4.1.r2.gabcdef0".parse()?), Channel::Testing);
        assert_eq!(index_channel("v0.4.1".parse()?), Channel::Stable);
        assert_eq!(index_channel(Channel::Testing), Channel::Testing);
        assert_eq!(index_channel(Channel::Stable), Channel::Stable);
        Ok(())
    }

    const CONF: &str = "[options]\nServer = https://elsewhere/v9.9.9/$arch\n\n\
        [core]\nInclude = /etc/pacman.d/mirrorlist\n\n\
        [crownos]\nSigLevel = Required\n  Server  =  https://repo.crownos.org/v0.4.0/$arch  \n";

    #[test]
    fn reads_only_the_crownos_server_line() -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(
            installed_channel(CONF),
            Some(RepositoryLayout::Legacy.channel("v0.4.0".parse()?))
        );
        let testing = CONF.replace("v0.4.0", "testing");
        assert_eq!(
            installed_channel(&testing).map(|path| path.channel),
            Some(Channel::Testing)
        );
        assert_eq!(installed_channel("[core]\nServer = x/v0.4.0/$arch\n"), None);
        assert_eq!(installed_channel(&CONF.replace("/$arch", "")), None);
        Ok(())
    }

    #[test]
    fn a_fallback_mirror_cannot_override_the_first_valid_channel() {
        let mirrors = "[crownos]\r\n\
            # Server = https://old.example/testing/$arch\r\n\
            Server = https://mirror.example/current/$arch\r\n\
            Server = https://mirror.example/stable/$arch\r\n\
            Server = https://backup.example/testing/$arch\r\n\
            [extra]\r\nServer = https://elsewhere.example/testing/$arch\r\n";
        assert_eq!(
            installed_channel(mirrors).map(|path| path.channel),
            Some(Channel::Stable)
        );
        assert_eq!(
            installed_channel(&mirrors.replace("[crownos]", "[core]")),
            None
        );
    }

    #[test]
    fn server_urls_round_trip() -> TestResult {
        for (url, base, layout) in [
            (
                "https://repo.crownos.org/v0.4.0/$arch",
                "https://repo.crownos.org",
                RepositoryLayout::Legacy,
            ),
            (
                "https://repo.crownos.org/snapdragon/v0.7.0/$arch",
                "https://repo.crownos.org/snapdragon",
                RepositoryLayout::ByPlatform(Platform::Snapdragon),
            ),
            (
                "https://mirror.example/crownos/mac-intel/testing/$arch",
                "https://mirror.example/crownos/mac-intel",
                RepositoryLayout::ByPlatform(Platform::MacIntel),
            ),
            (
                "https://mirror.example/crownos/stable/$arch",
                "https://mirror.example/crownos",
                RepositoryLayout::Legacy,
            ),
            (
                "http://arm64/stable/$arch",
                "http://arm64",
                RepositoryLayout::Legacy,
            ),
        ] {
            let (found, channel) = split_server_url(url).ok_or("no channel")?;
            assert_eq!(found, base);
            assert_eq!(layout_of(found), layout, "{url}");
            assert_eq!(server_url(found, channel.parse()?), url);
        }
        let swapped = "[crownos]\nServer = https://repo.crownos.org/stable/arm64/$arch\n";
        assert_eq!(installed_channel(swapped), None);
        Ok(())
    }

    #[test]
    fn every_mirror_must_be_of_the_installed_platform() {
        let conf = "[crownos]\nServer = https://repo.crownos.org/arm64/stable/$arch\n\
            Server = https://mirror.example/packages\n\
            Server = https://mirror.example/snapdragon/current/$arch\n\
            [core]\nServer = https://mirror.example/stable/$arch\n";
        assert_eq!(
            foreign_platform(conf, Platform::Arm64),
            Some(Platform::Snapdragon)
        );
        let own = conf.replace("snapdragon", "arm64");
        assert_eq!(foreign_platform(&own, Platform::Arm64), None);
        assert_eq!(foreign_platform(CONF, Platform::X86_64), None);
        assert_eq!(
            foreign_platform(CONF, Platform::MacIntel),
            Some(Platform::X86_64)
        );
    }
}
