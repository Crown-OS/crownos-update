//! The hidden rEFInd entry that boots the kept kernel pair.

use anyhow::Context;
use update_manifest::ReleaseVersion;
use update_proto::SnapperNumber;

use super::stanza::{NO_ROLLBACK_STANZA, rollback_stanza};
use crate::{paths::Paths, utils::atomic_write::write_atomically};

pub(super) async fn write_entry(
    paths: &Paths,
    from: &ReleaseVersion,
    number: SnapperNumber,
) -> anyhow::Result<()> {
    let cmdline = tokio::fs::read_to_string(&paths.kernel_cmdline)
        .await
        .with_context(|| format!("cannot read {}", paths.kernel_cmdline.display()))?;
    write_stanza(paths, &rollback_stanza(from, &cmdline, number)).await
}

pub(super) async fn remove_entry(paths: &Paths) -> anyhow::Result<()> {
    write_stanza(paths, NO_ROLLBACK_STANZA).await
}

async fn write_stanza(paths: &Paths, stanza: &str) -> anyhow::Result<()> {
    write_atomically(&paths.rollback_stanza, stanza.as_bytes())
        .await
        .with_context(|| format!("cannot write {}", paths.rollback_stanza.display()))
}
