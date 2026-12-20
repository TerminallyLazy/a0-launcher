//! Keep all host interaction behind this boundary so tests never need a
//! package manager, a daemon, the user's real profile or administrator access.
use super::super::{command, discovery, error, run};
use super::Socket;
use anyhow::{Context, Result};
use std::{cell::Cell, io::ErrorKind, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    net::UnixStream,
    time::timeout,
};

pub(super) trait Host {
    fn is_root(&self) -> bool;
    async fn username(&self) -> String;
    async fn desktop_installed(&self) -> bool;
    fn desktop_socket(&self) -> Result<String>;
    async fn probe(&self, path: &str) -> Socket;
    async fn check(&self, program: &str, args: &[&str]) -> Option<String>;
    async fn launch(
        &self,
        program: &str,
        args: &[&str],
        limit: Duration,
        installing: Option<&dyn Fn()>,
    ) -> Result<Option<i32>>;
}

pub(super) struct System;

impl Host for System {
    fn is_root(&self) -> bool {
        // SAFETY: getuid takes no arguments and cannot fail.
        unsafe { libc::getuid() == 0 }
    }

    async fn username(&self) -> String {
        if let Ok(name) = std::env::var("SUDO_USER")
            && !name.is_empty()
        {
            return name;
        }
        self.check("id", &["-un"]).await.unwrap_or_default()
    }

    async fn desktop_installed(&self) -> bool {
        tokio::fs::try_exists("/opt/docker-desktop")
            .await
            .unwrap_or(false)
    }

    fn desktop_socket(&self) -> Result<String> {
        dirs::home_dir()
            .filter(|p| p.is_absolute())
            .and_then(|p| {
                p.join(".docker/desktop/docker.sock")
                    .into_os_string()
                    .into_string()
                    .ok()
            })
            .ok_or_else(|| {
                error(
                    "RUNTIME_START_FAILED",
                    "Docker Desktop's socket path is unavailable.",
                )
            })
    }

    async fn probe(&self, path: &str) -> Socket {
        let limit = Duration::from_millis(1500);
        if discovery::probe(&format!("unix://{path}"), limit).await {
            return Socket::Ready;
        }
        // A failed Docker API ping may be due to group membership. An open
        // socket alone must never be taken as proof of a functioning daemon.
        match timeout(limit, UnixStream::connect(path)).await {
            Ok(Err(err)) if err.kind() == ErrorKind::PermissionDenied => Socket::Denied,
            _ => Socket::Unavailable,
        }
    }

    async fn check(&self, program: &str, args: &[&str]) -> Option<String> {
        let result = run(command(program).args(args), Duration::from_secs(5), 8192)
            .await
            .ok()?;
        result
            .status
            .success()
            .then(|| String::from_utf8_lossy(&result.stdout).trim().to_owned())
    }

    async fn launch(
        &self,
        program: &str,
        args: &[&str],
        limit: Duration,
        installing: Option<&dyn Fn()>,
    ) -> Result<Option<i32>> {
        let mut cmd = command(program);
        cmd.args(args);
        let Some(installing) = installing else {
            return Ok(run(&mut cmd, limit, 0).await?.status.code());
        };
        let mut child = cmd.spawn()?;
        let stdout = child.stdout.take().context("Missing installer output")?;
        let stderr = child
            .stderr
            .take()
            .context("Missing installer diagnostics")?;
        let reported = Cell::new(false);
        let notify = || {
            if !reported.replace(true) {
                installing();
            }
        };
        let (status, _, _) = timeout(limit, async {
            tokio::try_join!(child.wait(), drain(stdout, &notify), drain(stderr, &notify))
        })
        .await
        .map_err(|_| error("COMMAND_TIMEOUT", "The command did not finish in time."))??;
        Ok(status.code())
    }
}

// Look for actual package activity after authorization, without buffering
// verbose installer logs or forwarding raw package output to the dashboard.
async fn drain(mut pipe: impl AsyncRead + Unpin, notify: &dyn Fn()) -> std::io::Result<()> {
    let mut buf = [0u8; 8192];
    let mut tail = 0;
    loop {
        let read = pipe.read(&mut buf[tail..]).await?;
        if read == 0 {
            return Ok(());
        }
        let chunk = &mut buf[..tail + read];
        chunk.make_ascii_lowercase();
        if ["install", "unpack", "setting up", "download", "fetch"]
            .iter()
            .any(|word| chunk.windows(word.len()).any(|s| s == word.as_bytes()))
        {
            notify();
            tokio::io::copy(&mut pipe, &mut tokio::io::sink()).await?;
            return Ok(());
        }
        // Retain enough bytes for a keyword split between reads.
        tail = chunk.len().min("setting up".len() - 1);
        chunk.copy_within(chunk.len() - tail.., 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn recognizes_split_activity_after_long_output_once() {
        let mut bytes = vec![b'x'; 8190];
        bytes.extend_from_slice(b"SeTTing up docker.io\nDownloading files\n");
        let count = Cell::new(0);
        drain(&bytes[..], &|| count.set(count.get() + 1))
            .await
            .unwrap();
        assert_eq!(count.get(), 1);
    }
}
