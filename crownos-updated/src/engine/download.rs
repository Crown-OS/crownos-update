use anyhow::Context;
use update_manifest::{Channel, chain::channel_of};
use update_proto::{DownloadStatus, FailedStep, Phase};

use super::{AtStep, Engine, StepFailure, pacman::Transaction};
use crate::{pacman_conf::with_channel, utils::atomic_write::write_atomically};

impl Engine {
    pub(super) async fn download(&self) -> Result<(), StepFailure> {
        let next = self
            .published
            .with(|snapshot| snapshot.next.clone())
            .context("no update is available")
            .at(FailedStep::Download)?;
        self.begin(Phase::Downloading).await;
        self.write_override_conf(channel_of(&next.version))
            .await
            .at(FailedStep::Download)?;
        self.run_pacman(
            Transaction::DownloadOnly,
            &next.new_packages,
            Phase::Downloading,
        )
        .await
        .at(FailedStep::Download)?;
        let needed_restart = self
            .preview_restart_need(&next.new_packages, next.needed_restart.clone())
            .await;
        self.transition(|snapshot| {
            if let Some(next) = &mut snapshot.next {
                next.download = DownloadStatus::Complete;
                next.needed_restart = needed_restart;
            }
            snapshot.phase = Phase::Idle;
        })
        .await;
        Ok(())
    }

    /// A copy of `/etc/pacman.conf` with `[crownos]` on `channel`, so the
    /// installed configuration changes only after the update succeeded.
    pub(super) async fn write_override_conf(&self, channel: Channel) -> anyhow::Result<()> {
        let paths = &self.paths;
        let conf = tokio::fs::read_to_string(&paths.pacman_conf)
            .await
            .with_context(|| format!("cannot read {}", paths.pacman_conf.display()))?;
        tokio::fs::create_dir_all(&paths.runtime_directory)
            .await
            .with_context(|| format!("cannot create {}", paths.runtime_directory.display()))?;
        write_atomically(
            &paths.override_pacman_conf,
            with_channel(&conf, channel)?.as_bytes(),
        )
        .await
        .with_context(|| format!("cannot write {}", paths.override_pacman_conf.display()))
    }
}
