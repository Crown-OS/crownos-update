use anyhow::anyhow;
use tokio::fs;

use super::{
    AtStep, Engine, StepFailure, apply::failed_at, apply::first_step_of,
    persisted::InProgressUpdate,
};
use update_proto::ApplyStep;

use crate::utils::pacman_lock::LOCK_FILE_NAME;

impl Engine {
    /// pacman keeps its lock until the user's package manager ends. Failing
    /// here, before the snapshot, costs nothing; failing at the upgrade
    /// would leave a snapshot and a boot entry for an update that did not start.
    /// An update that already has its rollback keeps the way back in the failure.
    pub(super) async fn refuse_while_packages_are_installed(
        &self,
        resumed: Option<&InProgressUpdate>,
    ) -> Result<(), StepFailure> {
        let lock = self.paths.system_dbpath.join(LOCK_FILE_NAME);
        if !fs::try_exists(&lock).await.unwrap_or(false) {
            return Ok(());
        }
        let refusal = Err(anyhow!(
            "Another program is installing packages. Wait until it stops, then try again. \
             If no program is installing packages, remove {}.",
            lock.display()
        ));
        match resumed {
            Some(update) => {
                refusal.recoverable_by(failed_at(first_step_of(update)), &update.rollback)
            }
            None => refusal.at(failed_at(ApplyStep::Snapshot)),
        }
    }
}
