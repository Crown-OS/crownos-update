//! The hold after a rollback: the release that failed stays offered, but
//! Settings asks before it tries that release again.

use std::io;

use update_manifest::ReleaseVersion;
use update_proto::{RolledBack, SnapperNumber};

use super::Engine;
use crate::rollback::{RecoveredRoot, recovered_root, release_after_snapshot};

/// The hold applies while the system runs a recovered root that the user did
/// not release yet, the installed release is older than the one that failed
/// and that release is the next one.
fn rolled_back_hold(
    recovered: Option<RecoveredRoot>,
    released: Option<SnapperNumber>,
    installed: Option<&ReleaseVersion>,
    failed: &ReleaseVersion,
    next: Option<&ReleaseVersion>,
) -> Option<RolledBack> {
    let recovered = recovered?.recovered;
    let installed = installed?;
    (released != Some(recovered) && installed < failed && next == Some(failed)).then(|| {
        RolledBack {
            failed: failed.clone(),
            restored: installed.clone(),
            snapshot: recovered,
        }
    })
}

impl Engine {
    pub(super) async fn refresh_rolled_back(&self) {
        let (installed, next) = self.published.with(|snapshot| {
            (
                snapshot.installed.clone(),
                snapshot.next.as_ref().map(|next| next.version.clone()),
            )
        });
        let hold = match (recovered_root(&self.paths).await, next) {
            (Some(recovered), Some(next)) => {
                let failed = release_after_snapshot(&self.paths, recovered.recovered)
                    .await
                    .inspect_err(|error| tracing::warn!("cannot list the snapshots: {error:#}"))
                    .ok()
                    .flatten()
                    .unwrap_or_else(|| next.clone());
                let released = self.store.load_released_recovery().await;
                rolled_back_hold(
                    Some(recovered),
                    released,
                    installed.as_ref(),
                    &failed,
                    Some(&next),
                )
            }
            _ => None,
        };
        if self.published.with(|snapshot| snapshot.rolled_back == hold) {
            return;
        }
        self.transition(|snapshot| snapshot.rolled_back = hold)
            .await;
    }

    /// An apply is the choice to try again: the hold ends and stays ended
    /// after a restart of the daemon. The hold stays when its end cannot be
    /// recorded.
    pub(super) async fn release_rolled_back_hold(&self) -> io::Result<()> {
        let Some(held) = self.published.with(|snapshot| snapshot.rolled_back.clone()) else {
            return Ok(());
        };
        self.store.save_released_recovery(held.snapshot).await?;
        self.transition(|snapshot| snapshot.rolled_back = None)
            .await;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn version(text: &str) -> Result<ReleaseVersion, update_manifest::VersionError> {
        text.parse()
    }

    fn recovered(number: u32) -> Option<RecoveredRoot> {
        Some(RecoveredRoot {
            copy: SnapperNumber(9),
            recovered: SnapperNumber(number),
        })
    }

    #[test]
    fn the_hold_follows_its_five_conditions() -> Result<(), update_manifest::VersionError> {
        let (old, failed, newer) = (version("0.4.0")?, version("0.4.1")?, version("0.4.2")?);
        let hold = |recovered, released, installed: &ReleaseVersion, next: &ReleaseVersion| {
            rolled_back_hold(recovered, released, Some(installed), &failed, Some(next))
        };
        assert_eq!(
            hold(recovered(7), None, &old, &failed),
            Some(RolledBack {
                failed: failed.clone(),
                restored: old.clone(),
                snapshot: SnapperNumber(7),
            })
        );
        assert!(hold(recovered(7), Some(SnapperNumber(3)), &old, &failed).is_some());
        assert!(hold(None, None, &old, &failed).is_none());
        assert!(hold(recovered(7), Some(SnapperNumber(7)), &old, &failed).is_none());
        assert!(hold(recovered(7), None, &failed, &failed).is_none());
        assert!(hold(recovered(7), None, &old, &newer).is_none());
        assert!(rolled_back_hold(recovered(7), None, None, &failed, Some(&failed)).is_none());
        assert!(rolled_back_hold(recovered(7), None, Some(&old), &failed, None).is_none());
        Ok(())
    }
}
