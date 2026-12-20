use super::*;
use crate::service::{code, public_error};

const LEASE: &str = "remote:fixture";

fn fixture(
    app: &Service,
) -> (
    Rc<Record>,
    mpsc::Receiver<Request>,
    oneshot::Receiver<String>,
) {
    let record = Rc::new(Record::new(
        LEASE,
        &json!({"gatewayId":"launcher-install","hostLabel":"Test host"}),
    ));
    let (commands, rx) = mpsc::channel(MAX_PENDING);
    let (shutdown, stop) = oneshot::channel();
    record.io.replace(Some(Channels { commands, shutdown }));
    app.gateway
        .leases
        .borrow_mut()
        .insert(LEASE.into(), record.clone());
    (record, rx, stop)
}

fn connected() -> Value {
    json!({"type":"status","gateway":{"version":1,"kind":"launcher","id":"launcher-install","state":"connected"}})
}

#[test]
fn connector_contract_uses_installed_identity_and_explicit_permissions() {
    assert_eq!(
        host_url("https://example.invalid/base/path///?q=1#tab"),
        "https://example.invalid/base/path"
    );
    assert!(host_url("https://root:secret@example.invalid").is_empty());
    assert_eq!(launcher_id("install-123"), "launcher-install-123");
    assert!(launcher_id("../unsafe").is_empty());
    assert!(supports_launcher(
        &json!({"features":["launcher_gateway","launcher_gateway_file_write"]})
    ));
    assert!(!supports_launcher(
        &json!({"features":["launcher_gateway"]})
    ));
    assert_eq!(
        wire::scope_argument(
            &json!({"files":true,"file_write":true,"code_execution":true,"computer_use":true})
        ),
        "file_read,file_write,code_execution,computer_use"
    );
    assert_eq!(
        wire::scope_argument(
            &json!({"files":false,"file_write":true,"code_execution":true,"browser":true})
        ),
        "browser"
    );
    assert_eq!(
        wire::scope_argument(&json!({"files":true,"file_write":false,"code_execution":true})),
        "file_read"
    );
}

#[test]
fn identity_precedes_metadata_and_failure_state_survives_exit() {
    let dir = tempfile::tempdir().unwrap();
    let app = Service::fixture(dir.path());
    let (record, _rx, _stop) = fixture(&app);
    for mismatch in [
        json!(false),
        json!({"type":"status"}),
        json!({"type":"status","gateway":{"kind":"launcher","version":1,"id":"wrong"}}),
    ] {
        assert_eq!(
            code(&record.event(&app, &mismatch).unwrap_err()),
            "GATEWAY_CONTRACT_ERROR"
        );
    }
    let mut valid = connected();
    valid["gateway"]["status"] = json!({"constructor":"x","browser":{"message":"a".repeat(3000)}});
    valid["gateway"]["scopes"] = json!({"files":true,"file_write":false,"code_execution":true});
    valid["gateway"]["features"] = json!(["computer_use_setup_v1", "", "b".repeat(300)]);
    assert!(record.event(&app, &valid).unwrap());
    let status = app.gateway_status(LEASE);
    let meta = &status["gateway"];
    assert_eq!(status["hostLabel"], "Test host");
    assert_eq!(meta["scopes"]["code_execution"], false);
    assert!(meta["status"].get("constructor").is_none());
    assert_eq!(text(&meta["status"]["browser"]["message"]).len(), 2048);
    assert_eq!(
        meta["features"],
        json!(["computer_use_setup_v1", "b".repeat(128)])
    );
    record
        .event(
            &app,
            &json!({"type":"error","code":"CONTRACT_MISMATCH","stage":"handshake","message":" "}),
        )
        .unwrap();
    record.exited(&app, None);
    let status = app.gateway_status(LEASE);
    assert_eq!(
        status["message"],
        "Host gateway failed: CONTRACT_MISMATCH (handshake)."
    );
    assert_eq!(status["state"], "needs_action");
    assert_eq!(status["retryable"], true);
    assert_eq!(status["connected"], false);
    assert!(status["gateway"].is_null());
}

#[tokio::test]
async fn commands_are_correlated_and_recoverable_failures_do_not_pause_the_lease() {
    let dir = tempfile::tempdir().unwrap();
    let app = Service::fixture(dir.path());
    let (record, mut rx, _stop) = fixture(&app);
    record.event(&app, &connected()).unwrap();
    let respond = async {
        let first = rx.recv().await.unwrap();
        let second = rx.recv().await.unwrap();
        let payload: Value = serde_json::from_slice(&first.bytes).unwrap();
        assert_eq!(payload["request_id"], first.id);
        assert_ne!(first.id, second.id);
        record.event(&app,&json!({"type":"result","request_id":second.id,"ok":false,
            "code":"A0_TAG_NOT_FOUND","error":"No tag found.","result":{"target":"private-correlation"}})).unwrap();
        record.event(&app,&json!({"type":"result","request_id":first.id,"ok":true,"result":{"state":"ready"}})).unwrap();
    };
    let (ok, err, ()) = tokio::join!(
        biased;
        app.gateway_request(LEASE,json!({"action":"setup_computer_use","request_id":"fake"}),2000,true),
        app.gateway_request(LEASE,json!({"action":"a0_tag_capture"}),2000,false),
        respond
    );
    assert_eq!(ok.unwrap()["state"], "ready");
    let failure = err.unwrap_err();
    assert_eq!(code(&failure), "A0_TAG_NOT_FOUND");
    assert_eq!(failure.to_string(), "No tag found.");
    assert!(!format!("{failure:?}").contains("private-correlation"));
    assert_eq!(
        failure.downcast_ref::<wire::CommandResult>().unwrap().0["target"],
        "private-correlation"
    );
    assert_eq!(
        public_error(&failure),
        json!({"code":"A0_TAG_NOT_FOUND","message":"No tag found."})
    );
    assert_eq!(app.gateway_status(LEASE)["state"], "connected");
    record
        .event(
            &app,
            &json!({"type":"result","request_id":"","ok":false,"error":"Close browser first."}),
        )
        .unwrap();
    assert_eq!(app.gateway_status(LEASE)["state"], "needs_action");
}

#[tokio::test]
async fn timeout_disconnect_and_exit_retire_only_their_own_requests() {
    let dir = tempfile::tempdir().unwrap();
    let app = Service::fixture(dir.path());
    let (old, mut rx, stop) = fixture(&app);
    old.event(&app, &connected()).unwrap();
    let payload = json!({"action":"prepare_browser"});
    let delayed = app
        .gateway_request(LEASE, payload.clone(), 1, true)
        .await
        .unwrap_err();
    assert_eq!(code(&delayed), "GATEWAY_COMMAND_TIMEOUT");
    assert!(old.pending.borrow().is_empty());
    let id = rx.recv().await.unwrap().id;
    old.event(&app, &json!({"type":"result","request_id":id,"ok":false}))
        .unwrap();
    assert_eq!(app.gateway_status(LEASE)["state"], "connected");
    let (canceled, ()) = tokio::join!(
        app.gateway_request(LEASE, payload.clone(), 2000, true),
        async {
            rx.recv().await.unwrap();
            assert!(app.gateway_disconnect(LEASE));
            assert_eq!(stop.await.unwrap(), "user_disconnect");
        }
    );
    assert_eq!(code(&canceled.unwrap_err()), "GATEWAY_STOPPED");
    app.gateway_stop_all("cli_update", true).await;
    assert!(app.gateway_suppressed(LEASE));
    assert!(app.gateway_status(LEASE)["gateway"].is_null());
    let refused = app.gateway_start(LEASE, dir.path(), &Value::Null, false);
    assert_eq!(refused["suppressed"], true);
    assert!(app.gateway_stop(LEASE, "user_reconnect"));
    let (new, mut rx, _stop) = fixture(&app);
    old.event(&app, &connected()).unwrap();
    old.exited(&app, None);
    assert_eq!(app.gateway_status(LEASE)["state"], "connecting");
    let (exited, ()) = tokio::join!(app.gateway_request(LEASE, payload, 2000, true), async {
        rx.recv().await.unwrap();
        new.exited(&app, None);
    });
    assert_eq!(code(&exited.unwrap_err()), "GATEWAY_EXITED");
}

#[cfg(unix)]
fn script(root: &Path, body: &str) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = root.join("synthetic-cli");
    std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
    path
}

#[cfg(unix)]
#[tokio::test]
async fn one_real_pipe_per_lease_and_graceful_shutdown() {
    tokio::task::LocalSet::new().run_until(async {
        let dir=tempfile::tempdir().unwrap();
        let app=Service::fixture(dir.path());
        let cli=script(dir.path(),r#"
            printf '%s\n' '{"type":"status","gateway":{"kind":"launcher","version":1,"id":"launcher-install","state":"connected"}}'
            IFS= read -r line || exit 1
            printf '%s\n' '{"type":"result","request_id":"launcher-1","ok":true,"result":"ready"}'
            IFS= read -r line || exit 1
            printf '%s\n' "$line" > stopped
        "#);
        let launch=json!({"host":"https://example.invalid","workspace":dir.path(),"gatewayId":"launcher-install"});
        for _ in 0..2 {
            let state=app.gateway_start(LEASE,&cli,&launch,false);
            assert_eq!(state["state"],"connecting");
        }
        assert_eq!(app.gateway.children.len(),1);
        assert_eq!(app.gateway_request(LEASE,json!({"action":"prepare_browser"}),2000,true).await.unwrap(),"ready");
        assert_eq!(app.gateway_status(LEASE)["state"],"connected");
        app.gateway_stop_all("app_quit",false).await;
        assert_eq!(app.gateway.children.len(),0);
        let stop:Value=serde_json::from_slice(&std::fs::read(dir.path().join("stopped")).unwrap()).unwrap();
        assert_eq!(stop,json!({"action":"shutdown","reason":"app_quit"}));
    }).await;
}

#[cfg(unix)]
#[tokio::test]
async fn startup_requires_versioned_status_and_terminates_silent_child() {
    let dir = tempfile::tempdir().unwrap();
    let app = Service::fixture(dir.path());
    let (record, commands, stop) = fixture(&app);
    let exe = script(
        dir.path(),
        "printf '%s\\n' '{\"type\":\"stage\",\"stage\":\"starting\"}'\nIFS= read -r line",
    );
    let process = command(exe)
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    child::supervise(
        app.clone(),
        record,
        process,
        commands,
        stop,
        Duration::from_millis(40),
    )
    .await;
    assert_eq!(app.gateway_status(LEASE)["code"], "GATEWAY_START_TIMEOUT");
}
