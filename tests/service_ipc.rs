//! Exercise the actual private service executable with an empty search path.
//! No Node executable, dashboard window, profile, keychain, Docker or CLI.
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{path::Path, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, Command},
    time::timeout,
};

fn service(scratch: &Path) -> Result<Child> {
    let exe = Path::new(env!("CARGO_BIN_EXE_a0-launcher"));
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    Ok(Command::new(exe)
        .arg("--launcher-service")
        .current_dir(scratch)
        .env("PATH", scratch)
        .env("A0_LAUNCHER_RESOURCES", root)
        .env("A0_LAUNCHER_LOCAL_REPO", root)
        .env("A0_LAUNCHER_EXECUTABLE", exe)
        .env("A0_LAUNCHER_DATA_DIR", scratch.join("test-profile"))
        .env("A0_LAUNCHER_DOWNLOADS", scratch)
        .env("A0_LAUNCHER_SCRATCH_DIR", scratch)
        .env("A0_LAUNCHER_SMOKE_URL", "http://127.0.0.1:1/")
        .env("A0_LAUNCHER_SMOKE", "1")
        .env("A0_LAUNCHER_PACKAGED", "1")
        .env_remove("DOCKER_HOST")
        .env_remove("A0_CLI_PATH")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?)
}
async fn verify() -> Result<()> {
    let profile = tempfile::tempdir()?;
    let mut child = service(profile.path())?;
    let mut input = child.stdin.take().context("No command channel")?;
    let mut output = BufReader::new(child.stdout.take().context("No response channel")?).lines();
    async fn frame(
        reader: &mut tokio::io::Lines<BufReader<tokio::process::ChildStdout>>,
    ) -> Result<Value> {
        let line = reader
            .next_line()
            .await?
            .context("Service closed before reply")?;
        Ok(serde_json::from_str(&line)?)
    }
    async fn send(input: &mut tokio::process::ChildStdin, data: Value) -> Result<()> {
        input.write_all(format!("{data}\n").as_bytes()).await?;
        Ok(())
    }
    send(&mut input, json!({"type":"start"})).await?;
    let open = frame(&mut output).await?;
    assert_eq!(open["type"], "native");
    assert_eq!(open["action"], "startup.open");
    assert_eq!(
        open["payload"]["root"],
        json!(Path::new(env!("CARGO_MANIFEST_DIR")).join("app"))
    );
    send(
        &mut input,
        json!({"type":"result","id":open["id"],"payload":true}),
    )
    .await?;
    for (surface, action) in [
        ("main", "credentialRead"),
        ("main", "openPath"),
        ("main", "applyUpdate"),
        ("startup", "docker-manager:getState"),
        ("instance-tab-99", "docker-manager:getState"),
        ("main", "docker-manager:installA0Cli"),
    ] {
        send(
            &mut input,
            json!({"type":"invoke","surface":surface,"id":2,"action":action}),
        )
        .await?;
        let denied = frame(&mut output).await?;
        assert_eq!(denied["surface"], surface);
        assert_eq!(denied["id"], 2);
        assert!(
            denied["error"]
                .as_str()
                .is_some_and(|e| e.contains("unavailable"))
        );
    }
    send(
        &mut input,
        json!({"type":"invoke","surface":"main","id":3,"action":"docker-manager:refresh"}),
    )
    .await?;
    let dashboard = frame(&mut output).await?;
    assert_eq!(dashboard["id"], 3);
    assert_eq!(
        dashboard["payload"]["remoteInstances"][0]["name"],
        "Rune fixture"
    );
    drop(input);
    ensure!(child.wait().await?.success());
    assert!(profile.path().read_dir()?.next().is_none());

    let mut child = service(profile.path())?;
    let mut input = child.stdin.take().unwrap();
    send(
        &mut input,
        json!({"type":"invoke","id":0,"surface":"main","action":"docker-manager:refresh"}),
    )
    .await?;
    drop(input);
    let output = child.wait_with_output().await?;
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(profile.path().read_dir()?.next().is_none());
    Ok(())
}

#[tokio::test]
async fn private_service_requires_start_checks_surface_and_stops_on_eof() -> Result<()> {
    timeout(Duration::from_secs(15), verify()).await?
}
