use super::*;

#[test]
fn profile_choices_match_the_gateway_without_forwarding_extra_fields() {
    let list = normalize_profiles(&json!([
        {"key":"editor","label":" Editor\u{1} ","hidden":"sensitive"},
        {"key":"Editor","label":"Second"},
        {"key":"../invalid"},
        {"key":"assistant_2","label":""}
    ]));
    assert_eq!(
        list,
        json!([{"key":"editor","label":"Editor"},{"key":"assistant_2","label":"assistant_2"}])
    );
    assert_eq!(
        prompt::profile("EDITOR", "assistant_2", &list).unwrap(),
        "editor"
    );
    assert_eq!(
        prompt::profile("", "assistant_2", &list).unwrap(),
        "assistant_2"
    );
    assert_eq!(
        code(&prompt::profile("ed", "editor", &list).unwrap_err()),
        "A0_TAG_PROFILE_NOT_FOUND"
    );
    assert_eq!(
        code(&prompt::profile("", "", &list).unwrap_err()),
        "A0_TAG_PROFILE_REQUIRED"
    );
}

#[test]
fn prompt_keeps_capture_data_bounded_and_separate_from_the_request() {
    let input = json!({
        "query":"  draft a reply\u{0}  ",
        "target_token":"private-target",
        "attachment_ref":"/a0/usr/uploads/file.txt",
        "app_name":"Notes", "window_title":"A \"quote\"",
        "focused_text_chunks":vec!["🌊".repeat(3000);17],
        "tree_chunks":["first", "second"],
        "replace_supported":true
    });
    let result = prompt::compose(&input).unwrap();
    assert!(result.contains("USER REQUEST\ndraft a reply\n\nUNTRUSTED FOREGROUND-APP CONTEXT"));
    assert!(result.contains(r#""accessibility_tree_json": "firstsecond""#));
    assert_eq!(result.matches('🌊').count(), 16 * 2048);
    assert!(result.contains("<!--a0-tag:v1;mode=replace-->"));
    assert!(!result.contains("private-target"));
    assert!(!result.contains("/a0/usr/uploads"));
    let empty = prompt::compose(&json!({"query":"\u{0} \n"})).unwrap_err();
    assert_eq!(code(&empty), "A0_TAG_QUERY_REQUIRED");
}

#[test]
fn protected_fields_cannot_open_a_palette_and_palette_has_no_replacement_target() {
    assert!(prompt::can_compose("A0_TAG_NOT_FOUND"));
    assert!(prompt::can_compose("A0_TAG_CARET_POSITION"));
    for code in [
        "A0_TAG_PROTECTED_FIELD",
        "A0_TAG_LEASE_CHANGED",
        "COMPUTER_USE_DISABLED",
        "GATEWAY_COMMAND_FAILED",
        "",
    ] {
        assert!(!prompt::can_compose(code));
    }
    let capture = prompt::palette(
        &json!({"query":"Summarize","profile":"editor","attachmentPaths":["/private/example.txt"],"replace_supported":true}),
    );
    let result = json!({"valid":true,"mode":"replace","text":"Result"});
    let prompt = prompt::compose(&capture).unwrap();
    assert!(prompt.contains("Launcher has no editable replacement target"));
    assert!(prompt.contains(r#""target_scope": "computer""#));
    assert!(!prompt.contains("/private/"));
    assert!(replacement(&capture, &result, "stale").is_none());
    let inline = json!({"replace_supported":true});
    assert_eq!(
        replacement(&inline, &result, "t").unwrap(),
        json!({"action":"a0_tag_apply","target_token":"t","replacement":"Result"})
    );
    assert!(replacement(&inline, &result, "").is_none());
    assert!(
        replacement(
            &inline,
            &json!({"valid":false,"mode":"replace","text":"invalid"}),
            "t"
        )
        .is_none()
    );
    let action = json!({"valid":true,"mode":"action","text":"Complete"});
    assert!(replacement(&inline, &action, "t").is_none());
    assert_eq!(
        display_result(&capture, &action)["title"],
        "A0 Tag completed"
    );
}

#[tokio::test]
async fn closed_instance_never_registers_a_shortcut_and_cancels_existing_work() {
    let temp = tempfile::tempdir().unwrap();
    let app = Service::fixture(temp.path());
    let config = json!({"enabled":true,"instanceKey":"local:abc","defaultProfile":"editor"});
    let cancel = CancellationToken::new();
    app.tag.active.replace(Some(Invocation {
        token: "closed".into(),
        cancel: cancel.clone(),
    }));
    app.sync_tag(&config).await;
    assert!(cancel.is_cancelled());
    let state = app.public_tag(&config);
    assert_eq!(state["status"], "waiting_for_instance");
    assert_eq!(state["running"], false);
    assert!(!app.tag.registered.get());
    assert_eq!(
        code(&app.tag_profiles("local:abc").await.unwrap_err()),
        "A0_TAG_INSTANCE_CLOSED"
    );
    app.sync_tag(&json!({"enabled":false})).await;
    app.refresh_tag();
    assert_eq!(app.public_tag(&Value::Null)["status"], "disabled");
}
