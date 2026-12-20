//! Keep the PowerShell program static. Paths, URLs and flags are data in a
//! private JSON file. Login values travel only through the child environment.
use super::{Connection, launch_path};
use anyhow::Result;
use serde_json::{Value, json};

fn options(program: &str, connection: Option<&Connection>) -> Result<Value> {
    Ok(if let Some(target) = connection {
        json!({"program":program,"host":target.host,"directory":launch_path(&target.directory)?,"direct":target.direct})
    } else {
        json!({"program":program})
    })
}

const WRAPPER: &str = r#"$ErrorActionPreference = 'Stop'
try {
    # Windows can report TEMP using an 8.3 alias and expand it when resolving -File.
    $hasLogin = ($env:A0_LAUNCH_WRAPPER -and $env:A0_USERNAME -and $env:A0_PASSWORD -and
        [IO.Path]::GetFullPath($env:A0_LAUNCH_WRAPPER) -eq [IO.Path]::GetFullPath($PSCommandPath))
    if (-not $hasLogin) {
        Remove-Item Env:A0_USERNAME,Env:A0_PASSWORD -ErrorAction SilentlyContinue
    }
    Remove-Item Env:A0_LAUNCH_WRAPPER -ErrorAction SilentlyContinue
    $job = Get-Content -LiteralPath (Join-Path $PSScriptRoot 'launch.json') -Encoding UTF8 -Raw | ConvertFrom-Json
    if ($job.host) {
        $env:AGENT_ZERO_HOST = $job.host
        Set-Location -LiteralPath $job.directory
        $cliArgs = @('--host', $job.host)
        if ($job.direct) { $cliArgs += @('--no-docker-discovery', '--connect') }
        & $job.program @cliArgs
        $code = $LASTEXITCODE
    } else {
        Write-Host 'Agent Zero Docker Login'
        Write-Host ''
        Write-Host 'Sign in to Docker Hub so Agent Zero image downloads can continue.'
        Write-Host 'When login succeeds, return to Agent Zero and click Retry.'
        Write-Host ''
        & $job.program login
        $code = $LASTEXITCODE
    }
} finally {
    Remove-Item Env:A0_USERNAME,Env:A0_PASSWORD -ErrorAction SilentlyContinue
}
if ($job.host) {
    if ($null -ne $code -and $code -ne 0) { Write-Host "A0 CLI exited with code $code." }
    if ($hasLogin) { & (Join-Path $PSHOME 'powershell.exe') -NoLogo -NoProfile }
} else {
    if ($code -eq 0) { Write-Host 'Docker login completed.' }
    else { Write-Host "Docker login exited with code $code." }
    Read-Host 'Press Enter to close this window'
    exit $code
}
"#;

fn flags(cli: bool) -> Vec<&'static str> {
    let mut values = vec!["-NoLogo", "-NoProfile", "-ExecutionPolicy", "RemoteSigned"];
    if cli {
        values.push("-NoExit");
    }
    values.push("-File");
    values
}

#[cfg(windows)]
pub(super) async fn open(
    service: &super::Service,
    dir: tempfile::TempDir,
    program: &str,
    connection: Option<&Connection>,
    login: Option<super::Login>,
) -> Result<&'static str> {
    use super::{HANDOFF, unavailable};
    use crate::service::{command, run};
    use anyhow::ensure;
    use std::{env, path::PathBuf, time::Duration};
    let path = dir.path().join("launch.ps1");
    let file = launch_path(&path)?;
    ensure!(
        !file.contains('"') && !file.chars().any(char::is_control),
        unavailable()
    );
    let config = options(program, connection)?;
    tokio::fs::write(dir.path().join("launch.json"), serde_json::to_vec(&config)?).await?;
    tokio::fs::write(&path, WRAPPER).await?;
    let shell = PathBuf::from(env::var_os("SystemRoot").ok_or_else(unavailable)?)
        .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    let shell = launch_path(&shell)?;
    let cli = connection.is_some();
    // An expired wrapper or policy rejection must not leave a console
    // holding the login. Open the interactive shell after cleanup instead.
    let flags = flags(cli && login.is_none());
    // A running Windows Terminal broker can reuse another session's
    // environment. Never send it a saved sign-in. Semicolons can introduce
    // additional Windows Terminal commands, even when passed as argv.
    let mut terminal = "powershell.exe";
    if login.is_none()
        && !file.contains([';', '%'])
        && !shell.contains([';', '%'])
        && let Some(paths) = env::var_os("PATH")
        && let Some(wt) = env::split_paths(&paths)
            .filter(|dir| dir.is_absolute())
            .map(|dir| dir.join("wt.exe"))
            .find(|p| p.is_file())
    {
        let mut cmd = command(wt);
        cmd.args([
            "new-tab",
            "--title",
            if cli { "A0 CLI" } else { "Docker Login" },
            shell,
        ])
        .args(&flags)
        .arg(file)
        .env_remove("A0_LAUNCH_WRAPPER")
        .env_remove("A0_USERNAME")
        .env_remove("A0_PASSWORD");
        if let Ok(output) = run(&mut cmd, Duration::from_secs(15), 4096).await
            && output.status.success()
        {
            terminal = "wt.exe";
        }
    }
    if terminal == "powershell.exe" {
        // Start-Process starts a separate console with its own interactive
        // stdin. The script path stays one quoted -File argument through spaces.
        let bootstrap = format!(
            "$ErrorActionPreference='Stop'; Start-Process -FilePath (Join-Path $PSHOME 'powershell.exe') -ArgumentList ('{} ' + [char]34 + $env:A0_LAUNCH_WRAPPER + [char]34) -WindowStyle Normal",
            flags.join(" ")
        );
        let mut cmd = command(shell);
        cmd.args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            &bootstrap,
        ])
        .env("A0_LAUNCH_WRAPPER", file)
        .env_remove("A0_USERNAME")
        .env_remove("A0_PASSWORD");
        if let Some(login) = login {
            cmd.env("A0_USERNAME", login.username)
                .env("A0_PASSWORD", login.password);
        }
        let output = run(&mut cmd, Duration::from_secs(30), 4096).await?;
        ensure!(output.status.success(), unavailable());
    }
    service.spawn(async move {
        tokio::time::sleep(HANDOFF).await;
        drop(dir);
    });
    Ok(terminal)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn literal_paths_and_hosts_are_data_even_for_shell_metacharacters() {
        let conn = Connection {
            directory: std::env::temp_dir().join("quotes ' and \x60 and ; and $()"),
            host: "https://a.invalid/';$(echo)/".into(),
            direct: true,
        };
        let job = options("C:\\Some App\\a0.exe", Some(&conn)).unwrap();
        assert_eq!(job["host"], conn.host);
        assert_eq!(job["directory"], launch_path(&conn.directory).unwrap());
        assert!(!WRAPPER.contains(&conn.host));
        assert_eq!(
            options("docker.exe", None).unwrap(),
            json!({"program":"docker.exe"})
        );
        assert!(WRAPPER.contains("Set-Location -LiteralPath"));
        assert!(WRAPPER.contains("Remove-Item Env:A0_USERNAME,Env:A0_PASSWORD"));
        assert!(flags(true).contains(&"-NoExit"));
        assert!(!flags(false).contains(&"-NoExit"));
        assert_eq!(flags(false).last(), Some(&"-File"));
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn powershell_wrapper_runs_only_the_synthetic_cli() {
        use crate::service::{command, run};
        use std::{fs, time::Duration};
        // Run only the wrapper in a hidden non-interactive console.
        let dir = tempfile::Builder::new()
            .prefix("test user's $(echo) ")
            .tempdir()
            .unwrap();
        let wrapper = dir.path().join("launch.ps1");
        let stub = dir.path().join("fake cli.ps1");
        let cwd = dir.path().join("folder [1]");
        fs::create_dir(&cwd).unwrap();
        // Check where the CLI actually ran, independent of short vs long path spelling.
        fs::write(cwd.join("fixture.txt"), "CLI_FIXTURE_OK").unwrap();
        fs::write(&wrapper, WRAPPER).unwrap();
        fs::write(
            &stub,
            r#"
if ($args.Count -ne 4 -or $args[0] -ne '--host' -or $args[1] -ne $env:EXPECT_HOST) { throw 'host' }
if ($args[2] -ne '--no-docker-discovery' -or $args[3] -ne '--connect') { throw 'flags' }
if ($env:AGENT_ZERO_HOST -ne $env:EXPECT_HOST) { throw 'host environment' }
if ($env:A0_USERNAME -or $env:A0_PASSWORD -or $env:A0_LAUNCH_WRAPPER) { throw 'stale sign-in' }
Write-Output ([IO.File]::ReadAllText([IO.Path]::Combine($PWD.ProviderPath, 'fixture.txt')))
"#,
        )
        .unwrap();
        let conn = Connection {
            directory: cwd,
            host: "https://saved.invalid/a'$(echo+test)/".into(),
            direct: true,
        };
        let config = options(launch_path(&stub).unwrap(), Some(&conn)).unwrap();
        fs::write(
            dir.path().join("launch.json"),
            serde_json::to_vec(&config).unwrap(),
        )
        .unwrap();
        let mut cmd = command("powershell.exe");
        cmd.args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "RemoteSigned",
            "-File",
        ])
        .arg(&wrapper)
        .env("EXPECT_HOST", &conn.host)
        .env("A0_LAUNCH_WRAPPER", &stub)
        .env("A0_USERNAME", "ambient")
        .env("A0_PASSWORD", "ambient");
        let result = run(&mut cmd, Duration::from_secs(15), 4096).await.unwrap();
        assert!(
            result.status.success(),
            "Synthetic PowerShell wrapper exited with {}: {}",
            result.status,
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(String::from_utf8_lossy(&result.stdout).contains("CLI_FIXTURE_OK"));
    }
}
