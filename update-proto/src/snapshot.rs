use std::{
    fmt,
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};
use update_manifest::{Channel, PackageName, ReleaseVersion, RestartKind, RestartNeed};

/// Everything the daemon knows, as one value. `state()` returns it and
/// `StateChanged` carries it after each transition.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    pub installed: Option<ReleaseVersion>,
    pub channel: Option<Channel>,
    pub phase: Phase,
    pub next: Option<NextRelease>,
    pub pending_restart: Option<PendingRestart>,
    pub in_progress: Option<InProgress>,
    pub failure: Option<Failure>,
    pub last_check: Option<UnixSeconds>,
    pub log_tail: Vec<String>,
    pub rolled_back: Option<RolledBack>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Phase {
    #[default]
    Idle,
    Checking,
    Downloading,
    Applying(ApplyStep),
}

/// The steps of an update, in the order they run.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ApplyStep {
    Snapshot,
    KeepKernel,
    Install,
    SwitchChannel,
    PostUpdate,
    RecordApplied,
}

/// An update that changed the system and is not finished yet. `apply`
/// continues it after the step that `completed` names.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InProgress {
    pub from: ReleaseVersion,
    pub to: ReleaseVersion,
    pub completed: ApplyStep,
}

/// The release after the installed one.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NextRelease {
    pub version: ReleaseVersion,
    pub restart: RestartKind,
    pub notes: Option<String>,
    pub new_packages: Vec<PackageName>,
    pub download: DownloadStatus,
    /// The restart that the preview of the download found. `None` when the
    /// preview did not run, failed, or found nothing.
    pub needed_restart: Option<RestartNeed>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DownloadStatus {
    #[default]
    Pending,
    Complete,
}

/// An update is installed and waits for the restart its release asks for.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingRestart {
    pub version: ReleaseVersion,
    pub from: ReleaseVersion,
    pub kind: RestartKind,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Failure {
    pub step: FailedStep,
    pub message: String,
    pub rollback: Option<Rollback>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FailedStep {
    DetectRelease,
    Check,
    Download,
    Apply(ApplyStep),
    Restart,
}

/// The snapshot to boot from the hidden rEFInd menu to get `from` back.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rollback {
    pub snapshot: SnapperNumber,
    pub from: ReleaseVersion,
}

/// The system booted a rollback snapshot: `failed` did not work out and
/// `restored` runs again, from `snapshot`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RolledBack {
    pub failed: ReleaseVersion,
    pub restored: ReleaseVersion,
    pub snapshot: SnapperNumber,
}

/// The number snapper gave a snapshot of the root configuration.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SnapperNumber(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct UnixSeconds(pub u64);

impl ApplyStep {
    /// The step that runs after this one; `None` after the last step.
    #[must_use]
    pub fn following(self) -> Option<Self> {
        match self {
            Self::Snapshot => Some(Self::KeepKernel),
            Self::KeepKernel => Some(Self::Install),
            Self::Install => Some(Self::SwitchChannel),
            Self::SwitchChannel => Some(Self::PostUpdate),
            Self::PostUpdate => Some(Self::RecordApplied),
            Self::RecordApplied => None,
        }
    }
}

impl NextRelease {
    /// The restart the user must do after this release is installed: the
    /// larger of the release's own and the one its packages need.
    #[must_use]
    pub fn restart_after_install(&self) -> RestartKind {
        self.needed_restart
            .as_ref()
            .map_or(self.restart, |need| self.restart.max(need.kind))
    }
}

impl Snapshot {
    #[must_use]
    pub fn is_idle(&self) -> bool {
        self.phase == Phase::Idle
    }
}

impl UnixSeconds {
    pub fn now() -> Self {
        Self(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_secs()),
        )
    }
}

impl fmt::Display for SnapperNumber {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn failed_snapshot() -> Result<Snapshot, Box<dyn std::error::Error>> {
        Ok(Snapshot {
            installed: Some("0.4.0".parse()?),
            channel: Some("v0.4.0".parse()?),
            phase: Phase::Applying(ApplyStep::Install),
            next: Some(NextRelease {
                version: "0.4.1".parse()?,
                restart: RestartKind::SoftReboot,
                notes: Some("## Highlights".into()),
                new_packages: vec![PackageName::try_from("crowndock")?],
                download: DownloadStatus::Complete,
                needed_restart: Some(RestartNeed {
                    kind: RestartKind::Reboot,
                    packages: vec![PackageName::try_from("linux-cachyos")?],
                }),
            }),
            pending_restart: Some(PendingRestart {
                version: "0.4.0".parse()?,
                from: "0.3.9".parse()?,
                kind: RestartKind::Session,
            }),
            in_progress: Some(InProgress {
                from: "0.4.0".parse()?,
                to: "0.4.1".parse()?,
                completed: ApplyStep::Install,
            }),
            failure: Some(Failure {
                step: FailedStep::Apply(ApplyStep::PostUpdate),
                message: "post-update exited with status 1".into(),
                rollback: Some(Rollback {
                    snapshot: SnapperNumber(7),
                    from: "0.4.0".parse()?,
                }),
            }),
            last_check: Some(UnixSeconds(1_763_600_000)),
            log_tail: vec!["(1/2) upgrading crownbar".into()],
            rolled_back: Some(RolledBack {
                failed: "0.4.1".parse()?,
                restored: "0.4.0".parse()?,
                snapshot: SnapperNumber(7),
            }),
        })
    }

    #[test]
    fn crosses_the_wire_unchanged() -> Result<(), Box<dyn std::error::Error>> {
        let snapshot = failed_snapshot()?;
        let bytes = crownos_ipc::postcard::to_stdvec(&snapshot)?;
        assert_eq!(
            crownos_ipc::postcard::from_bytes::<Snapshot>(&bytes)?,
            snapshot
        );
        Ok(())
    }

    const GOLDEN_SNAPSHOT: &str = "0105302e342e30010676302e342e3003020105302e342e3101010d232320486967686c6967687473010963726f776e646f636b010102010d6c696e75782d63616368796f730105302e342e3005302e332e39000105302e342e3005302e342e310201030420706f73742d757064617465206578697465642077697468207374617475732031010705302e342e300180cdf9c806011828312f322920757067726164696e672063726f776e6261720105302e342e3105302e342e3007";

    #[test]
    fn the_wire_bytes_of_a_snapshot_do_not_change() -> Result<(), Box<dyn std::error::Error>> {
        let bytes = crownos_ipc::postcard::to_stdvec(&failed_snapshot()?)?;
        let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
        assert_eq!(hex, GOLDEN_SNAPSHOT);
        Ok(())
    }

    #[test]
    fn the_restart_after_install_is_the_larger_one() -> Result<(), Box<dyn std::error::Error>> {
        let mut next = failed_snapshot()?.next.ok_or("no next release")?;
        next.restart = RestartKind::Session;
        assert_eq!(next.restart_after_install(), RestartKind::Reboot);
        next.restart = RestartKind::Reboot;
        next.needed_restart = None;
        assert_eq!(next.restart_after_install(), RestartKind::Reboot);
        next.restart = RestartKind::Session;
        assert_eq!(next.restart_after_install(), RestartKind::Session);
        Ok(())
    }

    #[test]
    fn steps_follow_in_run_order() {
        let mut step = ApplyStep::Snapshot;
        while let Some(following) = step.following() {
            assert!(following > step);
            step = following;
        }
        assert_eq!(step, ApplyStep::RecordApplied);
    }

    #[test]
    fn failures_persist_as_toml() -> Result<(), Box<dyn std::error::Error>> {
        let failure = failed_snapshot()?.failure.ok_or("no failure")?;
        let text = toml::to_string(&failure)?;
        assert_eq!(toml::from_str::<Failure>(&text)?, failure);
        Ok(())
    }
}
