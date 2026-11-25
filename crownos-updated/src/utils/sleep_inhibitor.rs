//! A `systemd-inhibit` lock that lasts as long as the value lives.

use std::{process::Stdio, time::Duration};

use anyhow::{Context, bail};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::{Child, ChildStderr, ChildStdin, ChildStdout, Command},
    time::timeout,
};

use crate::paths::Paths;

const BLOCKED_ACTIONS: &str = "sleep:shutdown:idle:handle-lid-switch:handle-power-key:handle-suspend-key:handle-hibernate-key";
const HOLDER_SCRIPT: &str = "echo held; exec cat";
const LOCK_TIMEOUT: Duration = Duration::from_secs(5);
const ERROR_TIMEOUT: Duration = Duration::from_secs(1);

/// The lock ends when `systemd-inhibit` exits. It exits when `cat` reads the
/// end of its input, so closing the input releases the lock, also when the
/// daemon dies. The output pipes stay open as long as the lock: a write to a
/// closed pipe would end `systemd-inhibit` without a message.
pub struct SleepInhibitor {
    _input: ChildStdin,
    _output: BufReader<ChildStdout>,
    _errors: ChildStderr,
    _holder: Child,
}

async fn first_error_line(errors: ChildStderr) -> String {
    let mut line = String::new();
    let read = timeout(ERROR_TIMEOUT, BufReader::new(errors).read_line(&mut line)).await;
    match read {
        Ok(Ok(bytes)) if bytes > 0 => line.trim().to_owned(),
        _ => "no message".to_owned(),
    }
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
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .context("cannot start systemd-inhibit")?;
        let (Some(input), Some(output), Some(errors)) = (
            holder.stdin.take(),
            holder.stdout.take(),
            holder.stderr.take(),
        ) else {
            bail!("systemd-inhibit has no pipes");
        };
        let mut output = BufReader::new(output);
        let mut first_line = String::new();
        let lock_taken = timeout(LOCK_TIMEOUT, output.read_line(&mut first_line)).await;
        if !matches!(lock_taken, Ok(Ok(bytes)) if bytes > 0) {
            if let Err(error) = holder.start_kill() {
                tracing::warn!("cannot stop systemd-inhibit: {error}");
            }
            bail!(
                "systemd-inhibit did not take the lock: {}",
                first_error_line(errors).await
            );
        }
        Ok(Self {
            _input: input,
            _output: output,
            _errors: errors,
            _holder: holder,
        })
    }
}
