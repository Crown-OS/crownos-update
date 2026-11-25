use std::{ffi::OsString, path::Path};

use anyhow::Context;
use tokio::process::Command;
use update_manifest::PackageName;
use update_proto::Phase;

use super::Engine;
use tokio::task::spawn_blocking;

use crate::{process::stream, utils::private_dbpath::prepare_private_dbpath};

const NO_LOG_FILE: &str = "/dev/null";

/// The pacman operations that move the system to the next release.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Transaction {
    /// Downloads the packages into the shared cache. It uses a private
    /// database path, so it never takes the system lock and a running
    /// package manager of the user does not block it.
    DownloadOnly,
    /// Lists the packages that the upgrade installs, from the databases that
    /// `DownloadOnly` synced.
    Preview,
    /// The real upgrade. It uses the system database.
    Upgrade,
}

impl Transaction {
    fn uses_private_dbpath(self) -> bool {
        self != Self::Upgrade
    }
}

/// The arguments of one pacman run. The operation comes first, so a person
/// who reads the process list sees at once what pacman does.
pub(super) fn pacman_arguments(
    transaction: Transaction,
    override_conf: &Path,
    private_dbpath: &Path,
    new_packages: &[PackageName],
) -> Vec<OsString> {
    let mut arguments: Vec<OsString> = match transaction {
        Transaction::DownloadOnly => vec!["-Syuw".into(), "--noconfirm".into()],
        Transaction::Preview => vec![
            "-Sup".into(),
            "--print-format".into(),
            "%n".into(),
            "--needed".into(),
        ],
        Transaction::Upgrade => vec!["-Syu".into(), "--noconfirm".into()],
    };
    arguments.extend(["--config".into(), override_conf.into()]);
    if transaction.uses_private_dbpath() {
        arguments.extend([
            "--dbpath".into(),
            private_dbpath.into(),
            "--logfile".into(),
            NO_LOG_FILE.into(),
        ]);
    }
    if new_packages.is_empty() {
        return arguments;
    }
    if transaction != Transaction::Preview {
        arguments.push("--needed".into());
    }
    arguments.push("--".into());
    arguments.extend(new_packages.iter().map(|package| package.as_str().into()));
    arguments
}

impl Engine {
    /// A pacman command against the override configuration. New packages join
    /// the system upgrade after `--`, so no name reads as an option.
    pub(super) async fn pacman_command(
        &self,
        transaction: Transaction,
        new_packages: &[PackageName],
    ) -> anyhow::Result<Command> {
        let paths = &self.paths;
        if transaction.uses_private_dbpath() {
            let (system, private) = (paths.system_dbpath.clone(), paths.private_dbpath.clone());
            spawn_blocking(move || prepare_private_dbpath(&system, &private))
                .await
                .context("the database preparation stopped")?
                .with_context(|| format!("cannot prepare {}", paths.private_dbpath.display()))?;
        }
        let mut command = Command::new(&paths.tools.pacman);
        command.args(pacman_arguments(
            transaction,
            &paths.override_pacman_conf,
            &paths.private_dbpath,
            new_packages,
        ));
        Ok(command)
    }

    pub(super) async fn run_pacman(
        &self,
        transaction: Transaction,
        new_packages: &[PackageName],
        phase: Phase,
    ) -> anyhow::Result<()> {
        let mut command = self.pacman_command(transaction, new_packages).await?;
        stream(&mut command, |line| self.published.line(phase, line)).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arguments(transaction: Transaction, packages: &[&str]) -> anyhow::Result<String> {
        let packages: Vec<PackageName> = packages
            .iter()
            .map(|name| PackageName::try_from(*name))
            .collect::<Result<_, _>>()?;
        let arguments = pacman_arguments(
            transaction,
            Path::new("/run/conf"),
            Path::new("/db"),
            &packages,
        );
        let words: Vec<_> = arguments
            .iter()
            .map(|word| word.to_string_lossy())
            .collect();
        Ok(words.join(" "))
    }

    #[test]
    fn a_download_uses_the_private_database() -> anyhow::Result<()> {
        assert_eq!(
            arguments(Transaction::DownloadOnly, &["crowndock"])?,
            "-Syuw --noconfirm --config /run/conf --dbpath /db --logfile /dev/null \
             --needed -- crowndock"
        );
        assert_eq!(
            arguments(Transaction::DownloadOnly, &[])?,
            "-Syuw --noconfirm --config /run/conf --dbpath /db --logfile /dev/null"
        );
        Ok(())
    }

    #[test]
    fn a_preview_prints_names_and_keeps_new_packages_after_the_separator() -> anyhow::Result<()> {
        assert_eq!(
            arguments(Transaction::Preview, &["crowndock"])?,
            "-Sup --print-format %n --needed --config /run/conf --dbpath /db \
             --logfile /dev/null -- crowndock"
        );
        assert_eq!(
            arguments(Transaction::Preview, &[])?,
            "-Sup --print-format %n --needed --config /run/conf --dbpath /db --logfile /dev/null"
        );
        Ok(())
    }

    #[test]
    fn the_upgrade_uses_the_system_database() -> anyhow::Result<()> {
        assert_eq!(
            arguments(Transaction::Upgrade, &["crowndock"])?,
            "-Syu --noconfirm --config /run/conf --needed -- crowndock"
        );
        assert_eq!(
            arguments(Transaction::Upgrade, &[])?,
            "-Syu --noconfirm --config /run/conf"
        );
        Ok(())
    }
}
