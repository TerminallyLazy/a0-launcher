use super::*;

const SNAPSHOT: &str = "docker-manager:getInstanceTabs";

#[tokio::test]
async fn detached_authority_follows_the_native_handoff() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = Service::fixture(dir.path());
    let frames = app.fixture_frames();
    let owner = "instance-tab-1";
    let other = "instance-tab-2";
    app.fixture_tab(owner, "remote:r1");
    app.fixture_tab(other, "local:ab12");

    assert!(app.authorize("startup", "check-launcher-update", &Value::Null));
    assert!(!app.authorize("startup", SNAPSHOT, &Value::Null));
    assert!(!app.authorize("main", SNAPSHOT, &Value::Null));
    app.showing.set(true);
    assert!(!app.authorize("startup", "check-launcher-update", &Value::Null));
    assert!(app.authorize("main", SNAPSHOT, &Value::Null));
    assert!(!app.authorize(owner, SNAPSHOT, &Value::Null));

    // The detached document may load before the native window acknowledges
    // the move. Its first snapshot must wait for the completed handoff.
    let detach = app.invoke(
        "main",
        "docker-manager:detachInstanceTab",
        json!({"id":owner}),
    );
    tokio::pin!(detach);
    assert!(futures_util::poll!(detach.as_mut()).is_pending());
    let frame = frames.try_recv().unwrap();
    assert_eq!(frame["action"], "instance.detach");
    assert_eq!(frame["payload"]["id"], owner);
    assert!(app.authorize(owner, SNAPSHOT, &Value::Null));
    assert!(!app.authorize(other, SNAPSHOT, &Value::Null));
    let snapshot = app.invoke(owner, SNAPSHOT, Value::Null);
    tokio::pin!(snapshot);
    assert!(futures_util::poll!(snapshot.as_mut()).is_pending());
    app.fixture_reply(frame["id"].as_u64().unwrap(), json!(true));
    assert_eq!(
        detach.await.unwrap(),
        json!({"detached":true,"tabId":owner})
    );
    let state = snapshot.await.unwrap();
    assert_eq!(state["tabs"][0]["id"], owner);
    assert_eq!(state["tabs"][0]["detached"], true);
    assert_eq!(state["activeTabId"], other);

    for method in [
        "reloadInstanceTab",
        "reattachInstanceTab",
        "setDetachedInstanceContentVisible",
    ] {
        let action = format!("docker-manager:{method}");
        assert!(app.authorize(owner, &action, &json!({"id":owner})));
        assert!(!app.authorize(owner, &action, &json!({"id":other})));
    }
    for method in [
        "retryHostGateway",
        "hostGatewayCommand",
        "setInstanceHostAccess",
    ] {
        let action = format!("docker-manager:{method}");
        assert!(app.authorize(owner, &action, &json!({"tabId":owner})));
        assert!(!app.authorize(owner, &action, &json!({"id":owner,"tabId":other})));
    }
    let appearance = "docker-manager:setRemoteInstanceAppearance";
    assert!(app.authorize(owner, appearance, &json!({"id":"r1"})));
    assert!(!app.authorize(owner, appearance, &json!({"id":"r2"})));
    assert!(!app.authorize(
        owner,
        "docker-manager:setLocalInstanceAppearance",
        &json!({"containerId":"ab12"})
    ));
    for action in [
        "docker-manager:getState",
        "docker-manager:closeInstanceTab",
        "docker-manager:deleteRemoteInstance",
        "instance.detach",
        "credentialRead",
        "smoke.report",
    ] {
        assert!(
            !app.authorize(owner, action, &json!({"id":owner,"tabId":owner})),
            "{action}"
        );
    }

    let reattach = "docker-manager:reattachInstanceTab";
    assert!(
        app.invoke("main", reattach, json!({"id":owner}))
            .await
            .is_err()
    );
    let returning = app.invoke(owner, reattach, json!({"id":owner}));
    tokio::pin!(returning);
    assert!(futures_util::poll!(returning.as_mut()).is_pending());
    let frame = frames
        .try_iter()
        .find(|m| m["action"] == "instance.reattach")
        .unwrap();
    assert_eq!(frame["payload"]["id"], owner);
    app.fixture_reply(frame["id"].as_u64().unwrap(), json!(true));
    assert_eq!(
        returning.await.unwrap(),
        json!({"detached":false,"tabId":owner})
    );
    assert!(!app.authorize(owner, SNAPSHOT, &Value::Null));
    let state = app.invoke("main", SNAPSHOT, Value::Null).await.unwrap();
    assert_eq!(state["activeTabId"], owner);
    assert!(state["tabs"][0].get("detached").is_none());
}
