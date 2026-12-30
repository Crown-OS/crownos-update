use std::{fmt, str::FromStr};

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// The kind of computer a CrownOS system is built for. Each platform has its
/// own repository, because two platforms can share an architecture and still
/// need other kernels, firmware and boot files.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(try_from = "String", into = "String")]
pub enum Platform {
    /// The only platform before manifests named one, so it is the default.
    #[default]
    X86_64,
    Arm64,
    Snapdragon,
    AppleSilicon,
    MacIntel,
}

/// The native architecture, spelled as pacman's `$arch` and `uname -m` do.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(try_from = "String", into = "String")]
pub enum Architecture {
    X86_64,
    Aarch64,
}

#[derive(Debug, Error)]
#[error("{0:?} is not a CrownOS platform such as x86_64, arm64 or snapdragon")]
pub struct PlatformError(String);

#[derive(Debug, Error)]
#[error("CrownOS does not support the architecture {0:?}")]
pub struct ArchitectureError(String);

impl Platform {
    pub const ALL: [Self; 5] = [
        Self::X86_64,
        Self::Arm64,
        Self::Snapdragon,
        Self::AppleSilicon,
        Self::MacIntel,
    ];

    #[must_use]
    pub fn id(self) -> &'static str {
        match self {
            Self::X86_64 => "x86_64",
            Self::Arm64 => "arm64",
            Self::Snapdragon => "snapdragon",
            Self::AppleSilicon => "apple-silicon",
            Self::MacIntel => "mac-intel",
        }
    }

    #[must_use]
    pub fn architecture(self) -> Architecture {
        match self {
            Self::X86_64 | Self::MacIntel => Architecture::X86_64,
            Self::Arm64 | Self::Snapdragon | Self::AppleSilicon => Architecture::Aarch64,
        }
    }
}

impl Architecture {
    #[must_use]
    pub fn id(self) -> &'static str {
        match self {
            Self::X86_64 => "x86_64",
            Self::Aarch64 => "aarch64",
        }
    }
}

impl FromStr for Platform {
    type Err = PlatformError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|platform| platform.id() == text)
            .ok_or_else(|| PlatformError(text.to_owned()))
    }
}

impl FromStr for Architecture {
    type Err = ArchitectureError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        [Self::X86_64, Self::Aarch64]
            .into_iter()
            .find(|architecture| architecture.id() == text)
            .ok_or_else(|| ArchitectureError(text.to_owned()))
    }
}

impl TryFrom<String> for Platform {
    type Error = PlatformError;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        text.parse()
    }
}

impl TryFrom<String> for Architecture {
    type Error = ArchitectureError;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        text.parse()
    }
}

impl From<Platform> for String {
    fn from(platform: Platform) -> Self {
        platform.id().to_owned()
    }
}

impl From<Architecture> for String {
    fn from(architecture: Architecture) -> Self {
        architecture.id().to_owned()
    }
}

impl fmt::Display for Platform {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.id())
    }
}

impl fmt::Display for Architecture {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.id())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_published_ids_and_architectures_do_not_change() -> Result<(), PlatformError> {
        for (id, architecture) in [
            ("x86_64", "x86_64"),
            ("arm64", "aarch64"),
            ("snapdragon", "aarch64"),
            ("apple-silicon", "aarch64"),
            ("mac-intel", "x86_64"),
        ] {
            let platform: Platform = id.parse()?;
            assert_eq!(platform.to_string(), id);
            assert_eq!(platform.architecture().to_string(), architecture);
        }
        Ok(())
    }

    #[test]
    fn other_spellings_are_refused() {
        for bad in [
            "",
            "aarch64",
            "ARM64",
            "apple_silicon",
            "arm64\n",
            "../arm64",
        ] {
            assert!(bad.parse::<Platform>().is_err(), "{bad:?} accepted");
        }
        for bad in ["", "arm64", "armv7l", "x86-64", "i686"] {
            assert!(bad.parse::<Architecture>().is_err(), "{bad:?} accepted");
        }
    }
}
