use super::*;
use crate::service::{
    Service,
    engine::tests::{fixture, reply},
};
use std::io::Read;

#[test]
fn env_and_settings_only_include_the_selected_category() {
    let env = " export AUTH_LOGIN = alice\r\nAUTH_PASSWORD=test\n# API_KEY_NO=skip\nAPI_KEY_TEST=key\nRUNTIME_TOKEN=token\nDEFAULT_USER_TIMEZONE=UTC\nA0_SET_MODEL=demo\nA0_SET__model_config__chat_model__name=fixture\nA0_PERSISTENT_RUNTIME_ID=other\n";
    assert_eq!(
        filter_env(env, &["auth"]),
        " export AUTH_LOGIN = alice\nAUTH_PASSWORD=test\n"
    );
    assert_eq!(
        filter_env(env, &["secrets"]),
        "API_KEY_TEST=key\nRUNTIME_TOKEN=token\n"
    );
    assert_eq!(
        filter_env(env, &["settings"]),
        "DEFAULT_USER_TIMEZONE=UTC\nA0_SET_MODEL=demo\n"
    );
    assert_eq!(
        filter_env(env, &["providers"]),
        "A0_SET__model_config__chat_model__name=fixture\n"
    );
    let settings = json!({"version":"v1","auth_login":"alice","auth_password":"test",
        "secrets":"hidden","api_keys":{"demo":"hidden"},"mcp_server_token":"hidden",
        "litellm_global_kwargs":{"provider":"demo"},"mcp_server_enabled":true,"timezone":"UTC",
        "other":"ignored"})
    .to_string();
    let selected = |keys: &[&str]| {
        serde_json::from_str::<Value>(&filter_settings(&settings, keys).unwrap()).unwrap()
    };
    assert_eq!(
        selected(&["mcp", "settings"]),
        json!({"version":"v1","mcp_server_enabled":true,"timezone":"UTC"})
    );
    assert_eq!(
        selected(&["secrets"]),
        json!({"version":"v1","secrets":"hidden","api_keys":{"demo":"hidden"},"mcp_server_token":"hidden"})
    );
    assert_eq!(
        selected(&["providers"]),
        json!({"version":"v1","litellm_global_kwargs":{"provider":"demo"}})
    );
    assert!(
        filter_settings("invalid JSON", &["auth"])
            .unwrap()
            .is_empty()
    );
}

#[test]
fn only_immediate_unreserved_plugin_names_are_eligible() {
    for name in [
        "",
        ".",
        "..",
        "_model_config",
        "_oauth",
        "_OAUTH",
        "_oauth ",
        "sub/plugin",
        "..\\other",
        "foo\0",
        "name\n",
    ] {
        assert!(!ordinary_plugin(name), "{name:?}");
    }
    assert!(ordinary_plugin("my plugin"));
    assert!(ordinary_plugin("AGENTS.md"));
}

fn tar_files(items: &[(&str, &str)]) -> Vec<u8> {
    let mut tar = tar::Builder::new(Vec::new());
    for &(path, data) in items {
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Regular);
        header.set_size(data.len() as u64);
        tar.append_data(&mut header, path, data.as_bytes()).unwrap();
    }
    tar.into_inner().unwrap()
}

fn file(archive: &[u8], expected: &str) -> String {
    let mut tar = tar::Archive::new(archive);
    let mut entries = tar.entries().unwrap();
    let mut entry = entries.next().unwrap().unwrap();
    assert_eq!(entry.path_bytes().as_ref(), expected.as_bytes());
    let mut content = String::new();
    entry.read_to_string(&mut content).unwrap();
    assert!(entries.next().is_none());
    content
}

#[tokio::test]
async fn partial_copy_filters_generated_archives_and_reserved_plugins() {
    let dir = tempfile::tempdir().unwrap();
    let app = Service::fixture(dir.path());
    let op = Operation::fixture(&app);
    let (engine, server) = fixture().await;
    let serve = async {
        let env = tar_files(&[(".env", "AUTH_LOGIN=user\nAPI_KEY_TEST=excluded\n")]);
        reply(
            &server,
            "GET /containers/a/archive?path=%2Fa0%2Fusr%2F.env",
            200,
            &env,
        )
        .await;
        let (_, upload) = reply(
            &server,
            "PUT /containers/b/archive?path=%2Fa0%2Fusr&noOverwriteDirNonDir=true",
            200,
            b"",
        )
        .await;
        assert_eq!(file(&upload, ".env"), "AUTH_LOGIN=user\n");
        let settings = tar_files(&[(
            "settings.json",
            r#"{"api_keys":{},"auth_login":"user","version":1}"#,
        )]);
        reply(
            &server,
            "GET /containers/a/archive?path=%2Fa0%2Fusr%2Fsettings.json",
            200,
            &settings,
        )
        .await;
        let (_, upload) = reply(
            &server,
            "PUT /containers/b/archive?path=%2Fa0%2Fusr&noOverwriteDirNonDir=true",
            200,
            b"",
        )
        .await;
        assert_eq!(
            file(&upload, "settings.json"),
            "{\n    \"version\": 1,\n    \"auth_login\": \"user\"\n}\n"
        );
        let (_, directory) = reply(
            &server,
            "PUT /containers/b/archive?path=%2Fa0%2Fusr&noOverwriteDirNonDir=true",
            200,
            b"",
        )
        .await;
        assert_eq!(file(&directory, "plugins"), "");
        reply(
            &server,
            "GET /containers/a/archive?path=%2Fa0%2Fusr%2Fplugins%2F_model_config",
            404,
            b"",
        )
        .await;
        let listing = tar_files(&[
            ("plugins/_model_config/model", "x"),
            ("plugins/_oauth/tokens", "excluded"),
            ("plugins/notes/index", "yes"),
        ]);
        reply(
            &server,
            "GET /containers/a/archive?path=%2Fa0%2Fusr%2Fplugins",
            200,
            &listing,
        )
        .await;
        let notes = tar_files(&[("notes/index", "yes")]);
        reply(
            &server,
            "GET /containers/a/archive?path=%2Fa0%2Fusr%2Fplugins%2Fnotes",
            200,
            &notes,
        )
        .await;
        let (_, upload) = reply(
            &server,
            "PUT /containers/b/archive?path=%2Fa0%2Fusr%2Fplugins&noOverwriteDirNonDir=true",
            200,
            b"",
        )
        .await;
        assert_eq!(notes, upload);
        reply(
            &server,
            "GET /containers/a/archive?path=%2Fa0%2Fusr%2Fagents",
            404,
            b"",
        )
        .await;
    };
    let (result, _) = tokio::join!(
        copy(
            &engine,
            "a",
            "b",
            &["auth", "plugins", "providers", "agents"],
            &op
        ),
        serve
    );
    result.unwrap();
    assert_eq!(op.snapshot()["message"], "Copying agents data");
}

#[tokio::test]
async fn full_copy_and_empty_selection_are_distinct() {
    let dir = tempfile::tempdir().unwrap();
    let app = Service::fixture(dir.path());
    let op = Operation::fixture(&app);
    let (engine, server) = fixture().await;
    copy(&engine, "a", "b", &[], &op).await.unwrap();
    assert!(copy(&engine, "a", "a", CATEGORIES, &op).await.is_err());
    let serve = async {
        let tree = tar_files(&[("usr/other/file", "unlisted categories included")]);
        reply(
            &server,
            "GET /containers/a/archive?path=%2Fa0%2Fusr",
            200,
            &tree,
        )
        .await;
        let (_, upload) = reply(
            &server,
            "PUT /containers/b/archive?path=%2Fa0&noOverwriteDirNonDir=true",
            200,
            b"",
        )
        .await;
        assert_eq!(tree, upload);
    };
    let (result, _) = tokio::join!(copy(&engine, "a", "b", CATEGORIES, &op), serve);
    result.unwrap();
    op.cancel.cancel();
    assert!(copy(&engine, "a", "b", CATEGORIES, &op).await.is_err());
}
