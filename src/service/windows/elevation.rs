//! Request elevation only for the fixed WSL feature setup. Hold the helper
//! process handle rather than waiting on all of WSL's service descendants.
use super::super::process::read_tail;
use super::{Operation, decode, error, powershell};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{path::Path, process::ExitStatus, time::Duration};
use tokio::{
    fs,
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncSeekExt, BufReader, SeekFrom},
    process::Child,
    time::timeout,
};

const STARTED: &str = "A0_WSL_SETUP_STARTED";
const LAUNCH: &str = r#"
$ErrorActionPreference = 'Stop'
$argsList = @('-NoLogo', '-NoProfile', '-ExecutionPolicy', 'RemoteSigned', '-File', ('"' + $env:A0_WSL_SETUP + '"'))
$p = Start-Process -FilePath (Join-Path $PSHOME 'powershell.exe') -ArgumentList $argsList -Verb RunAs -WindowStyle Normal -PassThru
$null = $p.Handle
Write-Output 'A0_WSL_SETUP_STARTED'
$p.WaitForExit()
exit $p.ExitCode
"#;

// Windows PowerShell may turn native stderr into non-terminating ErrorRecords.
// Keep the fallback tied to the exit code, even with redirected stderr.
const SETUP: &str = r#"$ErrorActionPreference = 'Continue'
$setupLog = Join-Path $PSScriptRoot 'setup.log'
$wsl = Join-Path ([Environment]::SystemDirectory) 'wsl.exe'
try {
  & $wsl --install --no-distribution 2>&1 | Tee-Object -FilePath $setupLog -Append -ErrorAction Stop
  if ($LASTEXITCODE -ne 0) {
    & $wsl --install --no-distribution --web-download 2>&1 | Tee-Object -FilePath $setupLog -Append -ErrorAction Stop
  }
  if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
  & $wsl --set-default-version 2 2>&1 | Tee-Object -FilePath $setupLog -Append -ErrorAction Stop
  exit $LASTEXITCODE
} catch {
  $_ | Out-String | Tee-Object -FilePath $setupLog -Append
  exit 1
}
"#;

async fn started(stdout: impl AsyncRead + Unpin, on_start: impl FnOnce()) -> std::io::Result<bool> {
    let mut reader = BufReader::new(stdout);
    let mut line = Vec::new();
    (&mut reader).take(128).read_until(b'\n', &mut line).await?;
    let signaled = decode(&line).trim_end_matches(['\r', '\n']) == STARTED;
    if signaled {
        on_start();
    }
    tokio::io::copy(&mut reader, &mut tokio::io::sink()).await?;
    Ok(signaled)
}

async fn wait_for_setup(
    mut child: Child,
    on_start: impl FnOnce(),
) -> Result<(ExitStatus, bool, Vec<u8>)> {
    let stdout = child
        .stdout
        .take()
        .context("Missing Windows setup output")?;
    let stderr = child
        .stderr
        .take()
        .context("Missing Windows setup diagnostics")?;
    Ok(tokio::try_join!(
        child.wait(),
        started(stdout, on_start),
        read_tail(stderr, 8192)
    )?)
}

async fn log_tail(path: &Path) -> Result<String> {
    let mut file = fs::File::open(path).await?;
    // Seek to an even byte boundary to keep UTF-16LE code units aligned.
    let start = file.metadata().await?.len().saturating_sub(8192) & !1;
    file.seek(SeekFrom::Start(start)).await?;
    let mut bytes = Vec::new();
    file.take(8192).read_to_end(&mut bytes).await?;
    Ok(decode(&bytes))
}

fn diagnostic(log: &str) -> String {
    let cleaned = log
        .lines()
        .filter(|line| {
            let lower = line.to_ascii_lowercase();
            ![
                "password",
                "authorization",
                "credential",
                "token=",
                "secret",
                "api_key",
                "api-key",
                "$argslist",
                "a0_wsl_setup",
            ]
            .iter()
            .any(|key| lower.contains(key))
        })
        .collect::<Vec<_>>()
        .join("\n");
    let value = cleaned.trim();
    let start = value
        .char_indices()
        .rev()
        .nth(1199)
        .map(|(i, _)| i)
        .unwrap_or(0);
    value[start..]
        .chars()
        .filter(|&c| c == '\n' || !c.is_control())
        .collect()
}

async fn finish(dir: &Path, status: Option<(ExitStatus, bool, Vec<u8>)>) -> Result<Value> {
    let success = status
        .as_ref()
        .is_some_and(|(exit, signaled, _)| exit.success() && *signaled);
    let result = if success {
        Ok(
            json!({"state":"needs_followup","detail":"Agent Zero Setup was started. Restart Windows if prompted, then return here to continue."}),
        )
    } else {
        let mut detail = log_tail(&dir.join("setup.log")).await.unwrap_or_default();
        if detail.trim().is_empty()
            && let Some((_, _, stderr)) = &status
        {
            detail = decode(stderr);
        }
        let detail = diagnostic(&detail);
        let message = if status.is_none() {
            "Windows WSL Setup timed out. Check the Windows setup window before retrying."
        } else {
            "Windows WSL Setup did not complete."
        };
        Err(error(
            "RUNTIME_PROVISION_FAILED",
            if detail.is_empty() {
                message.to_owned()
            } else {
                format!("{message}\n{detail}")
            },
        ))
    };
    // A timeout may leave a visible elevated process using the script/log.
    if status.is_some() {
        let _ = fs::remove_dir_all(dir).await;
    }
    result
}

async fn stage_script(path: &Path, body: &str) -> Result<fs::File> {
    let bytes = format!("\u{feff}{body}");
    fs::write(path, &bytes).await?;
    // Refuse replacement, deletion and writes while the user reviews UAC.
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    options.share_mode(1); // FILE_SHARE_READ
    let mut file = options.open(path).await?;
    let mut actual = Vec::new();
    (&mut file)
        .take(bytes.len() as u64 + 1)
        .read_to_end(&mut actual)
        .await?;
    ensure!(
        actual == bytes.as_bytes(),
        error(
            "RUNTIME_PROVISION_FAILED",
            "The Windows setup file changed before launch."
        )
    );
    Ok(file)
}

pub(super) async fn install(op: &Operation) -> Result<Value> {
    op.runtime_progress("Requesting Windows approval", None, "windows_approval");
    let dir = tempfile::Builder::new().prefix("a0-wsl-setup-").tempdir()?;
    let path = dir.path().join("setup.ps1");
    let script = stage_script(&path, SETUP).await?;
    let child = powershell(LAUNCH)
        .env("A0_WSL_SETUP", path)
        .spawn()
        .map_err(|_| {
            error(
                "RUNTIME_PROVISION_FAILED",
                "Could not open Windows PowerShell for WSL Setup.",
            )
        })?;
    // If the Launcher quits while waiting, the elevated process may outlive
    // the hidden parent. Only remove these files on confirmed completion.
    let dir = dir.keep();
    let work = wait_for_setup(child, || {
        op.runtime_progress("Enabling WSL features", None, "enable_wsl")
    });
    let result = timeout(Duration::from_secs(20 * 60), work)
        .await
        .ok()
        .transpose()?;
    drop(script);
    finish(&dir, result).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn approval_follows_only_the_exact_launcher_signal() {
        for (line, expected) in [
            (b"A0_WSL_SETUP_STARTED\r\n".as_slice(), true),
            (b"A0_WSL_SETUP_STARTED_LATE\n", false),
            (b"approval denied\n", false),
        ] {
            let mut approved = false;
            assert_eq!(started(line, || approved = true).await.unwrap(), expected);
            assert_eq!(approved, expected);
        }
        assert!(LAUNCH.contains("-Verb RunAs -WindowStyle Normal -PassThru"));
        assert!(LAUNCH.contains("RemoteSigned") && LAUNCH.contains("$p.WaitForExit()"));
        assert!(LAUNCH.find("$p.Handle").unwrap() < LAUNCH.find(STARTED).unwrap());
        for value in ["Bypass", "-EncodedCommand", "-Wait"] {
            assert!(!LAUNCH.contains(value));
        }
    }

    #[tokio::test]
    async fn timeout_keeps_setup_files_and_a_bounded_utf16_error() {
        let dir = tempfile::tempdir().unwrap();
        let log = format!(
            "\u{feff}{}\npassword=private\nWindows reported: WSL_E_INSTALL_PROCESS_FAILED.\r\n",
            "input ".repeat(3000)
        );
        let file = dir.path().join("setup.log");
        fs::write(
            &file,
            log.encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>(),
        )
        .await
        .unwrap();
        let message = finish(dir.path(), None).await.unwrap_err().to_string();
        assert!(
            message.contains("Windows setup window")
                && message.contains("WSL_E_INSTALL_PROCESS_FAILED")
        );
        assert!(!message.contains("private") && message.len() <= 1300);
        assert!(file.exists());
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn non_elevated_fixture_obeys_native_exit_status_and_retry() {
        // A local PowerShell function stands in for wsl.exe. Never start
        // the real executable or invoke the elevated parent in this test.
        for exit in [0, 7] {
            let dir = tempfile::Builder::new()
                .prefix("test user's space ")
                .tempdir()
                .unwrap();
            let path = dir.path().join("fixture.ps1");
            let body = SETUP.replace(
                "Join-Path ([Environment]::SystemDirectory) 'wsl.exe'",
                "'Test-Wsl'",
            );
            assert!(!body.contains("wsl.exe"));
            let fixture = format!(
                "function Test-Wsl {{ Write-Error 'WSL_TEST_STDERR'; 'WSL_TEST_OUTPUT'; $global:LASTEXITCODE = {exit} }}\n{body}"
            );
            let script = stage_script(&path, &fixture).await.unwrap();
            assert!(
                fs::OpenOptions::new()
                    .write(true)
                    .open(&path)
                    .await
                    .is_err()
            );
            let mut cmd = super::super::command("powershell.exe");
            cmd.args([
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "RemoteSigned",
                "-File",
            ])
            .arg(path);
            let result = super::super::run(&mut cmd, Duration::from_secs(15), 8192)
                .await
                .unwrap();
            drop(script);
            assert_eq!(result.status.code(), Some(exit));
            let log = log_tail(&dir.path().join("setup.log")).await.unwrap();
            assert!(log.contains("WSL_TEST_STDERR"));
            assert_eq!(
                log.lines()
                    .filter(|line| line.trim() == "WSL_TEST_OUTPUT")
                    .count(),
                2
            );
            let result = finish(dir.path(), Some((result.status, true, result.stderr))).await;
            assert!(!dir.path().exists());
            if exit == 0 {
                assert_eq!(result.unwrap()["state"], "needs_followup");
            } else {
                assert!(result.unwrap_err().to_string().contains("WSL_TEST_OUTPUT"));
            }
        }
    }
}
