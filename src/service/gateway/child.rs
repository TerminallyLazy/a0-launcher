use super::{
    MAX_FRAME, Record, Request, Service, auth, command, error, host_url, launcher_id, text, wire,
};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::{cell::Cell, path::Path, process::Stdio, rc::Rc, time::Duration};
use tokio::{
    io::{self, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, ChildStdout, Command},
    sync::{mpsc, oneshot},
    time::{Instant, sleep_until, timeout_at},
};

fn prepare(cli: &Path, launch: &Value) -> Result<Command> {
    let host = host_url(text(&launch["host"]));
    let workspace = Path::new(text(&launch["workspace"]));
    let gateway = text(&launch["gatewayId"]);
    let label = text(&launch["hostLabel"]);
    ensure!(
        cli.is_absolute()
            && workspace.is_absolute()
            && !host.is_empty()
            && !gateway.is_empty()
            && gateway
                .strip_prefix("launcher-")
                .is_some_and(|id| launcher_id(id) == gateway)
    );
    let scopes = wire::scope_argument(&launch["scopes"]);
    let mut cmd = command(cli);
    cmd.current_dir(workspace)
        .stdin(Stdio::piped())
        // Diagnostic bytes can contain credentials. The JSONL status stream
        // alone supplies public error codes and structured recovery details.
        .stderr(Stdio::null())
        .args([
            "gateway",
            "--host",
            &host,
            "--workspace",
            text(&launch["workspace"]),
            "--gateway-id",
            gateway,
            "--host-label",
            label,
            if launch["masterEnabled"] == false {
                "--no-master"
            } else {
                "--master"
            },
            "--scopes",
            &scopes,
        ])
        .env("AGENT_ZERO_HOST", &host)
        .env_remove("A0_USERNAME")
        .env_remove("A0_PASSWORD");
    let browser = text(&launch["browserSelection"]);
    if !browser.is_empty() {
        cmd.args(["--browser-selection", browser]);
    }
    let credentials = &launch["credentials"];
    let user = text(&credentials["username"]).trim();
    let pass = text(&credentials["password"]);
    if !user.is_empty()
        && !pass.is_empty()
        && auth::http(&host).is_some_and(|url| url.scheme() == "https" || auth::local(&url))
    {
        cmd.env("A0_USERNAME", user).env("A0_PASSWORD", pass);
    }
    Ok(cmd)
}

pub(super) fn start(cli: &Path, launch: &Value) -> Result<Child> {
    Ok(prepare(cli, launch)?.spawn()?)
}

enum End {
    Exit,
    Shutdown(String),
    Failure(anyhow::Error),
}

fn contract(reason: &str) -> anyhow::Error {
    error("GATEWAY_CONTRACT_ERROR", reason)
}

async fn receive(
    reader: &mut (impl io::AsyncBufRead + Unpin),
    buffer: &mut Vec<u8>,
) -> Result<Option<Value>> {
    loop {
        // A child exit can win select! in the middle of read_until. Retain
        // that prefix while draining the final line under the same byte cap.
        let remaining = MAX_FRAME + 1 - buffer.len();
        let n = (&mut *reader)
            .take(remaining as u64)
            .read_until(b'\n', buffer)
            .await
            .map_err(|_| contract("Could not read A0 gateway output."))?;
        if n == 0 && buffer.is_empty() {
            return Ok(None);
        }
        if buffer.last() != Some(&b'\n') {
            return Err(contract(if buffer.len() > MAX_FRAME {
                "A0 gateway emitted an oversized JSONL message."
            } else {
                "A0 gateway emitted an incomplete JSONL message."
            }));
        }
        if buffer.iter().all(u8::is_ascii_whitespace) {
            buffer.clear();
            continue;
        }
        let value = serde_json::from_slice(buffer)
            .map_err(|_| contract("A0 gateway emitted invalid JSONL output."))?;
        buffer.clear();
        return Ok(Some(value));
    }
}

async fn write_commands(
    record: &Record,
    stdin: &mut ChildStdin,
    mut queue: mpsc::Receiver<Request>,
    writing: &Cell<bool>,
) -> End {
    while let Some(req) = queue.recv().await {
        // A caller may cancel while the previous command is still flushing.
        if Instant::now() >= req.deadline || !record.pending.borrow().contains_key(&req.id) {
            continue;
        }
        writing.set(true);
        if !matches!(
            timeout_at(req.deadline, stdin.write_all(&req.bytes)).await,
            Ok(Ok(()))
        ) {
            return End::Failure(error(
                "GATEWAY_NOT_RUNNING",
                "Could not send the Host access command.",
            ));
        }
        writing.set(false);
    }
    End::Exit
}

pub(super) async fn supervise(
    app: Service,
    record: Rc<Record>,
    mut process: Child,
    commands: mpsc::Receiver<Request>,
    mut stop: oneshot::Receiver<String>,
    startup: Duration,
) {
    // These are always piped by prepare().
    let mut stdin = process.stdin.take().expect("missing gateway input");
    let mut stdout = BufReader::new(process.stdout.take().expect("missing gateway output"));
    let writing = Cell::new(false);
    let end = {
        let writer = write_commands(&record, &mut stdin, commands, &writing);
        tokio::pin!(writer);
        let mut buffer = Vec::new();
        let mut started = false;
        let mut reaped = false;
        let mut deadline = Instant::now() + startup;
        loop {
            tokio::select! {
                biased;
                reason=&mut stop=>break End::Shutdown(reason.unwrap_or_else(|_|"closed".into())),
                _=sleep_until(deadline),if !started || reaped=>{
                    if reaped{break End::Exit;}
                    break End::Failure(error("GATEWAY_START_TIMEOUT","A0 gateway did not publish a valid status before the startup deadline."));
                }
                failure=&mut writer=>break failure,
                _=process.wait(),if !reaped=>{
                    // Drain the last status/error frame even when exit wins
                    // the race. Do not wait for a grandchild holding stdout.
                    reaped=true;
                    deadline=Instant::now()+Duration::from_millis(100);
                }
                frame=receive(&mut stdout,&mut buffer)=>match frame {
                    Err(e)=>break End::Failure(e),
                    Ok(None)=>break End::Exit,
                    Ok(Some(value))=>match record.event(&app,&value){
                        Err(e)=>break End::Failure(e),
                        Ok(valid)=>started|=valid
                    }
                }
            }
        }
    };
    let reason = match end {
        End::Exit => {
            record.exited(&app, None);
            None
        }
        End::Failure(e) => {
            record.exited(&app, Some(e));
            None
        }
        End::Shutdown(reason) => Some(reason),
    };
    // A shutdown frame must never be appended to an incomplete command.
    let reason = reason.filter(|_| !writing.get());
    tokio::select! {
        _=finish(process,stdin,reason)=>{},
        _=drain(stdout)=>{},
    }
}

async fn drain(mut stdout: BufReader<ChildStdout>) {
    let _ = io::copy(&mut stdout, &mut io::sink()).await;
    // The process still owns the shutdown deadline after closing stdout.
    std::future::pending::<()>().await
}

async fn finish(mut child: Child, mut stdin: ChildStdin, reason: Option<String>) {
    if child.id().is_none() {
        return;
    }
    let start = Instant::now();
    if let Some(reason) = reason {
        let line = format!("{}\n", json!({"action":"shutdown","reason":reason}));
        if matches!(
            timeout_at(start + Duration::from_millis(500), async {
                let _ = stdin.write_all(line.as_bytes()).await;
                let _ = stdin.shutdown().await;
                child.wait().await
            })
            .await,
            Ok(Ok(_))
        ) {
            return;
        }
    }
    drop(stdin);
    #[cfg(unix)]
    if let Some(pid) = child.id() {
        // SAFETY: the supervised child is still owned and unreaped. Signal
        // only that positive PID, never a process group or a reused handle.
        if let Ok(pid) = libc::pid_t::try_from(pid)
            && pid > 0
        {
            unsafe {
                libc::kill(pid, libc::SIGTERM);
            }
        }
    }
    #[cfg(windows)]
    let _ = child.start_kill();
    if !matches!(
        timeout_at(start + Duration::from_secs(8), child.wait()).await,
        Ok(Ok(_))
    ) {
        let _ = child.kill().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;
    #[test]
    fn inherits_neither_credentials_nor_query_and_supplies_secrets_only_in_environment() {
        let root = tempfile::tempdir().unwrap();
        let binary = root.path().join("fixture");
        let mut launch = json!({
            "workspace":root.path(),"host":"https://example.invalid/instances/alpha/?q=1#section",
            "gatewayId":"launcher-one","hostLabel":"Synthetic host","masterEnabled":false,
            "browserSelection":"safari:default","scopes":{"files":true,"code_execution":true},
            "credentials":{"username":"fixture-user","password":"fixture-secret"}
        });
        for (host, allowed) in [
            ("https://example.invalid/root/?q=1#section", true),
            ("http://localhost:123/", true),
            ("http://example.invalid/root/", false),
        ] {
            launch["host"] = host.into();
            let cmd = prepare(&binary, &launch).unwrap();
            let spec = cmd.as_std();
            let args = spec
                .get_args()
                .map(|v| v.to_str().unwrap())
                .collect::<Vec<_>>();
            assert!(args.starts_with(&["gateway", "--host", &host_url(host), "--workspace"]));
            assert!(args.ends_with(&[
                "--no-master",
                "--scopes",
                "file_read",
                "--browser-selection",
                "safari:default"
            ]));
            assert!(!args.join(" ").contains("fixture-"));
            assert_eq!(spec.get_current_dir(), Some(root.path()));
            for (key, value) in [
                ("A0_USERNAME", "fixture-user"),
                ("A0_PASSWORD", "fixture-secret"),
            ] {
                assert_eq!(
                    spec.get_envs().find(|(k, _)| *k == key).map(|(_, v)| v),
                    Some(allowed.then_some(OsStr::new(value)))
                );
            }
        }
        launch["host"] = "https://user:pass@example.invalid/".into();
        assert!(prepare(&binary, &launch).is_err());
    }

    #[tokio::test]
    async fn reads_bounded_complete_json_lines_only() {
        let mut line = Vec::new();
        for payload in [vec![b'a'; MAX_FRAME + 1], b"{{\n".to_vec(), b"{}".to_vec()] {
            assert_eq!(
                crate::service::code(&receive(&mut &payload[..], &mut line).await.unwrap_err()),
                "GATEWAY_CONTRACT_ERROR"
            );
            assert!(line.len() <= MAX_FRAME + 1);
            line.clear();
        }
        line.extend_from_slice(b"{\"n\":");
        assert_eq!(
            receive(&mut &b"3}\n"[..], &mut line)
                .await
                .unwrap()
                .unwrap()["n"],
            3
        );
        let mut bytes = &b"\r\n  {\"n\":1}\r\n {\"n\":2}\n"[..];
        for n in 1..=2 {
            assert_eq!(
                receive(&mut bytes, &mut line).await.unwrap().unwrap()["n"],
                n
            );
        }
        assert!(receive(&mut bytes, &mut line).await.unwrap().is_none());
    }
}
