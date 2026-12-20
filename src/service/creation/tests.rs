use super::*;
use crate::service::engine::tests::{fixture, reply};

#[tokio::test]
async fn managed_plan_uses_settled_lan_ports_without_passing_private_settings() -> Result<()> {
    let image = specs::activation_image("fixture/app", "latest", "fixture/app:2.0")?;
    let options = specs::activation(&json!({
        "instanceName":"Test / Agent","portMappings":"0:3000,12022:22,12080:80",
        "envText":"PUBLIC=yes","mountsText":"unrequested:/a0/usr",
        "credentials":{"username":"test","password":"private","remember":true},
        "hostAccess":{"configured":true,"folder":"private"}
    }))?;
    let plan = container_options(Role::Instance, &image, &options).await?;
    assert_eq!(plan["Image"], "fixture/app:2.0");
    assert!(text(&plan["name"]).starts_with("a0-inst-Test-Agent-"));
    assert!(!plan.to_string().contains("private"));
    assert!(plan["HostConfig"]["Binds"].is_null());
    assert_eq!(plan["Env"], json!(["PUBLIC=yes"]));
    let ports = &plan["HostConfig"]["PortBindings"];
    assert_eq!(ports["3000/tcp"][0]["HostIp"], "0.0.0.0");
    assert_ne!(ports["3000/tcp"][0]["HostPort"], "0");
    assert_eq!(plan["Labels"]["a0.launcher.port.ui"], "12080");
    assert_eq!(plan["Labels"]["a0.launcher.port.ssh"], "12022");
    Ok(())
}

#[tokio::test]
async fn failed_active_start_cleans_only_the_new_id_and_preserves_the_volume() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let service = Service::fixture(tmp.path());
    let (engine, server) = fixture().await;
    let serve = async {
        let path = format!(
            "POST /containers/create?name={}",
            active_name(&service.image_repo)
        );
        let (_, bytes) = reply(&server, &path, 201, br#"{"Id":"abc123"}"#).await;
        let plan: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(plan["HostConfig"]["Mounts"][0]["Source"], "test-volume");
        assert_eq!(plan["Labels"]["a0.launcher.port.ui"], "8886");
        assert_eq!(plan["Labels"]["a0.launcher.port.ssh"], "55025");
        reply(
            &server,
            "POST /containers/abc123/start",
            500,
            b"address already in use",
        )
        .await;
        reply(&server, "DELETE /containers/abc123?force=true", 204, b"").await;
    };
    let prefs = json!({"ui":8886,"ssh":55025});
    let options = json!({"instanceName":"test-active","storage":{"mode":"named_volume","volumeName":"test-volume"}});
    let run = service.create_active(&engine, "latest", &prefs, &options);
    let (_, result) = tokio::join!(serve, run);
    assert_eq!(code(&result.unwrap_err()), "CONFLICT");
    Ok(())
}

#[tokio::test]
async fn custom_bind_replaces_the_workspace_without_allocating_an_unused_directory() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let service = Service::fixture(tmp.path());
    let (engine, server) = fixture().await;
    let root = tmp.path().join("must-not-create");
    let custom = specs::custom(
        &json!({"instanceName":"dev","image":"owner/example:branch","pull":false,
        "mountsText":"existing:/a0/usr:ro","hostRoot":root,"portMappings":"12000:8080"}),
    )?;
    let serve = async {
        let (_, bytes) = reply(
            &server,
            "POST /containers/create?name=dev",
            201,
            br#"{"Id":"deadbeef"}"#,
        )
        .await;
        let plan: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(plan["Labels"]["a0.launcher.role"], "developer");
        assert_eq!(plan["Labels"]["a0.launcher.storage.mode"], "custom_mount");
        assert_eq!(plan["HostConfig"]["Binds"], json!(["existing:/a0/usr:ro"]));
        assert_eq!(
            plan["HostConfig"]["PortBindings"]["8080/tcp"][0]["HostIp"],
            "127.0.0.1"
        );
        assert!(plan["HostConfig"]["Mounts"].is_null());
        reply(&server, "POST /containers/deadbeef/start", 204, b"").await;
    };
    let run = service.launch_container(&engine, Role::Developer, &custom, &custom);
    let (_, result) = tokio::join!(serve, run);
    assert_eq!(result?["containerId"], "deadbeef");
    assert!(!root.try_exists()?);
    Ok(())
}

#[tokio::test]
async fn readiness_and_credential_consent_are_independent() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let app = Service::fixture(tmp.path());
    let (engine, server) = fixture().await;
    let host = json!({"configured":true,"masterEnabled":false,"scopes":{"computer_use":true}});
    assert!(!needs_computer_setup(&host));
    assert!(!needs_computer_setup(
        &json!({"masterEnabled":true,"scopes":{"computer_use":true}})
    ));
    assert!(needs_computer_setup(
        &json!({"configured":true,"masterEnabled":true,"scopes":{"computer_use":true}})
    ));
    let (_, ui) = fixture().await;
    let mapped = serde_json::to_vec(&json!({"NetworkSettings":{"Ports":{
        "80/tcp":[{"HostPort":ui.local_addr()?.port()}]
    }}}))?;
    for (id, enabled, ready) in [("abc1", false, true), ("abc2", true, false)] {
        let op = Operation::fixture(&app);
        let credentials = json!({"username":"tester","password":"private","remember":enabled});
        let route = format!("GET /containers/{id}/json");
        let inspect = async {
            if ready {
                reply(&server, &route, 200, &mapped).await;
                let (headers, _) = reply(&ui, "GET /", 401, b"").await;
                assert!(!headers.contains("private"));
            } else {
                reply(&server, &route, 200, br#"{"NetworkSettings":{"Ports":{}}}"#).await;
            }
        };
        let run = app.finish_activation(&engine, id, credentials, &host, &op);
        let (_, result) = tokio::join!(inspect, run);
        result?;
        let progress = op.snapshot();
        assert_eq!(progress["progress"], 100);
        assert_eq!(progress["uiReady"], ready);
        assert!(!progress.to_string().contains("private"));
        let profile = app.store("readProfile", json!([])).await?;
        assert_eq!(
            profile["localInstanceCredentials"][id]["saved"] == true,
            enabled
        );
        assert_eq!(
            profile["hostAccess"]["instances"][format!("local:{id}")]["masterEnabled"],
            false
        );
        assert!(!profile.to_string().contains("private"));
    }
    Ok(())
}

#[tokio::test]
async fn activation_requires_selected_repository_to_own_the_installed_tag() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let app = Service::fixture(tmp.path());
    let (engine, server) = fixture().await;
    let image = specs::activation_image("fixture/app", "latest", "")?;
    let options = specs::activation(&json!({"storageMode":"ephemeral"}))?;
    let op = Operation::fixture(&app);
    let run = app.activate_instance(&engine, &image, options, &op);
    let list = reply(
        &server,
        "GET /images/json?all=true",
        200,
        br#"[{"RepoTags":["another/image:latest","fixture/app:v1.1"]}]"#,
    );
    let (_, result) = tokio::join!(list, run);
    assert_eq!(code(&result.unwrap_err()), "NOT_INSTALLED");
    Ok(())
}
