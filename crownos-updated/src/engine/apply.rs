use std::os::unix::fs::PermissionsExt;

use anyhow::Context;
use tokio::process::Command;
use update_manifest::{PackageName, Platform, ReleaseVersion, chain::channel_of};
use update_proto::{ApplyStep, FailedStep, Failure, NextRelease, Phase, Rollback};

use super::{
    AtStep, Engine, StepFailure,
    pacman::Transaction,
    persisted::{AppliedMarker, InProgressUpdate},
};
use crate::{
    process::stream,
    rollback::{
        BootLoader, create_rollback_snapshot, delete_snapshot, prune_replaced_roots,
        prune_rollback_snapshots, rollback_snapshot_exists,
    },
    utils::{
        atomic_write::write_atomically, boot_marker::BootMarker,
        installed_platform::installed_platform, sleep_inhibitor::SleepInhibitor,
    },
};

const EXECUTABLE_BITS: u32 = 0o111;

pub(super) fn failed_at(step: ApplyStep) -> FailedStep {
    FailedStep::Apply(step)
}

pub(super) fn first_step_of(update: &InProgressUpdate) -> ApplyStep {
    update
        .completed
        .following()
        .unwrap_or(ApplyStep::RecordApplied)
}

impl Engine {
    /// A fresh update makes the snapshot, keeps the kernel and writes the
    /// rollback entry; nothing before the pacman upgrade touches the installed
    /// system. An update that already has its rollback continues where it
    /// stopped and never makes a second snapshot.
    pub(super) async fn apply(&self) -> Result<(), StepFailure> {
        let (next, installed, failure, unfinished) = self.published.with(|snapshot| {
            (
                snapshot.next.clone(),
                snapshot.installed.clone(),
                snapshot.failure.clone(),
                snapshot.in_progress.clone(),
            )
        });
        let next = next
            .context("no update is available")
            .at(failed_at(ApplyStep::Snapshot))?;
        let (platform, boot_loader) =
            self.update_target(&next)
                .await
                .map_err(|error| StepFailure {
                    step: failed_at(
                        unfinished
                            .and_then(|update| update.completed.following())
                            .unwrap_or(ApplyStep::Snapshot),
                    ),
                    error,
                    rollback: failure
                        .as_ref()
                        .and_then(|failure| failure.rollback.clone()),
                })?;
        let resumed = self
            .resumable_update(boot_loader, &next, installed.as_ref(), failure.as_ref())
            .await;
        self.refuse_while_packages_are_installed(resumed.as_ref())
            .await?;
        let _awake;
        let update = match resumed {
            Some(update) => {
                _awake = self.start_apply(first_step_of(&update), &next).await?;
                update
            }
            None => {
                boot_loader
                    .require_ready(&self.paths, platform)
                    .await
                    .at(failed_at(ApplyStep::Snapshot))?;
                let from = installed
                    .context("cannot tell which CrownOS release is installed")
                    .at(failed_at(ApplyStep::Snapshot))?;
                _awake = self.start_apply(ApplyStep::Snapshot, &next).await?;
                let rollback = self
                    .prepare_rollback(boot_loader, &from, &next.version)
                    .await?;
                InProgressUpdate {
                    from,
                    to: next.version.clone(),
                    restart: next.restart_after_install(),
                    new_packages: next.new_packages.clone(),
                    retired_packages: self.retired_packages_of(&next).await,
                    rollback,
                    completed: ApplyStep::KeepKernel,
                    watched_versions: self.read_restart_relevant_versions().await,
                }
            }
        };
        self.continue_update(boot_loader, update).await
    }

    /// The platform of this system and its boot loader, for a release that fits
    /// them. The saved manifest was checked against the platform when it was
    /// downloaded; the check here covers a state directory from another system.
    async fn update_target(&self, next: &NextRelease) -> anyhow::Result<(Platform, BootLoader)> {
        let platform = installed_platform(&self.paths).await?;
        if let Some(manifest) = self.store.load_next_manifest(&next.version).await {
            manifest.expect_platform(platform)?;
        }
        self.conf_on_channel(channel_of(&next.version)).await?;
        Ok((platform, BootLoader::of(platform)?))
    }

    /// The choice to update ends a rollback hold. The apply stops when the
    /// end of the hold cannot be recorded, because the hold would come back
    /// after a restart of the daemon. The lock against sleep and shutdown
    /// lasts until the apply returns, so a computer that goes to sleep cannot
    /// stop the update halfway.
    async fn start_apply(
        &self,
        step: ApplyStep,
        next: &NextRelease,
    ) -> Result<Option<SleepInhibitor>, StepFailure> {
        let phase = Phase::Applying(step);
        self.begin(phase).await;
        self.release_rolled_back_hold()
            .await
            .context("cannot record the end of the rollback hold")
            .at(failed_at(step))?;
        let why = format!("Installing CrownOS {}", next.version);
        Ok(match SleepInhibitor::hold(&self.paths, &why).await {
            Ok(inhibitor) => Some(inhibitor),
            Err(error) => {
                self.published
                    .line(phase, &format!("Cannot keep the computer awake: {error:#}"));
                None
            }
        })
    }

    /// The recorded unfinished update to `next`, else the rollback of a
    /// failed earlier attempt from the installed release whose snapshot still
    /// exists. The boot entry is written again for that snapshot, so the
    /// failure hint always names an entry that exists.
    async fn resumable_update(
        &self,
        boot_loader: BootLoader,
        next: &NextRelease,
        installed: Option<&ReleaseVersion>,
        failure: Option<&Failure>,
    ) -> Option<InProgressUpdate> {
        if let Some(update) = self.store.load_in_progress().await
            && update.to == next.version
        {
            return Some(update);
        }
        let rollback = failure?.rollback.clone()?;
        if Some(&rollback.from) != installed {
            return None;
        }
        match rollback_snapshot_exists(&self.paths, rollback.snapshot).await {
            Ok(true) => {}
            Ok(false) => return None,
            Err(error) => {
                tracing::warn!("cannot list the rollback snapshots: {error:#}");
                return None;
            }
        }
        if let Err(error) = boot_loader
            .write_rollback_entry(&self.paths, &rollback.from, rollback.snapshot)
            .await
        {
            tracing::warn!("cannot write the rollback entry again: {error:#}");
            return None;
        }
        Some(InProgressUpdate {
            from: rollback.from.clone(),
            to: next.version.clone(),
            restart: next.restart_after_install(),
            new_packages: next.new_packages.clone(),
            retired_packages: self.retired_packages_of(next).await,
            rollback,
            completed: ApplyStep::KeepKernel,
            watched_versions: self.read_restart_relevant_versions().await,
        })
    }

    /// Read once, when the update starts: a later check can remove the saved manifest.
    async fn retired_packages_of(&self, next: &NextRelease) -> Vec<PackageName> {
        match self.store.load_next_manifest(&next.version).await {
            Some(manifest) => manifest.retired,
            None => {
                tracing::warn!(
                    "the saved manifest of {} is not available, so no package is retired",
                    next.version
                );
                Vec::new()
            }
        }
    }

    /// Snapshot, kept kernel and boot entry. A failure after the snapshot
    /// deletes it again, so no rollback without a boot entry is left behind.
    async fn prepare_rollback(
        &self,
        boot_loader: BootLoader,
        from: &ReleaseVersion,
        to: &ReleaseVersion,
    ) -> Result<Rollback, StepFailure> {
        let number = create_rollback_snapshot(&self.paths, from, to)
            .await
            .at(failed_at(ApplyStep::Snapshot))?;
        self.enter(ApplyStep::KeepKernel).await;
        let prepared = match boot_loader.keep_kernel(&self.paths).await {
            Ok(()) => {
                boot_loader
                    .write_rollback_entry(&self.paths, from, number)
                    .await
            }
            Err(error) => Err(error),
        };
        if let Err(error) = prepared {
            if let Err(cleanup) = boot_loader.remove_rollback_entry(&self.paths).await {
                tracing::warn!("cannot remove the rollback entry: {cleanup:#}");
            }
            if let Err(cleanup) = delete_snapshot(&self.paths, number).await {
                tracing::warn!("cannot delete snapshot {number}: {cleanup:#}");
            }
            return Err(error.context(
                "the rollback entry in the boot menu is unavailable until the next update",
            ))
            .at(failed_at(ApplyStep::KeepKernel));
        }
        if let Err(error) = prune_rollback_snapshots(&self.paths, number).await {
            tracing::warn!("cannot delete older rollback snapshots: {error:#}");
        }
        if let Err(error) = prune_replaced_roots(&self.paths).await {
            tracing::warn!("cannot delete the roots that earlier rollbacks replaced: {error:#}");
        }
        Ok(Rollback {
            snapshot: number,
            from: from.clone(),
        })
    }

    /// Runs every step after `update.completed` and records each one, so a
    /// restart of the daemon continues at the right step.
    async fn continue_update(
        &self,
        boot_loader: BootLoader,
        mut update: InProgressUpdate,
    ) -> Result<(), StepFailure> {
        let start = first_step_of(&update);
        let rollback = update.rollback.clone();
        self.record_progress(&update)
            .await
            .recoverable_by(failed_at(start), &rollback)?;
        if start <= ApplyStep::Install {
            self.enter(ApplyStep::Install).await;
            self.install(boot_loader, &update)
                .await
                .recoverable_by(failed_at(ApplyStep::Install), &rollback)?;
            update.restart = self.restart_found_after_install(&update).await;
            update.completed = ApplyStep::Install;
            self.record_progress(&update)
                .await
                .recoverable_by(failed_at(ApplyStep::SwitchChannel), &rollback)?;
        }
        if start <= ApplyStep::SwitchChannel {
            self.enter(ApplyStep::SwitchChannel).await;
            self.switch_channel(&update.to)
                .await
                .recoverable_by(failed_at(ApplyStep::SwitchChannel), &rollback)?;
            update.completed = ApplyStep::SwitchChannel;
            self.record_progress(&update)
                .await
                .recoverable_by(failed_at(ApplyStep::PostUpdate), &rollback)?;
        }
        if start <= ApplyStep::PostUpdate {
            self.enter(ApplyStep::PostUpdate).await;
            self.post_update(&update)
                .await
                .recoverable_by(failed_at(ApplyStep::PostUpdate), &rollback)?;
            update.completed = ApplyStep::PostUpdate;
            self.record_progress(&update)
                .await
                .recoverable_by(failed_at(ApplyStep::RecordApplied), &rollback)?;
        }
        self.enter(ApplyStep::RecordApplied).await;
        self.finish(update)
            .await
            .recoverable_by(failed_at(ApplyStep::RecordApplied), &rollback)
    }

    async fn enter(&self, step: ApplyStep) {
        self.transition(|snapshot| snapshot.phase = Phase::Applying(step))
            .await;
    }

    async fn record_progress(&self, update: &InProgressUpdate) -> anyhow::Result<()> {
        self.store
            .save_in_progress(update)
            .await
            .context("cannot record the progress of the update")?;
        self.transition(|snapshot| snapshot.in_progress = Some(update.summary()))
            .await;
        Ok(())
    }

    async fn install(
        &self,
        boot_loader: BootLoader,
        update: &InProgressUpdate,
    ) -> anyhow::Result<()> {
        self.write_override_conf(channel_of(&update.to)).await?;
        self.run_pacman(
            Transaction::Upgrade,
            &update.new_packages,
            Phase::Applying(ApplyStep::Install),
        )
        .await?;
        boot_loader.require_new_kernel(&self.paths).await
    }

    async fn switch_channel(&self, to: &ReleaseVersion) -> anyhow::Result<()> {
        let path = &self.paths.pacman_conf;
        let conf = self.conf_on_channel(channel_of(to)).await?;
        write_atomically(path, conf.as_bytes())
            .await
            .with_context(|| format!("cannot write {}", path.display()))
    }

    /// The system changes that follow the transaction. Each one is safe to
    /// run again when a failed update continues.
    async fn post_update(&self, update: &InProgressUpdate) -> anyhow::Result<()> {
        self.remove_retired_packages(&update.retired_packages)
            .await?;
        self.enable_new_preset_units().await?;
        self.run_post_update(&update.from, &update.to).await
    }

    async fn run_post_update(
        &self,
        from: &ReleaseVersion,
        to: &ReleaseVersion,
    ) -> anyhow::Result<()> {
        let script = &self.paths.post_update;
        let executable = tokio::fs::metadata(script).await.is_ok_and(|metadata| {
            metadata.is_file() && metadata.permissions().mode() & EXECUTABLE_BITS != 0
        });
        if !executable {
            return Ok(());
        }
        let mut command = Command::new(script);
        command
            .env("CROWNOS_FROM_VERSION", from.to_string())
            .env("CROWNOS_TO_VERSION", to.to_string());
        stream(&mut command, |line| {
            self.published
                .line(Phase::Applying(ApplyStep::PostUpdate), line)
        })
        .await
    }

    async fn finish(&self, update: InProgressUpdate) -> anyhow::Result<()> {
        let marker = AppliedMarker {
            version: update.to,
            from: update.from,
            restart: update.restart,
            boot: BootMarker::current(&self.paths).await,
        };
        self.store
            .save_applied(&marker)
            .await
            .context("cannot record the applied update")?;
        if let Err(error) = self.store.clear_in_progress().await {
            tracing::warn!("cannot remove the in-progress record: {error}");
        }
        if let Err(error) = self.store.clear_next().await {
            tracing::warn!("cannot remove the applied release files: {error}");
        }
        let pending = marker.pending_restart();
        self.transition(|snapshot| {
            snapshot.channel = Some(channel_of(&pending.version));
            snapshot.installed = Some(pending.version.clone());
            snapshot.next = None;
            snapshot.in_progress = None;
            snapshot.pending_restart = Some(pending);
            snapshot.phase = Phase::Idle;
        })
        .await;
        Ok(())
    }
}
