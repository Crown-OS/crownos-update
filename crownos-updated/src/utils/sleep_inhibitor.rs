//! A `systemd-inhibit` lock that lasts as long as the value lives.

use std::{process::Stdio, time::Duration};

use anyhow::{Context, bail};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::{Child, ChildStdin, Command},
    time::timeout,
};

use crate::paths::Paths;

const BLOCKED_ACTIONS: &str = "sleep:shutdown:idle:handle-lid-switch:handle-power-key:handle-suspend-key:handle-hibernate-key:handle-reboot-key";
const HOLDER_SCRIPT: &str = "echo held; exec cat";
const LOCK_TIMEOUT: Duration = Duration::from_secs(5);

/// The lock ends when `systemd-inhibit` exits. It exits when `cat` reads the
/// end of its input, so closing the input releases the lock, also when the
/// daemon dies.
pub struct SleepInhibitor {
    _input: ChildStdin,
    _holder: Child,
}

impl SleepInhibitor {
    /// Returns after the lock is taken.
    pub async fn hold(paths: &Paths, why: &str) -> anyhow::Result<Self> {
        let mut holder = Command::new(&paths.tools.systemd_inhibit)
            .arg(format!("--what={BLOCKED_ACTIONS}"))
            .args(["--mode=block", "--who=CrownOS update"])
            .arg(format!("--why={why}"))
            .args(["sh", "-c", HOLDER_SCRIPT])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .context("cannot start systemd-inhibit")?;
        let (Some(input), Some(output)) = (holder.stdin.take(), holder.stdout.take()) else {
            bail!("systemd-inhibit has no pipes");
        };
        let mut first_line = String::new();
        let lock_taken = timeout(
            LOCK_TIMEOUT,
            BufReader::new(output).read_line(&mut first_line),
        )
        .await;
        if !matches!(lock_taken, Ok(Ok(bytes)) if bytes > 0) {
            if let Err(error) = holder.start_kill() {
                tracing::warn!("cannot stop systemd-inhibit: {error}");
            }
            bail!("systemd-inhibit did not take the lock");
        }
        Ok(Self {
            _input: input,
            _holder: holder,
        })
    }
}
