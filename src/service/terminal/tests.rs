use super::*;

#[test]
fn saved_identity_and_scheme_determine_the_target() {
    let request = json!({"kind":"remote","instanceId":"demo","host":"https://foreign.invalid/"});
    let saved = json!({"id":"demo","url":"https://saved.invalid/base/"});
    assert_eq!(target(&request, Some(&saved)).unwrap()["url"], saved["url"]);
    for bad in [
        json!({"id":"other","url":"https://saved.invalid"}),
        json!({"id":"demo","url":"https://u:p@example.invalid/"}),
        json!({"id":"demo","url":"file:///tmp/example"}),
    ] {
        assert!(target(&request, Some(&bad)).is_err());
    }
    assert!(target(&request, None).is_err());
    for bad in [
        "https://external.invalid",
        "http://localhost:0",
        "http://u:p@127.0.0.1",
        "file:///tmp",
        "http://localhost\n:5000",
    ] {
        assert!(target(&json!({"host":bad}), None).is_err());
    }
    let legacy = target(
        &json!({"host":"http://[::1]:32080/","containerId":"invalid"}),
        None,
    )
    .unwrap();
    assert_eq!(legacy["containerId"], "");
    let local = target(
        &json!({"host":"http://127.0.0.1:32080/","containerId":"abc"}),
        None,
    )
    .unwrap();
    let mut row = json!({"containerId":"abc","state":"running","uiUrl":"http://127.0.0.1:32080/"});
    assert!(matches_local(&row, &local));
    row["state"] = "exited".into();
    assert!(!matches_local(&row, &local));
    row["state"] = "running".into();
    row["uiUrl"] = "http://127.0.0.1:32081/".into();
    assert!(!matches_local(&row, &local));
}

#[test]
fn direct_mode_requires_both_complete_switches() {
    assert!(supports_direct(
        "Options: [--no-docker-discovery]\n --connect, -c"
    ));
    for help in [
        "",
        "--connect",
        "--no-docker-discovery",
        "--connection --no-docker-discovery",
        "--connect --no-docker-discovery-later",
    ] {
        assert!(!supports_direct(help));
    }
    assert!(Login::read(&json!({"username":"x","password":"a\u{0}b"})).is_err());
    assert!(
        Login::read(&json!({"username":"   ","password":"p"}))
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn picker_cancellation_and_invalid_folders_never_start_a_terminal() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(
        chosen_directory(&json!({"canceled":true,"filePaths":[dir.path()]}))
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        chosen_directory(&json!({"filePaths":[dir.path()]}))
            .await
            .unwrap()
            .as_deref(),
        Some(dir.path())
    );
    let file = dir.path().join("file");
    std::fs::write(&file, b"").unwrap();
    for choice in [
        Value::Null,
        json!({"filePaths":["relative"]}),
        json!({"filePaths":[file]}),
    ] {
        assert!(chosen_directory(&choice).await.is_err());
    }
    let service = Service::fixture(dir.path());
    for (surface, action, body) in [
        ("other", "openDockerLoginTerminal", Value::Null),
        ("other", "openCliTerminal", json!({})),
        ("main", "unknown", json!({})),
        (
            "main",
            "openCliTerminal",
            json!({"host":"http://other.invalid"}),
        ),
    ] {
        assert!(
            service
                .terminal_action(surface, action, &body)
                .await
                .is_err()
        );
    }
}
