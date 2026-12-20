//! Opt-in release-profile integration, compiled only in the test executable.
//! scripts/smoke-docker.js supplies a throwaway HOME and an imported static
//! fixture image on a hosted runner. Never launch the UI or maintain the CLI.
use super::{Service, dashboard::array, text};
use anyhow::{Context, Result, ensure};
use serde_json::json;
use std::{env, fs, path::Path, time::Duration};

async fn marker(app: &Service, id: &str, expected: &str) -> Result<()> {
    for _ in 0..50 {
        let logs = app
            .local_action("getLocalInstanceLogs", &json!({"containerId":id}))
            .await?;
        if array(&logs["lines"])
            .iter()
            .any(|e| e["stream"] == "stdout" && text(&e["line"]).ends_with(expected))
        {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    anyhow::bail!("Missing container log from the mounted workspace")
}

async fn verify() -> Result<()> {
    for (key, expected) in [
        ("A0_RUN_DOCKER_FIXTURE", "1"),
        ("GITHUB_ACTIONS", "true"),
        ("GITHUB_EVENT_NAME", "push"),
        ("RUNNER_ENVIRONMENT", "github-hosted"),
        ("GITHUB_REPOSITORY", "TerminallyLazy/a0-launcher"),
        ("GITHUB_REF", "refs/heads/codex/migrate-to-rune"),
        ("DOCKER_HOST", "unix:///var/run/docker.sock"),
    ] {
        ensure!(
            env::var(key)?.as_str() == expected,
            "Only run this on the opt-in hosted runner."
        );
    }
    let root = fs::canonicalize(env::var("HOME")?)?;
    let temp = fs::canonicalize(env::var("RUNNER_TEMP")?)?;
    ensure!(
        root.parent() == Some(temp.as_path())
            && root
                .file_name()
                .and_then(|v| v.to_str())
                .is_some_and(|n| n.starts_with("launcher-docker-"))
    );
    let workspace = root.join("workspace");
    ensure!(
        workspace.canonicalize()? == workspace
            && Path::new(&env::var("DOCKER_CONFIG")?) == root.join(".docker")
    );
    let name = fs::read_to_string(workspace.join("marker"))?;
    uuid::Uuid::parse_str(name.strip_prefix("rune-").context("Wrong fixture prefix")?)?;
    let app = Service::fixture(&root.join("profile"));
    ensure!(app.image_repo == format!("launcher-fixture/{name}"));
    let image = format!("{}:local", app.image_repo);
    let (environment, engine) = app.endpoint(true).await?;
    ensure!(
        environment["dockerHost"]["raw"] == "unix:///var/run/docker.sock"
            && environment["dockerAvailable"] == true
    );
    // Check the clone filter against a real Engine, including an API key
    // that would otherwise reappear from the fixture image's defaults.
    let mut options = json!({
        "name":name,"Image":image,"Cmd":["/fixture"],"User":"65534:65534",
        "Env":["AUTH_PASSWORD=fixture","API_KEY_FIXTURE=fixture","FIXTURE_MARKER=keep"],
        "HostConfig":{"NetworkMode":"none","ReadonlyRootfs":true,"CapDrop":["ALL"],
            "SecurityOpt":["no-new-privileges"]}
    });
    super::replacement::isolate_clone(&mut options, &[]);
    options["HostConfig"]["Mounts"] =
        json!([{"Type":"bind","Source":workspace,"Target":"/a0/usr","ReadOnly":true}]);
    let result = engine.call("createContainer", json!([options])).await?;
    let id = result["containerId"]
        .as_str()
        .context("Create returned no id")?;
    let check = async {
        engine.call("startContainer", json!([id])).await?;
        let inventory = app.inventory().await?;
        ensure!(inventory["runtimeDiagnostics"]["reachable"] == true);
        ensure!(
            array(&inventory["images"])
                .iter()
                .any(|v| v["imageRef"] == image && v["isBackendImage"] == true)
        );
        let row = array(&inventory["containers"])
            .iter()
            .find(|v| v["containerId"] == id)
            .context("Fixture missing from inventory")?;
        ensure!(
            row["state"] == "running" && row["workspaceStorage"]["hostPath"] == json!(workspace)
        );
        marker(&app, id, &name).await?;
        let content = engine
            .call(
                "readContainerTextFile",
                json!([id,"/a0/usr/marker",{"maxBytes":256}]),
            )
            .await?;
        ensure!(
            content == name,
            "Workspace archive differs from the bind mount"
        );
        let updated = format!("{name}-restarted");
        fs::write(workspace.join("marker"), &updated)?;
        engine.call("restartContainer", json!([id,{"t":0}])).await?;
        marker(&app, id, &updated).await?;
        engine.call("stopContainer", json!([id,{"t":0}])).await?;
        ensure!(engine.call("inspectContainer", json!([id])).await?["State"]["Running"] == false);
        app.settings_action(
            "renameLocalInstance",
            &json!({"containerId":id,"name":"Hosted fixture"}),
        )
        .await?;
        ensure!(
            app.inventory().await?["containers"]
                .as_array()
                .is_some_and(|rows| rows
                    .iter()
                    .any(|v| v["containerId"] == id && v["instanceName"] == "Hosted fixture"))
        );
        Ok::<(), anyhow::Error>(())
    }
    .await;
    let cleanup = engine
        .call("deleteContainer", json!([id,{"force":true}]))
        .await;
    check?;
    cleanup?;
    ensure!(fs::read_to_string(workspace.join("marker"))? == format!("{name}-restarted"));
    engine
        .call("removeLocalImage", json!([image,{"force":false}]))
        .await?;
    app.closing.cancel();
    println!(
        "[docker] Release Rust service verified Engine discovery, clone environment filtering, inventory, workspace, logs, naming, restart and cleanup."
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires the fork's disposable Linux x64 verification runner"]
async fn hosted_engine() -> Result<()> {
    tokio::task::LocalSet::new().run_until(verify()).await
}
