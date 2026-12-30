use std::{
    fs, io,
    path::{Path, PathBuf},
};

use thiserror::Error;

use crate::{Architecture, Platform, PlatformError};

#[derive(Debug, Error)]
pub enum InstalledPlatformError {
    #[error("cannot read {path}")]
    Read {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("{path} does not name the platform of this system")]
    Unknown {
        path: PathBuf,
        #[source]
        source: PlatformError,
    },
    #[error("{0} is missing, so the CrownOS platform of this computer is not known")]
    Missing(PathBuf),
    #[error("this system is CrownOS for {platform}, but the computer runs {found}")]
    WrongArchitecture {
        platform: Platform,
        found: Architecture,
    },
}

/// The platform that the installed `crownos-platform-<id>` package wrote to
/// `file`. Only an x86_64 system can lack it: it is older than the file, and
/// x86_64 was the only platform then.
pub fn installed_platform(
    file: &Path,
    running: Architecture,
) -> Result<Platform, InstalledPlatformError> {
    let platform = match fs::read_to_string(file) {
        Ok(text) => text
            .trim_end()
            .parse()
            .map_err(|source| InstalledPlatformError::Unknown {
                path: file.to_owned(),
                source,
            })?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            if running != Architecture::X86_64 {
                return Err(InstalledPlatformError::Missing(file.to_owned()));
            }
            Platform::X86_64
        }
        Err(source) => {
            return Err(InstalledPlatformError::Read {
                path: file.to_owned(),
                source,
            });
        }
    };
    if platform.architecture() == running {
        Ok(platform)
    } else {
        Err(InstalledPlatformError::WrongArchitecture {
            platform,
            found: running,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn the_file_names_the_platform() -> TestResult {
        let directory = tempfile::tempdir()?;
        let file = directory.path().join("platform");
        for platform in Platform::ALL {
            fs::write(&file, format!("{platform}\n"))?;
            assert_eq!(
                installed_platform(&file, platform.architecture())?,
                platform
            );
        }
        Ok(())
    }

    #[test]
    fn only_an_x86_64_system_can_lack_the_file() -> TestResult {
        let directory = tempfile::tempdir()?;
        let file = directory.path().join("platform");
        assert_eq!(
            installed_platform(&file, Architecture::X86_64)?,
            Platform::X86_64
        );
        assert!(matches!(
            installed_platform(&file, Architecture::Aarch64),
            Err(InstalledPlatformError::Missing(_))
        ));
        Ok(())
    }

    #[test]
    fn a_broken_or_foreign_file_is_never_the_legacy_platform() -> TestResult {
        let directory = tempfile::tempdir()?;
        let file = directory.path().join("platform");
        for broken in ["", "\n", "x86", "arm64 snapdragon\n"] {
            fs::write(&file, broken)?;
            assert!(
                matches!(
                    installed_platform(&file, Architecture::X86_64),
                    Err(InstalledPlatformError::Unknown { .. })
                ),
                "{broken:?}"
            );
        }
        fs::write(&file, "snapdragon\n")?;
        assert!(matches!(
            installed_platform(&file, Architecture::X86_64),
            Err(InstalledPlatformError::WrongArchitecture { .. })
        ));
        fs::remove_file(&file)?;
        fs::create_dir(&file)?;
        assert!(matches!(
            installed_platform(&file, Architecture::X86_64),
            Err(InstalledPlatformError::Read { .. })
        ));
        Ok(())
    }
}
