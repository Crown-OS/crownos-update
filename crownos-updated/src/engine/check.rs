use anyhow::{Context, anyhow};
use tokio::task::spawn_blocking;
use update_manifest::{
    Channel, ChannelPath, PackageName, ReleaseManifest, ReleaseVersion, VerifiedManifest,
    chain::{channel_of, index_channel, installed_channel, next_release},
    fetch_notes, fetch_verified, installed_version,
};
use update_proto::{DownloadStatus, FailedStep, NextRelease, Phase, UnixSeconds};

use super::{AtStep, Engine, StepFailure};
use crate::{
    pacman_conf::require_own_repository,
    paths::Paths,
    utils::{installed_packages::installed_packages, installed_platform::installed_platform},
};

/// Notes travel inside every snapshot, which must fit one IPC frame.
const MAX_NOTES_BYTES: usize = 32 * 1024;

pub struct DetectedRelease {
    pub version: Option<ReleaseVersion>,
    pub channel: Option<Channel>,
    /// The channel directory to update from, or why there is none.
    source: anyhow::Result<ChannelPath>,
}

struct FoundRelease {
    verified: VerifiedManifest,
    notes: Option<String>,
}

impl DetectedRelease {
    pub fn require(&self) -> anyhow::Result<(&ReleaseVersion, ChannelPath)> {
        let version = self
            .version
            .as_ref()
            .context("cannot tell which CrownOS release is installed")?;
        match &self.source {
            Ok(path) => Ok((version, *path)),
            Err(error) => Err(anyhow!("{error:#}")),
        }
    }
}

pub async fn detect_installed(paths: &Paths) -> DetectedRelease {
    let (os_release, pacman) = (paths.os_release.clone(), paths.tools.pacman.clone());
    let version = spawn_blocking(move || installed_version(&os_release, &pacman))
        .await
        .ok()
        .flatten();
    let conf = tokio::fs::read_to_string(&paths.pacman_conf)
        .await
        .unwrap_or_default();
    let pinned = installed_channel(&conf);
    DetectedRelease {
        version,
        channel: pinned.map(|path| path.channel),
        source: own_channel(paths, &conf, pinned).await,
    }
}

async fn own_channel(
    paths: &Paths,
    conf: &str,
    pinned: Option<ChannelPath>,
) -> anyhow::Result<ChannelPath> {
    let platform = installed_platform(paths).await?;
    let path = pinned.context("/etc/pacman.conf does not pin [crownos] to a release channel")?;
    require_own_repository(conf, platform)?;
    Ok(path)
}

impl Engine {
    pub(super) async fn check(&self) -> Result<(), StepFailure> {
        self.begin(Phase::Checking).await;
        let detected = self.refresh_installed().await;
        let (installed, path) = detected.require().at(FailedStep::DetectRelease)?;
        let found = find_next_release(&self.paths, installed, path)
            .await
            .at(FailedStep::Check)?;
        let next = match &found {
            Some(found) => Some(self.next_release(found).await.at(FailedStep::Check)?),
            None => None,
        };
        let saved = match &found {
            Some(found) => {
                self.store
                    .save_next(&found.verified.bytes, found.notes.as_deref())
                    .await
            }
            None => self.store.clear_next().await,
        };
        saved
            .context("cannot save the next release")
            .at(FailedStep::Check)?;
        self.transition(|snapshot| {
            snapshot.next = keep_completed_download(snapshot.next.as_ref(), next);
            snapshot.last_check = Some(UnixSeconds::now());
            snapshot.phase = Phase::Idle;
        })
        .await;
        self.refresh_rolled_back().await;
        Ok(())
    }

    async fn next_release(&self, found: &FoundRelease) -> anyhow::Result<NextRelease> {
        let manifest = &found.verified.manifest;
        Ok(NextRelease {
            version: manifest.version.clone(),
            restart: manifest.restart,
            notes: found.notes.clone(),
            new_packages: self.new_packages(manifest).await?,
            download: DownloadStatus::Pending,
            needed_restart: None,
        })
    }

    /// The release's packages that this system does not have yet.
    async fn new_packages(&self, manifest: &ReleaseManifest) -> anyhow::Result<Vec<PackageName>> {
        let installed = installed_packages(&self.paths.tools.pacman).await?;
        Ok(manifest
            .packages
            .iter()
            .filter(|package| !installed.contains(package.as_str()))
            .cloned()
            .collect())
    }
}

/// Reads the release list of the moving channel, then the signed manifest
/// and notes of the first release after `installed`.
async fn find_next_release(
    paths: &Paths,
    installed: &ReleaseVersion,
    path: ChannelPath,
) -> anyhow::Result<Option<FoundRelease>> {
    let paths = paths.clone();
    let installed = installed.clone();
    spawn_blocking(move || -> anyhow::Result<Option<FoundRelease>> {
        let index = fetch_verified(
            &paths.repository_url,
            path.layout.channel(index_channel(path.channel)),
            &paths.keyring,
        )?;
        index.manifest.validate_chain()?;
        let Some(next) = next_release(&installed, path.channel, &index.manifest) else {
            return Ok(None);
        };
        let next_channel = path.layout.channel(channel_of(next));
        let verified = fetch_verified(&paths.repository_url, next_channel, &paths.keyring)?;
        verified.manifest.expect_version(next)?;
        let notes = match &verified.manifest.notes {
            Some(file) => fetch_notes(&paths.repository_url, next_channel, file, &paths.keyring)?,
            None => None,
        };
        Ok(Some(FoundRelease {
            verified,
            notes: notes.map(bounded_notes),
        }))
    })
    .await
    .map_err(|error| anyhow!("the release check stopped: {error}"))?
}

/// A release that is already downloaded stays complete, with the restart that
/// its download found, until a new download replaces both.
fn keep_completed_download(
    known: Option<&NextRelease>,
    found: Option<NextRelease>,
) -> Option<NextRelease> {
    let found = found?;
    Some(match known {
        Some(known)
            if known.version == found.version && known.download == DownloadStatus::Complete =>
        {
            NextRelease {
                download: DownloadStatus::Complete,
                needed_restart: known.needed_restart.clone(),
                ..found
            }
        }
        _ => found,
    })
}

fn bounded_notes(mut notes: String) -> String {
    if notes.len() > MAX_NOTES_BYTES {
        let boundary = notes.floor_char_boundary(MAX_NOTES_BYTES);
        let end = notes[..boundary].rfind('\n').unwrap_or(0);
        notes.truncate(end);
    }
    notes
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(
        version: &str,
        download: DownloadStatus,
    ) -> Result<NextRelease, Box<dyn std::error::Error>> {
        Ok(NextRelease {
            version: version.parse()?,
            restart: update_manifest::RestartKind::Session,
            notes: None,
            new_packages: Vec::new(),
            download,
            needed_restart: None,
        })
    }

    #[test]
    fn a_complete_download_keeps_its_restart_across_checks()
    -> Result<(), Box<dyn std::error::Error>> {
        let need = update_manifest::RestartNeed {
            kind: update_manifest::RestartKind::Reboot,
            packages: vec![PackageName::try_from("linux")?],
        };
        let known = NextRelease {
            needed_restart: Some(need.clone()),
            ..release("0.4.1", DownloadStatus::Complete)?
        };
        let kept = keep_completed_download(
            Some(&known),
            Some(release("0.4.1", DownloadStatus::Pending)?),
        );
        assert_eq!(
            kept.as_ref().map(|next| next.download),
            Some(DownloadStatus::Complete)
        );
        assert_eq!(kept.and_then(|next| next.needed_restart), Some(need));

        let newer = keep_completed_download(
            Some(&known),
            Some(release("0.4.2", DownloadStatus::Pending)?),
        );
        assert_eq!(
            newer.map(|next| (next.download, next.needed_restart)),
            Some((DownloadStatus::Pending, None))
        );
        let pending = NextRelease {
            download: DownloadStatus::Pending,
            ..known
        };
        let again = keep_completed_download(
            Some(&pending),
            Some(release("0.4.1", DownloadStatus::Pending)?),
        );
        assert_eq!(
            again.map(|next| next.download),
            Some(DownloadStatus::Pending)
        );
        assert_eq!(keep_completed_download(None, None), None);
        Ok(())
    }

    #[test]
    fn long_notes_end_at_a_whole_line() {
        let line = "a".repeat(99) + "\n";
        let notes = bounded_notes(line.repeat(1000));
        assert!(notes.len() <= MAX_NOTES_BYTES);
        assert!(notes.ends_with('a'));
        assert_eq!(bounded_notes("short".into()), "short");
    }
}
