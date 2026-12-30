use std::fmt;

use crate::{Channel, Platform};

/// Where a repository keeps its channels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RepositoryLayout {
    /// `<channel>/`: the layout from before the platforms. It only holds x86_64.
    Legacy,
    /// `<platform>/<channel>/`.
    ByPlatform(Platform),
}

/// The directory of one channel below the repository URL, such as `stable`
/// or `arm64/v0.7.0`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChannelPath {
    pub layout: RepositoryLayout,
    pub channel: Channel,
}

impl RepositoryLayout {
    #[must_use]
    pub fn platform(self) -> Platform {
        match self {
            Self::Legacy => Platform::X86_64,
            Self::ByPlatform(platform) => platform,
        }
    }

    #[must_use]
    pub fn channel(self, channel: Channel) -> ChannelPath {
        ChannelPath {
            layout: self,
            channel,
        }
    }
}

impl ChannelPath {
    #[must_use]
    pub fn platform(self) -> Platform {
        self.layout.platform()
    }
}

impl fmt::Display for ChannelPath {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.layout {
            RepositoryLayout::Legacy => write!(formatter, "{}", self.channel),
            RepositoryLayout::ByPlatform(platform) => {
                write!(formatter, "{platform}/{}", self.channel)
            }
        }
    }
}
