use super::*;
use crate::service::code;
use tokio::task::LocalSet;

#[test]
fn synchronized_gateway_can_update_scopes_but_stale_startup_echo_cannot() {
    let host = Host::default();
    let lease = host.claim("tab", "remote:example", &CancellationToken::new());
    let mut config = json!({
        "configured":true,"masterEnabled":true,"scopes":{"files":true,"file_write":false}
    });
    let stale = json!({"master_enabled":false,"scopes":{"files":false}});
    let confirmed = json!({"master_enabled":true,"scopes":config["scopes"]});
    assert!(!sync_permissions(&lease, &mut config, &stale));
    assert_eq!(config["masterEnabled"], true);
    assert!(!sync_permissions(&lease, &mut config, &confirmed));
    assert!(sync_permissions(&lease, &mut config, &stale));
    assert_eq!(config["masterEnabled"], false);
    assert_eq!(config["scopes"]["files"], false);
    assert!(!sync_permissions(&lease, &mut config, &stale));
}

#[tokio::test(flavor = "current_thread")]
async fn unopened_remote_card_must_still_exist_when_its_grant_is_saved() -> Result<()> {
    let base = tempfile::tempdir()?;
    let app = Service::fixture(base.path());
    let instance = app
        .settings_action("addRemoteInstance", &json!({"url":"https://offline.test"}))
        .await?;
    let id = text(&instance["id"]);
    let key = format!("remote:{id}");
    // Add Instance submits Host access separately, even before the dashboard
    // has a full inventory. No connection to the remote is required.
    let mut form =
        json!({"kind":"remote","id":id,"config":{"configured":true,"masterEnabled":true}});
    let saved = app
        .host_action("main", "setInstanceHostAccess", &form)
        .await?;
    assert_eq!(saved["key"], key);
    form["tabId"] = id.into();
    let deletion = json!({"id":id});
    let (removed, stale) = tokio::join!(
        biased;
        app.settings_action("deleteRemoteInstance", &deletion),
        app.host_action("main", "setInstanceHostAccess", &form),
    );
    removed?;
    assert_eq!(code(&stale.unwrap_err()), "INSTANCE_NOT_FOUND");
    let profile = app.store("readProfile", json!([])).await?;
    assert!(profile["hostAccess"]["instances"].get(&key).is_none());
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn unopened_local_card_requires_a_container_identity() -> Result<()> {
    let base = tempfile::tempdir()?;
    let app = Service::fixture(base.path());
    let form = json!({"kind":"local","id":"not-a-container","config":{"configured":true}});
    let result = app
        .host_action("main", "setInstanceHostAccess", &form)
        .await;
    assert_eq!(code(&result.unwrap_err()), "INVALID_CONTAINER_ID");
    assert!(!base.path().join("docker_manager/state.json").exists());
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn disconnect_during_preparation_survives_settings_and_retry_until_reconnect() {
    LocalSet::new()
        .run_until(async {
            let base = tempfile::tempdir().unwrap();
            let app = Service::fixture(base.path());
            app.fixture_tab("tab", "remote:example");
            app.start_gateway("tab", false);
            let original = app.live_lease("remote:example").unwrap();
            let command = |action: &str| json!({"tabId":"tab","action":action});
            let reply = app
                .host_action("main", "hostGatewayCommand", &command("disconnect"))
                .await
                .unwrap();
            assert_eq!(reply["status"]["suppressed"], true);
            assert!(original.cancel.is_cancelled());
            let save = json!({"tabId":"tab","kind":"local","id":"another",
            "config":{"configured":true,"masterEnabled":true,"folder":""}});
            let saved = app
                .host_action("main", "setInstanceHostAccess", &save)
                .await
                .unwrap();
            assert_eq!(saved["key"], "remote:example");
            let retry = app
                .host_action("main", "retryHostGateway", &command(""))
                .await
                .unwrap();
            assert_eq!(retry["suppressed"], true);
            assert_eq!(retry["config"]["configured"], true);
            let reconnected = app
                .host_action("main", "hostGatewayCommand", &command("reconnect"))
                .await
                .unwrap();
            assert_eq!(reconnected["status"]["code"], "HOST_FOLDER_REQUIRED");
            assert_eq!(reconnected["status"]["suppressed"], false);
            assert!(app.gateway_epoch("remote:example") > original.epoch);
        })
        .await
}

#[tokio::test(flavor = "current_thread")]
async fn unconfigured_tabs_never_start_from_defaults_or_stale_runtime_grants() {
    LocalSet::new().run_until(async{
        let base=tempfile::tempdir().unwrap();
        let app=Service::fixture(base.path());
        app.fixture_tab("tab","remote:example");
        app.set_tab_host("tab",json!({"config":{"configured":true,"masterEnabled":true,"folder":""}}));
        let result=app.host_action("main","retryHostGateway",&json!({"tabId":"tab"})).await.unwrap();
        assert_eq!(result["state"],"disconnected");
        assert_eq!(result["config"]["configured"],false);
        assert_eq!(result["config"]["scopes"]["computer_use"],false);
        assert_eq!(result["config"]["folder"],"");
        assert_eq!(app.gateway_status("remote:example")["state"],"disconnected");
        for (command,expected) in [("setup_computer_use","CLI_UPDATE_REQUIRED"),("prepare_browser","HOST_ACCESS_DISABLED"),("arbitrary","INVALID_INPUT")]{
            let result=app.host_action("main","hostGatewayCommand",&json!({"tabId":"tab","action":command,"prompt":true})).await;
            assert_eq!(code(&result.unwrap_err()),expected);
        }
        let result=app.host_action("closed-detached","setInstanceHostAccess",&json!({"tabId":"closed-detached","kind":"remote","id":"another","config":{"configured":true}})).await;
        assert_eq!(code(&result.unwrap_err()),"INSTANCE_NOT_FOUND");
    }).await
}

#[tokio::test(flavor = "current_thread")]
async fn maintenance_invalidates_preflight_and_only_restores_live_eligible_tabs() {
    LocalSet::new()
        .run_until(async {
            let base = tempfile::tempdir().unwrap();
            let app = Service::fixture(base.path());
            for name in ["active", "closed", "blocked"] {
                app.fixture_tab(name, &format!("remote:{name}"));
                app.start_gateway(name, false);
            }
            let old = app.live_lease("remote:active").unwrap();
            app.host_action(
                "main",
                "hostGatewayCommand",
                &json!({"tabId":"blocked","action":"disconnect"}),
            )
            .await
            .unwrap();
            app.pause_gateways().await.unwrap();
            assert_eq!(code(&app.pause_gateways().await.unwrap_err()), "CLI_BUSY");
            assert!(old.cancel.is_cancelled());
            app.close_tab("closed").unwrap();
            app.fixture_tab("queued", "remote:queued");
            app.start_gateway("queued", false);
            assert_eq!(app.gateway_epoch("remote:queued"), 0);
            app.resume_gateways(false);
            assert!(app.gateway_epoch("remote:active") > old.epoch);
            assert!(app.gateway_epoch("remote:queued") > old.epoch);
            assert_eq!(app.gateway_epoch("remote:closed"), 0);
            assert_eq!(app.gateway_epoch("remote:blocked"), 0);
            assert_eq!(app.tab("blocked")["hostAccess"]["suppressed"], true);
            let active = app.live_lease("remote:active").unwrap();
            app.close_tab("active").unwrap();
            app.fixture_tab("reopened", "remote:active");
            app.start_gateway("reopened", false);
            assert!(active.cancel.is_cancelled());
            assert!(app.gateway_epoch("remote:active") > active.epoch);
            app.shutdown_gateways().await;
            assert!(app.host.leases.borrow().is_empty());
        })
        .await
}
