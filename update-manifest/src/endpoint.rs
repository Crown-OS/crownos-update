use crate::{ChannelPath, RepositoryLayout};

pub const REPOSITORY_URL: &str = "https://repo.crownos.org";
const PLATFORM_REPOSITORY_URL: &str = "https://download.crownos.org/repo";
pub const MANIFEST_FILE: &str = "manifest.toml";

pub fn channel_file_url(repository_url: &str, path: ChannelPath, file: &str) -> String {
    let base = repository_url.trim_end_matches('/');
    let base = match path.layout {
        RepositoryLayout::ByPlatform(_) if base == REPOSITORY_URL => PLATFORM_REPOSITORY_URL,
        _ => base,
    };
    format!("{base}/{path}/{file}")
}

pub fn signature_url(file_url: &str) -> String {
    format!("{file_url}.sig")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Platform;

    #[test]
    fn urls_follow_the_published_layout() -> Result<(), crate::ChannelError> {
        let manifest = channel_file_url(
            "https://repo.crownos.org/",
            RepositoryLayout::Legacy.channel("v0.4.1".parse()?),
            MANIFEST_FILE,
        );
        assert_eq!(manifest, "https://repo.crownos.org/v0.4.1/manifest.toml");
        assert_eq!(
            signature_url(&manifest),
            "https://repo.crownos.org/v0.4.1/manifest.toml.sig"
        );
        for platform in Platform::ALL {
            let stable = RepositoryLayout::ByPlatform(platform).channel(crate::Channel::Stable);
            assert_eq!(
                channel_file_url(REPOSITORY_URL, stable, MANIFEST_FILE),
                format!("https://download.crownos.org/repo/{platform}/stable/manifest.toml")
            );
            assert_eq!(
                channel_file_url("https://mirror.example/repo/", stable, MANIFEST_FILE),
                format!("https://mirror.example/repo/{platform}/stable/manifest.toml")
            );
        }
        Ok(())
    }
}
