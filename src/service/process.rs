//! Fixed, shell-owned subprocesses. Keep the protocol streams private even
//! when a command inherits handles or writes more diagnostics than expected.
use anyhow::{Context, Result};
use std::{
    ffi::OsStr,
    process::{Output, Stdio},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::Command,
};

pub(super) fn command(program: impl AsRef<OsStr>) -> Command {
    let mut cmd = Command::new(program);
    #[cfg(target_os = "linux")]
    crate::worker::prepare_linux_environment(cmd.as_std_mut());
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
    cmd
}

pub(super) async fn read_tail(
    mut pipe: impl AsyncRead + Unpin,
    limit: usize,
) -> std::io::Result<Vec<u8>> {
    let mut output = Vec::new();
    let mut buffer = [0; 8192];
    loop {
        let n = pipe.read(&mut buffer).await?;
        if n == 0 {
            break;
        }
        output.extend_from_slice(&buffer[..n]);
        // Amortize compaction for verbose installers.
        if output.len() > limit.saturating_add(65536) {
            output.drain(..output.len() - limit);
        }
    }
    output.drain(..output.len().saturating_sub(limit));
    Ok(output)
}

pub(super) async fn run(cmd: &mut Command, timeout: Duration, limit: usize) -> Result<Output> {
    let mut child = cmd.kill_on_drop(true).spawn()?;
    let out = child.stdout.take().context("Missing command output")?;
    let err = child.stderr.take().context("Missing command diagnostics")?;
    let outcome = tokio::time::timeout(timeout, async {
        tokio::try_join!(child.wait(), read_tail(out, limit), read_tail(err, limit))
    })
    .await;
    let (status, stdout, stderr) = match outcome {
        Ok(result) => result?,
        Err(_) => {
            let _ = child.kill().await;
            return Err(super::error(
                "COMMAND_TIMEOUT",
                "The command did not finish in time.",
            ));
        }
    };
    Ok(Output {
        status,
        stdout,
        stderr,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn only_retains_the_end_of_verbose_commands() {
        let mut data = vec![b'x'; 100_000];
        data.extend_from_slice(b"done");
        assert_eq!(read_tail(&data[..], 4).await.unwrap(), b"done");
    }
}
