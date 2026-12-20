//! Terminal.app and desktop terminal servers need not inherit the launcher's
//! environment. A private FIFO delivers a single login to the CLI subshell.
//! No password appears in the terminal broker, script, command line or disk.
use super::{Connection, HANDOFF, Login, Service, launch_path, unavailable};
use crate::service::command;
use anyhow::{Result, ensure};
use std::{ffi::CString, io, os::unix::ffi::OsStrExt, path::Path, time::Duration};
use tempfile::TempDir;
use tokio::{
    io::AsyncWriteExt,
    net::unix::pipe,
    time::{sleep, timeout},
};

fn quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

fn make_fifo(path: &Path) -> Result<()> {
    let name = CString::new(path.as_os_str().as_bytes())?;
    // SAFETY: name is NUL-terminated and remains live for this call. The
    // containing directory was created exclusively for this invocation.
    if unsafe { libc::mkfifo(name.as_ptr(), 0o600) } != 0 {
        return Err(io::Error::last_os_error().into());
    }
    Ok(())
}

async fn send_login(path: &Path, login: Login) -> io::Result<()> {
    let mut sender = loop {
        match pipe::OpenOptions::new().open_sender(path) {
            Err(e) if e.raw_os_error() == Some(libc::ENXIO) => {
                sleep(Duration::from_millis(40)).await
            }
            result => break result?,
        }
    };
    // Unlink before writing. The open file descriptors remain connected.
    std::fs::remove_file(path)?;
    for field in [login.username, login.password] {
        sender.write_all(field.as_bytes()).await?;
        sender.write_all(&[0]).await?;
    }
    Ok(())
}

fn script(program: &str, connection: Option<&Connection>, fifo: Option<&Path>) -> Result<String> {
    let mut body = String::from("#!/bin/bash\nset +x\nset -u\nunset A0_USERNAME A0_PASSWORD\n");
    let command = quote(program);
    if let Some(target) = connection {
        let dir = quote(launch_path(&target.directory)?);
        let host = quote(&target.host);
        let flags = if target.direct {
            " --no-docker-discovery --connect"
        } else {
            ""
        };
        body.push_str(&format!(
            "cd -- {dir} || exit 1\nexport AGENT_ZERO_HOST={host}\n"
        ));
        body.push_str(
            r#"export TERM="${TERM:-xterm-256color}"
export COLORTERM="${COLORTERM:-truecolor}"
export LANG="${LANG:-C.UTF-8}"
export LC_CTYPE="${LC_CTYPE:-$LANG}"
export PATH="${HOME:+$HOME/.local/bin:}/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:${PATH:-}"
(
"#,
        );
        if let Some(file) = fifo {
            let pipe = quote(launch_path(file)?);
            // Opening both ends prevents blocking forever on open if the
            // launcher quit before the terminal appeared. Leave stdin alone.
            body.push_str(&format!("    pipe={pipe}\n"));
            body.push_str(
                r#"    if ! { [[ -p "$pipe" ]] && exec 3<>"$pipe" &&
        IFS= read -r -t 30 -d '' A0_USERNAME <&3 &&
        IFS= read -r -t 30 -d '' A0_PASSWORD <&3; }; then
        echo "Launcher sign-in expired. Open A0 CLI from Launcher again." >&2
        exit 1
    fi
    exec 3<&-
    export A0_USERNAME A0_PASSWORD
"#,
            );
        }
        body.push_str(&format!(
            "    exec {command} --host \"$AGENT_ZERO_HOST\"{flags}\n"
        ));
        body.push_str(
            r#")
code=$?
echo
if [ "$code" -ne 0 ]; then echo "A0 CLI exited with code $code."; fi
if [ -n "${SHELL:-}" ] && [ -x "$SHELL" ]; then exec "$SHELL" -l; fi
exec /bin/bash -l
"#,
        );
    } else {
        body.push_str(
            r#"echo "Agent Zero Docker Login"
echo
echo "Sign in to Docker Hub so Agent Zero image downloads can continue."
echo "When login succeeds, return to Agent Zero and click Retry."
echo
"#,
        );
        body.push_str(&format!("{command} login\n"));
        body.push_str(
            r#"code=$?
echo
if [ "$code" -eq 0 ]; then
    echo "Docker login completed."
else
    echo "Docker login exited with code $code."
fi
echo
read -r -p "Press Enter to close this window..." _
exit "$code"
"#,
        );
    }
    Ok(body)
}

#[cfg(target_os = "macos")]
async fn start(file: &Path, _cli: bool) -> Result<&'static str> {
    // LaunchServices opens executable .command files in Terminal. No shell
    // command is typed into the user's terminal or passed to AppleScript.
    let output = crate::service::run(
        command("/usr/bin/open")
            .args(["-b", "com.apple.Terminal"])
            .arg(file)
            .env_remove("A0_USERNAME")
            .env_remove("A0_PASSWORD"),
        Duration::from_secs(30),
        4096,
    )
    .await?;
    ensure!(output.status.success(), unavailable());
    Ok("Terminal.app")
}

#[cfg(target_os = "linux")]
async fn start(file: &Path, cli: bool) -> Result<&'static str> {
    use std::process::Stdio;
    let mut choices = [
        "gnome-terminal",
        "konsole",
        "xfce4-terminal",
        "x-terminal-emulator",
        "xterm",
    ];
    if !cli {
        choices[1..=3].rotate_right(1);
    }
    for name in choices {
        let mut cmd = command(name);
        // A system temporary directory may be mounted noexec. Bash reads
        // the wrapper as input and keeps the terminal on stdin.
        match name {
            "gnome-terminal" => cmd.args(["--", "/bin/bash"]).arg(file),
            "xfce4-terminal" => cmd
                .arg("-e")
                .arg(format!("/bin/bash {}", quote(launch_path(file)?))),
            _ => cmd.args(["-e", "/bin/bash"]).arg(file),
        };
        cmd.env_remove("A0_USERNAME")
            .env_remove("A0_PASSWORD")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .kill_on_drop(false);
        if let Ok(mut child) = cmd.spawn() {
            // Some brokers exit immediately, others own the full terminal lifetime.
            match timeout(Duration::from_millis(150), child.wait()).await {
                Ok(Ok(status)) if !status.success() => continue,
                _ => return Ok(name),
            }
        }
    }
    Err(unavailable())
}

pub(super) async fn open(
    service: &Service,
    dir: TempDir,
    program: &str,
    connection: Option<&Connection>,
    login: Option<Login>,
) -> Result<&'static str> {
    let path = dir.path().join(if connection.is_some() {
        "A0 CLI.command"
    } else {
        "Docker Login.command"
    });
    ensure!(
        !launch_path(&path)?.chars().any(char::is_control),
        unavailable()
    );
    let fifo = dir.path().join("login");
    if login.is_some() {
        make_fifo(&fifo)?;
    }
    let body = script(program, connection, login.as_ref().map(|_| fifo.as_path()))?;
    let mut file = tokio::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o700)
        .open(&path)
        .await?;
    file.write_all(body.as_bytes()).await?;
    file.flush().await?;
    drop(file);
    let terminal = start(&path, connection.is_some()).await?;
    service.spawn(async move {
        if let Some(login) = login {
            let _ = timeout(HANDOFF, send_login(&fifo, login)).await;
        } else {
            sleep(HANDOFF).await;
        }
        drop(dir);
    });
    Ok(terminal)
}

#[cfg(test)]
#[path = "unix_tests.rs"]
mod tests;
