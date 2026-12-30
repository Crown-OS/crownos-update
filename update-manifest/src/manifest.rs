use serde::Deserialize;
use thiserror::Error;

use crate::{
    Architecture, Channel, NotesFileName, PackageName, Platform, ReleaseVersion, RestartKind,
};

const PLATFORM_PACKAGE_PREFIX: &str = "crownos-platform-";

/// The published `manifest.toml`; the `[[package]]` version table is not needed here.
#[derive(Clone, Debug, Deserialize)]
pub struct ReleaseManifest {
    pub version: ReleaseVersion,
    pub build_id: String,
    pub channel: Channel,
    /// A manifest from before the platforms names none and is for x86_64.
    #[serde(default)]
    pub platform: Platform,
    pub architecture: Option<Architecture>,
    #[serde(default)]
    pub restart: RestartKind,
    pub notes: Option<NotesFileName>,
    pub releases: Vec<ReleaseVersion>,
    pub packages: Vec<PackageName>,
    /// Packages of an earlier release that an updated system removes.
    #[serde(default)]
    pub retired: Vec<PackageName>,
}

#[derive(Debug, Error)]
pub enum ManifestError {
    #[error("the manifest is not UTF-8")]
    NotUtf8(#[from] std::str::Utf8Error),
    #[error("the manifest is malformed")]
    Syntax(#[from] toml::de::Error),
    #[error("the manifest lists no releases")]
    EmptyChain,
    #[error("the release list is not in ascending order at {0}")]
    ChainOutOfOrder(ReleaseVersion),
    #[error("the release list ends at {last}, not at the manifest version {version}")]
    ChainEnd {
        last: ReleaseVersion,
        version: ReleaseVersion,
    },
    #[error("the manifest describes {found}, not {expected}")]
    WrongVersion {
        expected: ReleaseVersion,
        found: ReleaseVersion,
    },
    #[error("the release is for {found}, but this system is CrownOS for {expected}")]
    WrongPlatform { expected: Platform, found: Platform },
    #[error("the release for {platform} names the architecture {found}")]
    WrongArchitecture {
        platform: Platform,
        found: Architecture,
    },
    #[error("the release for {platform} installs {package}, which belongs to another platform")]
    ForeignPlatformPackage {
        platform: Platform,
        package: PackageName,
    },
    #[error("the release does not include crownos-platform-{0}")]
    MissingPlatformPackage(Platform),
}

impl ReleaseManifest {
    pub fn parse(bytes: &[u8]) -> Result<Self, ManifestError> {
        Ok(toml::from_str(std::str::from_utf8(bytes)?)?)
    }

    pub fn validate_chain(&self) -> Result<(), ManifestError> {
        if let Some(pair) = self.releases.windows(2).find(|pair| pair[0] >= pair[1]) {
            return Err(ManifestError::ChainOutOfOrder(pair[1].clone()));
        }
        match self.releases.last() {
            None => Err(ManifestError::EmptyChain),
            Some(last) if *last != self.version => Err(ManifestError::ChainEnd {
                last: last.clone(),
                version: self.version.clone(),
            }),
            Some(_) => Ok(()),
        }
    }

    pub fn expect_version(&self, expected: &ReleaseVersion) -> Result<(), ManifestError> {
        if self.version == *expected {
            Ok(())
        } else {
            Err(ManifestError::WrongVersion {
                expected: expected.clone(),
                found: self.version.clone(),
            })
        }
    }

    /// The release fits a system of `expected`: its platform, its architecture
    /// and the platform package that it installs all agree.
    pub fn expect_platform(&self, expected: Platform) -> Result<(), ManifestError> {
        if self.platform != expected {
            return Err(ManifestError::WrongPlatform {
                expected,
                found: self.platform,
            });
        }
        if let Some(found) = self.architecture
            && found != expected.architecture()
        {
            return Err(ManifestError::WrongArchitecture {
                platform: expected,
                found,
            });
        }
        let mut found = false;
        for package in &self.packages {
            let Some(id) = package.as_str().strip_prefix(PLATFORM_PACKAGE_PREFIX) else {
                continue;
            };
            if id != expected.id() {
                return Err(ManifestError::ForeignPlatformPackage {
                    platform: expected,
                    package: package.clone(),
                });
            }
            found = true;
        }
        // Before the split, x86 releases had neither an architecture nor a platform package.
        let legacy = expected == Platform::X86_64 && self.architecture.is_none();
        if !found && !legacy {
            return Err(ManifestError::MissingPlatformPackage(expected));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PUBLISHED: &str = r#"
version = "0.4.2"
build_id = "0a1b2c"
channel = "stable"
restart = "soft-reboot"
notes = "notes.md"
releases = ["0.4.0", "0.4.1", "0.4.2"]
packages = ["crownbar", "crownos-base"]
retired = ["crownos-oldtool"]

[[package]]
name = "crownbar"
version = "0.3.0-1"
"#;

    #[test]
    fn parses_the_published_layout() -> Result<(), Box<dyn std::error::Error>> {
        let manifest = ReleaseManifest::parse(PUBLISHED.as_bytes())?;
        assert_eq!(manifest.version.to_string(), "0.4.2");
        assert_eq!(manifest.channel, Channel::Stable);
        assert_eq!(manifest.restart, RestartKind::SoftReboot);
        assert_eq!(
            manifest.notes.as_ref().map(NotesFileName::as_str),
            Some("notes.md")
        );
        assert_eq!(manifest.packages.len(), 2);
        assert_eq!(
            manifest.retired,
            [PackageName::try_from("crownos-oldtool")?]
        );
        Ok(manifest.validate_chain()?)
    }

    #[test]
    fn a_manifest_without_retired_packages_retires_nothing() -> Result<(), ManifestError> {
        let text = PUBLISHED.replace("retired = [\"crownos-oldtool\"]\n", "");
        let manifest = ReleaseManifest::parse(text.as_bytes())?;
        assert!(manifest.retired.is_empty());
        Ok(())
    }

    #[test]
    fn restart_defaults_to_reboot_and_notes_are_optional() -> Result<(), ManifestError> {
        let text = PUBLISHED
            .replace("restart = \"soft-reboot\"\n", "")
            .replace("notes = \"notes.md\"\n", "");
        let manifest = ReleaseManifest::parse(text.as_bytes())?;
        assert_eq!(manifest.restart, RestartKind::Reboot);
        assert!(manifest.notes.is_none());
        Ok(())
    }

    #[test]
    fn hostile_names_are_rejected() {
        for (from, to) in [
            ("\"crownbar\", ", "\"--overwrite=*\", "),
            ("\"crownos-oldtool\"", "\"-Rdd\""),
            ("\"notes.md\"", "\"../notes.md\""),
        ] {
            let text = PUBLISHED.replace(from, to);
            assert!(ReleaseManifest::parse(text.as_bytes()).is_err(), "{to}");
        }
    }

    #[test]
    fn a_broken_chain_is_refused() -> Result<(), ManifestError> {
        for (chain, broken) in [
            ("[]", "empty"),
            ("[\"0.4.1\", \"0.4.0\", \"0.4.2\"]", "order"),
            ("[\"0.4.0\", \"0.4.0\", \"0.4.2\"]", "duplicate"),
            ("[\"0.4.0\", \"0.4.1\"]", "end"),
        ] {
            let text = PUBLISHED.replace("[\"0.4.0\", \"0.4.1\", \"0.4.2\"]", chain);
            let manifest = ReleaseManifest::parse(text.as_bytes())?;
            assert!(manifest.validate_chain().is_err(), "{broken}");
        }
        Ok(())
    }

    const SNAPDRAGON: &str = r#"
version = "0.7.0"
build_id = "0a1b2c"
channel = "stable"
platform = "snapdragon"
architecture = "aarch64"
releases = ["0.7.0"]
packages = ["crownos-base", "crownos-platform-snapdragon"]
"#;

    #[test]
    fn a_manifest_without_a_platform_is_only_for_x86_64() -> Result<(), ManifestError> {
        let legacy = ReleaseManifest::parse(PUBLISHED.as_bytes())?;
        legacy.expect_platform(Platform::X86_64)?;
        for platform in Platform::ALL
            .into_iter()
            .filter(|platform| *platform != Platform::X86_64)
        {
            assert!(
                matches!(
                    legacy.expect_platform(platform),
                    Err(ManifestError::WrongPlatform { .. })
                ),
                "{platform}"
            );
        }
        Ok(())
    }

    #[test]
    fn a_platform_release_requires_its_own_package() -> Result<(), ManifestError> {
        for platform in Platform::ALL {
            let mut manifest = ReleaseManifest::parse(PUBLISHED.as_bytes())?;
            manifest.platform = platform;
            manifest.architecture = Some(platform.architecture());
            assert!(matches!(
                manifest.expect_platform(platform),
                Err(ManifestError::MissingPlatformPackage(id)) if id == platform
            ));
        }
        Ok(())
    }

    #[test]
    fn platforms_that_share_an_architecture_are_told_apart() -> Result<(), ManifestError> {
        let manifest = ReleaseManifest::parse(SNAPDRAGON.as_bytes())?;
        manifest.expect_platform(Platform::Snapdragon)?;
        for other in [Platform::Arm64, Platform::AppleSilicon] {
            assert!(manifest.expect_platform(other).is_err(), "{other}");
        }
        Ok(())
    }

    #[test]
    fn a_manifest_that_contradicts_its_platform_is_refused() -> Result<(), ManifestError> {
        let wrong_architecture = SNAPDRAGON.replace("\"aarch64\"", "\"x86_64\"");
        assert!(matches!(
            ReleaseManifest::parse(wrong_architecture.as_bytes())?
                .expect_platform(Platform::Snapdragon),
            Err(ManifestError::WrongArchitecture { .. })
        ));
        let foreign_package =
            SNAPDRAGON.replace("crownos-platform-snapdragon", "crownos-platform-arm64");
        assert!(matches!(
            ReleaseManifest::parse(foreign_package.as_bytes())?
                .expect_platform(Platform::Snapdragon),
            Err(ManifestError::ForeignPlatformPackage { .. })
        ));
        for unknown in ["platform = \"riscv64\"", "platform = \"\"", "platform = 1"] {
            let text = SNAPDRAGON.replace("platform = \"snapdragon\"", unknown);
            assert!(
                ReleaseManifest::parse(text.as_bytes()).is_err(),
                "{unknown}"
            );
        }
        Ok(())
    }

    #[test]
    fn expect_version_compares_the_whole_version() -> Result<(), Box<dyn std::error::Error>> {
        let manifest = ReleaseManifest::parse(PUBLISHED.as_bytes())?;
        manifest.expect_version(&"0.4.2".parse()?)?;
        assert!(matches!(
            manifest.expect_version(&"0.4.1".parse()?),
            Err(ManifestError::WrongVersion { .. })
        ));
        Ok(())
    }
}
