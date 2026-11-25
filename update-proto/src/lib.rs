//! The wire contract of `crownos-updated`. Every local user may read the
//! state and subscribe; the four verbs need an administrator.

mod snapshot;
mod verb;

pub use crownos_ipc::RemoteError;
pub use snapshot::{
    ApplyStep, DownloadStatus, FailedStep, Failure, InProgress, NextRelease, PendingRestart, Phase,
    Rollback, RolledBack, SnapperNumber, Snapshot, UnixSeconds,
};
pub use update_manifest::{Channel, PackageName, ReleaseVersion, RestartKind, RestartNeed};
pub use verb::Verb;

pub const SOCKET_DIR: &str = "/run/crownos";

/// The caller is not root and not a member of `wheel`.
pub const UNAUTHORIZED: u32 = RemoteError::UNAUTHORIZED;
/// The verb does not fit the current phase, for example `apply` with no update.
pub const WRONG_PHASE: u32 = 100;
/// `apply` while the battery is low and no charger is connected.
pub const POWER_REQUIRED: u32 = 101;

/// The wire revision of [`Snapshot`]. `crownos-ipc` hashes the spelled
/// signature, not the fields, so a new revision gets a new alias spelling:
/// an old peer then fails with `UNKNOWN_METHOD` and does not decode wrong bytes.
pub type SnapshotV2 = Snapshot;

crownos_ipc::protocol! {
    pub mod updated: "crownos-updated" {
        fn state() -> SnapshotV2;
        fn check();
        fn download();
        fn apply();
        fn restart();
        event StateChanged { snapshot: SnapshotV2 };
        event Progress { phase: Phase, fraction: Option<f32>, line: String };
    }
}

#[cfg(test)]
mod tests {
    use crownos_ipc::{EventMsg, MethodMsg, hash::selector};

    use super::*;

    #[test]
    fn the_new_revision_does_not_share_selectors_with_the_old_one() {
        let old_state = selector(
            updated::SERVICE,
            "state",
            stringify!(() fds() -> (Snapshot)),
        );
        let old_event = selector(
            updated::SERVICE,
            "event.StateChanged",
            stringify!({ snapshot: Snapshot }),
        );
        assert_ne!(updated::state::SELECTOR, old_state);
        assert_ne!(updated::StateChanged::SELECTOR, old_event);
    }
}
