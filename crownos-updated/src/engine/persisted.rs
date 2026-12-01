//! What survives a restart of the daemon, under `/var/lib/crownos/update`.
//! The phase and the log are not kept: a new process always starts idle.

use std::{io, path::PathBuf};

use serde::{Deserialize, Serialize};
use tokio::fs;
use update_manifest::{PackageName, ReleaseManifest, ReleaseVersion, RestartKind, RestartNeed};
use update_proto::{
    ApplyStep, DownloadStatus, Failure, InProgress, NextRelease, PendingRestart, Rollback,
    SnapperNumber, Snapshot, UnixSeconds,
};

use crate::{
    paths::Paths,
    utils::{
        atomic_write::write_atomically, boot_marker::BootMarker,
        package_versions::RestartRelevantVersions,
    },
};

const STATE_FILE: &str = "state.toml";
const NEXT_MANIFEST_FILE: &str = "next-manifest.toml";
const NEXT_NOTES_FILE: &str = "next-notes.md";
const APPLIED_FILE: &str = "applied.toml";
const IN_PROGRESS_FILE: &str = "in-progress.toml";
const RECOVERY_FILE: &str = "recovery.toml";

#[derive(Debug, Default, Deserialize, Serialize)]
pub struct PersistedState {
    pub last_check: Option<UnixSeconds>,
    pub next: Option<PersistedNext>,
    pub failure: Option<Failure>,
}

/// [`NextRelease`] without the notes, which live in `next-notes.md`.
#[derive(Debug, Deserialize, Serialize)]
pub struct PersistedNext {
    pub version: ReleaseVersion,
    pub restart: RestartKind,
    pub new_packages: Vec<PackageName>,
    pub download: DownloadStatus,
    #[serde(default)]
    pub needed_restart: Option<RestartNeed>,
}

/// Written only after the post-update script succeeded: the update is
/// installed and waits for its restart on this boot.
#[derive(Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct AppliedMarker {
    pub version: ReleaseVersion,
    pub from: ReleaseVersion,
    pub restart: RestartKind,
    #[serde(flatten)]
    pub boot: BootMarker,
}

/// An update that changed the system and did not finish. Written before
/// the pacman upgrade and after each later step; removed when the applied
/// marker is saved.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct InProgressUpdate {
    pub from: ReleaseVersion,
    pub to: ReleaseVersion,
    pub restart: RestartKind,
    pub new_packages: Vec<PackageName>,
    #[serde(default)]
    pub retired_packages: Vec<PackageName>,
    pub rollback: Rollback,
    pub completed: ApplyStep,
    /// The restart-relevant package versions from before the install.
    /// `None` in a record from an older daemon, which cannot be compared.
    #[serde(default)]
    pub watched_versions: Option<RestartRelevantVersions>,
}

/// The rollback that the user released: the update that it held may start.
#[derive(Debug, Deserialize, Serialize)]
struct RecoveryRecord {
    released_recovery: SnapperNumber,
}

pub struct Store {
    directory: PathBuf,
}

impl PersistedState {
    fn of(snapshot: &Snapshot) -> Self {
        Self {
            last_check: snapshot.last_check,
            next: snapshot.next.as_ref().map(|next| PersistedNext {
                version: next.version.clone(),
                restart: next.restart,
                new_packages: next.new_packages.clone(),
                download: next.download,
                needed_restart: next.needed_restart.clone(),
            }),
            failure: snapshot.failure.clone(),
        }
    }
}

impl PersistedNext {
    pub fn with_notes(self, notes: Option<String>) -> NextRelease {
        NextRelease {
            version: self.version,
            restart: self.restart,
            notes,
            new_packages: self.new_packages,
            download: self.download,
            needed_restart: self.needed_restart,
        }
    }
}

impl AppliedMarker {
    pub fn pending_restart(&self) -> PendingRestart {
        PendingRestart {
            version: self.version.clone(),
            from: self.from.clone(),
            kind: self.restart,
        }
    }
}

impl InProgressUpdate {
    pub fn summary(&self) -> InProgress {
        InProgress {
            from: self.from.clone(),
            to: self.to.clone(),
            completed: self.completed,
        }
    }
}

impl Store {
    pub fn new(paths: &Paths) -> Self {
        Self {
            directory: paths.state_directory.clone(),
        }
    }

    fn file(&self, name: &str) -> PathBuf {
        self.directory.join(name)
    }

    pub async fn load_state(&self) -> PersistedState {
        read_toml(self.file(STATE_FILE)).await.unwrap_or_default()
    }

    pub async fn load_notes(&self) -> Option<String> {
        fs::read_to_string(self.file(NEXT_NOTES_FILE)).await.ok()
    }

    pub async fn load_applied(&self) -> Option<AppliedMarker> {
        read_toml(self.file(APPLIED_FILE)).await
    }

    pub async fn save_state(&self, snapshot: &Snapshot) -> io::Result<()> {
        self.write_toml(STATE_FILE, &PersistedState::of(snapshot))
            .await
    }

    pub async fn save_next(&self, manifest: &[u8], notes: Option<&str>) -> io::Result<()> {
        self.write(NEXT_MANIFEST_FILE, manifest).await?;
        match notes {
            Some(notes) => self.write(NEXT_NOTES_FILE, notes.as_bytes()).await,
            None => remove_if_present(self.file(NEXT_NOTES_FILE)).await,
        }
    }

    /// The signed manifest that `save_next` kept, when it describes `version`.
    pub async fn load_next_manifest(&self, version: &ReleaseVersion) -> Option<ReleaseManifest> {
        let path = self.file(NEXT_MANIFEST_FILE);
        let bytes = fs::read(&path).await.ok()?;
        ReleaseManifest::parse(&bytes)
            .inspect_err(|error| tracing::warn!("ignoring {}: {error}", path.display()))
            .ok()
            .filter(|manifest| manifest.version == *version)
    }

    pub async fn clear_next(&self) -> io::Result<()> {
        remove_if_present(self.file(NEXT_MANIFEST_FILE)).await?;
        remove_if_present(self.file(NEXT_NOTES_FILE)).await
    }

    pub async fn save_applied(&self, marker: &AppliedMarker) -> io::Result<()> {
        self.write_toml(APPLIED_FILE, marker).await
    }

    pub async fn clear_applied(&self) -> io::Result<()> {
        remove_if_present(self.file(APPLIED_FILE)).await
    }

    pub async fn load_in_progress(&self) -> Option<InProgressUpdate> {
        read_toml(self.file(IN_PROGRESS_FILE)).await
    }

    pub async fn save_in_progress(&self, update: &InProgressUpdate) -> io::Result<()> {
        self.write_toml(IN_PROGRESS_FILE, update).await
    }

    pub async fn clear_in_progress(&self) -> io::Result<()> {
        remove_if_present(self.file(IN_PROGRESS_FILE)).await
    }

    pub async fn load_released_recovery(&self) -> Option<SnapperNumber> {
        read_toml::<RecoveryRecord>(self.file(RECOVERY_FILE))
            .await
            .map(|record| record.released_recovery)
    }

    pub async fn save_released_recovery(&self, number: SnapperNumber) -> io::Result<()> {
        self.write_toml(
            RECOVERY_FILE,
            &RecoveryRecord {
                released_recovery: number,
            },
        )
        .await
    }

    async fn write_toml(&self, name: &str, value: &impl Serialize) -> io::Result<()> {
        let text = toml::to_string(value).map_err(io::Error::other)?;
        self.write(name, text.as_bytes()).await
    }

    async fn write(&self, name: &str, bytes: &[u8]) -> io::Result<()> {
        fs::create_dir_all(&self.directory).await?;
        write_atomically(&self.file(name), bytes).await
    }
}

/// `None` when the file is missing, unreadable or malformed. Only a missing
/// file is silent.
async fn read_toml<T: serde::de::DeserializeOwned>(path: PathBuf) -> Option<T> {
    let text = fs::read_to_string(&path)
        .await
        .inspect_err(|error| {
            if error.kind() != io::ErrorKind::NotFound {
                tracing::warn!("cannot read {}: {error}", path.display());
            }
        })
        .ok()?;
    toml::from_str(&text)
        .inspect_err(|error| tracing::warn!("ignoring {}: {error}", path.display()))
        .ok()
}

async fn remove_if_present(path: PathBuf) -> io::Result<()> {
    match fs::remove_file(path).await {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use update_proto::{FailedStep, SnapperNumber};

    use super::*;

    fn store(directory: &Path) -> Store {
        Store {
            directory: directory.join("var/lib/crownos/update"),
        }
    }

    #[tokio::test]
    async fn the_state_round_trips_without_notes() -> Result<(), Box<dyn std::error::Error>> {
        let directory = tempfile::tempdir()?;
        let store = store(directory.path());
        let snapshot = Snapshot {
            next: Some(NextRelease {
                version: "0.4.1".parse()?,
                restart: RestartKind::SoftReboot,
                notes: Some("notes".into()),
                new_packages: vec![PackageName::try_from("crowndock")?],
                download: DownloadStatus::Complete,
                needed_restart: Some(RestartNeed {
                    kind: RestartKind::Reboot,
                    packages: vec![PackageName::try_from("linux-cachyos")?],
                }),
            }),
            failure: Some(Failure {
                step: FailedStep::Apply(ApplyStep::Install),
                message: "pacman failed".into(),
                rollback: Some(Rollback {
                    snapshot: SnapperNumber(7),
                    from: "0.4.0".parse()?,
                }),
            }),
            last_check: Some(UnixSeconds(5)),
            ..Snapshot::default()
        };
        store.save_state(&snapshot).await?;
        let loaded = store.load_state().await;
        assert_eq!(loaded.last_check, snapshot.last_check);
        assert_eq!(loaded.failure, snapshot.failure);
        let next = loaded.next.ok_or("no next")?.with_notes(None);
        assert_eq!(next.download, DownloadStatus::Complete);
        assert_eq!(next.new_packages.len(), 1);
        assert_eq!(
            next.needed_restart,
            snapshot.next.and_then(|next| next.needed_restart)
        );
        Ok(())
    }

    #[tokio::test]
    async fn the_applied_marker_keeps_flat_boot_fields() -> Result<(), Box<dyn std::error::Error>> {
        let directory = tempfile::tempdir()?;
        let store = store(directory.path());
        let marker = AppliedMarker {
            version: "0.4.1".parse()?,
            from: "0.4.0".parse()?,
            restart: RestartKind::Reboot,
            boot: BootMarker {
                boot_id: Some("abc".into()),
                soft_reboots: Some(0),
            },
        };
        store.save_applied(&marker).await?;
        let text = std::fs::read_to_string(store.file(APPLIED_FILE))?;
        assert!(text.contains("boot_id = \"abc\""), "{text}");
        assert_eq!(store.load_applied().await, Some(marker));
        store.clear_applied().await?;
        store.clear_applied().await?;
        assert_eq!(store.load_applied().await, None);
        Ok(())
    }

    #[tokio::test]
    async fn the_in_progress_record_round_trips() -> Result<(), Box<dyn std::error::Error>> {
        let directory = tempfile::tempdir()?;
        let store = store(directory.path());
        let update = InProgressUpdate {
            from: "0.4.0".parse()?,
            to: "0.4.1".parse()?,
            restart: RestartKind::Session,
            new_packages: vec![PackageName::try_from("crowndock")?],
            retired_packages: vec![PackageName::try_from("crownos-oldtool")?],
            rollback: Rollback {
                snapshot: SnapperNumber(7),
                from: "0.4.0".parse()?,
            },
            completed: ApplyStep::Install,
            watched_versions: Some(
                [(PackageName::try_from("nvidia-utils")?, "570.1-2".to_owned())].into(),
            ),
        };
        store.save_in_progress(&update).await?;
        let text = std::fs::read_to_string(store.file(IN_PROGRESS_FILE))?;
        assert!(text.contains("completed = \"install\""), "{text}");
        assert_eq!(store.load_in_progress().await, Some(update));
        store.clear_in_progress().await?;
        assert_eq!(store.load_in_progress().await, None);
        Ok(())
    }

    #[tokio::test]
    async fn a_state_file_of_the_first_format_still_loads() -> Result<(), Box<dyn std::error::Error>>
    {
        let directory = tempfile::tempdir()?;
        let store = store(directory.path());
        std::fs::create_dir_all(&store.directory)?;
        std::fs::write(
            store.file(STATE_FILE),
            "last_check = 1795158726\n\n[next]\nversion = \"0.4.1\"\nrestart = \"soft-reboot\"\n\
             new_packages = [\"crowndock\"]\ndownload = \"complete\"\n\n[failure]\n\
             message = \"post-update failed\"\n\n[failure.step]\napply = \"post-update\"\n\n\
             [failure.rollback]\nsnapshot = 7\nfrom = \"0.4.0\"\n",
        )?;
        let loaded = store.load_state().await;
        assert_eq!(loaded.last_check, Some(UnixSeconds(1_795_158_726)));
        assert!(loaded.failure.is_some());
        let next = loaded.next.ok_or("the next release did not load")?;
        assert_eq!(next.needed_restart, None);
        assert_eq!(next.download, DownloadStatus::Complete);
        Ok(())
    }

    #[tokio::test]
    async fn a_record_without_retired_packages_retires_nothing()
    -> Result<(), Box<dyn std::error::Error>> {
        let directory = tempfile::tempdir()?;
        let store = store(directory.path());
        std::fs::create_dir_all(&store.directory)?;
        std::fs::write(
            store.file(IN_PROGRESS_FILE),
            "from = \"0.4.0\"\nto = \"0.4.1\"\nrestart = \"session\"\nnew_packages = []\n\
             completed = \"install\"\n\n[rollback]\nsnapshot = 7\nfrom = \"0.4.0\"\n",
        )?;
        let update = store.load_in_progress().await.ok_or("no record")?;
        assert!(update.retired_packages.is_empty());
        assert_eq!(update.watched_versions, None);
        Ok(())
    }

    #[tokio::test]
    async fn the_next_manifest_is_read_only_for_its_own_version()
    -> Result<(), Box<dyn std::error::Error>> {
        let directory = tempfile::tempdir()?;
        let store = store(directory.path());
        let manifest = "version = \"0.4.1\"\nbuild_id = \"b\"\nchannel = \"stable\"\n\
                        releases = [\"0.4.1\"]\npackages = []\nretired = [\"crownos-oldtool\"]\n";
        store.save_next(manifest.as_bytes(), None).await?;
        let loaded = store.load_next_manifest(&"0.4.1".parse()?).await;
        assert_eq!(loaded.map(|manifest| manifest.retired.len()), Some(1));
        assert!(store.load_next_manifest(&"0.4.2".parse()?).await.is_none());
        Ok(())
    }
}
