//! Only the official, complete installer may repair a missing or incompatible
//! command. An existing compatible CLI always owns its own update.
use super::{command, probe_cli};
use crate::service::{process::read_tail, read_bounded, releases, text};
use anyhow::{Context, Result, ensure};
use regex::Regex;
use semver::Version;
use serde_json::Value;
use std::{io::Write, path::Path, sync::LazyLock, time::Duration};
use tokio::process::Command;

const LATEST: &str = "https://api.github.com/repos/agent0ai/a0-connector/releases/latest";
#[cfg(windows)]
const INSTALLER: &str = "https://raw.githubusercontent.com/agent0ai/a0-connector/main/install.ps1";
#[cfg(not(windows))]
const INSTALLER: &str = "https://raw.githubusercontent.com/agent0ai/a0-connector/main/install.sh";

fn version(input: &str) -> Option<Version> {
    static VERSION: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)\bv?([0-9]+\.[0-9]+(?:\.[0-9]+)?)\b").unwrap());
    releases::version(&VERSION.captures(input)?[1]).ok()
}

async fn download(url: &str, timeout: Duration) -> Result<Vec<u8>> {
    let client = reqwest::Client::builder()
        .user_agent("A0-Launcher")
        .redirect(reqwest::redirect::Policy::none())
        .https_only(true)
        .timeout(timeout)
        .build()?;
    let mut request = client.get(url);
    if url == LATEST {
        request = request.header("Accept", "application/vnd.github+json");
    }
    let response = request.send().await?;
    // Reject partial content and redirects, even when the body looks valid.
    ensure!(response.status() == reqwest::StatusCode::OK);
    read_bounded(response, 1024 * 1024).await
}

async fn latest() -> Option<Version> {
    let bytes = download(LATEST, Duration::from_secs(10)).await.ok()?;
    let release: Value = serde_json::from_slice(&bytes).ok()?;
    version(text(&release["tag_name"]))
}

fn newer(current: Option<Version>, latest: Option<Version>) -> bool {
    latest.is_some_and(|target| current.is_none_or(|installed| target > installed))
}

pub(super) async fn outdated(binary: &Path) -> bool {
    let (current, release) = tokio::join!(probe_cli(binary, &["--version"]), latest());
    newer(current.as_deref().and_then(version), release)
}

fn installer_command(script: &Path, windows: bool) -> Command {
    let mut shell = if windows {
        let mut powershell = command("powershell.exe");
        powershell.args([
            "-NoLogo",
            "-NoProfile",
            "-ExecutionPolicy",
            "RemoteSigned",
            "-NonInteractive",
            "-File",
        ]);
        powershell
    } else {
        command("/bin/sh")
    };
    shell.arg(script);
    shell
}

async fn execute_installer(scratch: &Path, script: Vec<u8>) -> Result<()> {
    ensure!(!script.is_empty());
    let scratch = scratch.to_owned();
    let path = tokio::task::spawn_blocking(move || -> Result<_> {
        let mut file = tempfile::Builder::new()
            .prefix("a0-cli-install-")
            .suffix(if cfg!(windows) { ".ps1" } else { ".sh" })
            .tempfile_in(scratch)?;
        file.write_all(&script)?;
        file.flush()?;
        // Close the writer before PowerShell opens the file. TempPath keeps
        // the file alive until the child finishes, including after a timeout.
        Ok(file.into_temp_path())
    })
    .await??;
    let mut cmd = installer_command(&path, cfg!(windows));
    supervise(&mut cmd, false).await
}

pub(super) async fn install(scratch: &Path) -> Result<()> {
    let script = download(INSTALLER, Duration::from_secs(30)).await?;
    execute_installer(scratch, script).await
}

pub(super) async fn update(binary: &Path) -> Result<()> {
    supervise(command(binary).arg("update"), true).await
}

async fn supervise(cmd: &mut Command, updating: bool) -> Result<()> {
    let mut child = cmd.spawn()?;
    let stdout = child.stdout.take().context("Missing CLI output")?;
    let stderr = child.stderr.take().context("Missing CLI diagnostics")?;
    // The update process hands off to another process that inherits these
    // pipes. Waiting for exit alone would report success before installation.
    let (status, out, err) =
        tokio::join!(child.wait(), read_tail(stdout, 8192), read_tail(stderr, 0),);
    err?;
    let out = out?;
    ensure!(status?.success());
    if updating {
        ensure!(
            String::from_utf8_lossy(&out)
                .lines()
                .any(|line| line == "Update complete. Run a0.")
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn release_comparison_accepts_short_versions_and_keeps_offline_installs() {
        assert_eq!(version("a0 2.5"), Some(Version::new(2, 5, 0)));
        assert!(newer(version("a0 2.5.9"), version("v2.6")));
        assert!(newer(None, version("v2.5")));
        assert!(!newer(version("2.5"), version("v2.5.0")));
        assert!(!newer(version("2.7"), version("v2.6")));
        assert!(!newer(version("2.5"), None));
        assert!(!newer(None, version("not a release")));
    }

    #[test]
    fn windows_uses_a_local_script_argument() {
        let path = Path::new(r"C:\Test User's è\example.ps1");
        let cmd = installer_command(path, true);
        let args = cmd.as_std().get_args().collect::<Vec<_>>();
        assert_eq!(cmd.as_std().get_program(), "powershell.exe");
        assert_eq!(
            args,
            [
                "-NoLogo",
                "-NoProfile",
                "-ExecutionPolicy",
                "RemoteSigned",
                "-NonInteractive",
                "-File",
                path.to_str().unwrap()
            ]
        );
    }

    #[tokio::test]
    async fn installer_waits_for_status_and_removes_the_temporary_script() {
        let dir = tempfile::tempdir().unwrap();
        for code in [0, 7] {
            let result = execute_installer(dir.path(), format!("exit {code}\n").into_bytes()).await;
            assert_eq!(result.is_ok(), code == 0);
            assert!(dir.path().read_dir().unwrap().next().is_none());
        }
        assert!(execute_installer(dir.path(), vec![]).await.is_err());
    }
}
