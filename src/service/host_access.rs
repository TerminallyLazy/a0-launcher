//! Host access creation defaults and explicit per-Instance leases are separate.
//! Older profiles must never silently acquire Computer Use or Browser access.

use serde_json::{Value, json};
use url::Url;

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

fn bounded(value: &str, mut remaining: usize) -> String {
    value
        .chars()
        .take_while(|c| {
            let Some(next) = remaining.checked_sub(c.len_utf16()) else {
                return false;
            };
            remaining = next;
            true
        })
        .collect()
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._:-".contains(&c))
}

pub fn host_access_instance_key(kind: &str, id: &str) -> String {
    let id = id.trim();
    if !matches!(kind, "remote" | "local") || id.len() > 256 || !valid_id(id) {
        return String::new();
    }
    format!("{kind}:{id}")
}

pub fn normalize_installation_id(value: &str) -> String {
    let id = bounded(value.trim(), 128);
    if valid_id(&id) { id } else { String::new() }
}

pub fn normalize_host_folder(value: &str) -> String {
    let folder = value.trim();
    if folder.contains(['\0', '\r', '\n']) {
        return String::new();
    }
    bounded(folder, 4096)
}

pub fn normalize_browser_selection(value: &str) -> String {
    let selection = bounded(&value.trim().replace(['\0', '\r', '\n'], ""), 512);
    // Older connectors stored the transient local browser's debugger URL.
    if let Ok(url) = Url::parse(&selection)
        && matches!(url.scheme(), "ws" | "wss")
        && matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))
        && let Some(guid) = url
            .path()
            .to_ascii_lowercase()
            .strip_prefix("/devtools/browser/")
        && !guid.is_empty()
        && !guid.contains('/')
    {
        return String::new();
    }
    selection
}

pub fn normalize_host_access_scopes(value: &Value, fallback: &Value) -> Value {
    let flag = |key: &str, default: bool| {
        value[key]
            .as_bool()
            .or_else(|| fallback[key].as_bool())
            .unwrap_or(default && !fallback.is_object())
    };
    let files = flag("files", true);
    // "files" used to mean both read and write.
    let file_write = files
        && value["file_write"]
            .as_bool()
            .or_else(|| value["files"].as_bool())
            .or_else(|| fallback["file_write"].as_bool())
            .unwrap_or(files);
    json!({
        "files": files,
        "file_write": file_write,
        "code_execution": file_write && flag("code_execution", true),
        "browser": flag("browser", false),
        "computer_use": flag("computer_use", false)
    })
}

pub fn normalize_host_access_defaults(value: &Value) -> Value {
    let configured = value["configured"]
        .as_bool()
        .unwrap_or(value["masterEnabled"] != false);
    let mut fallback = normalize_host_access_scopes(&Value::Null, &Value::Null);
    fallback["computer_use"] = true.into();
    json!({
        "configured":configured,
        "masterEnabled":value["masterEnabled"].as_bool().unwrap_or(configured),
        "folder":normalize_host_folder(text(&value["folder"])),
        "scopes":normalize_host_access_scopes(&value["scopes"], &fallback),
        "browserSelection":normalize_browser_selection(text(&value["browserSelection"]))
    })
}

fn instance(value: &Value, kind: &str, defaults: &Value) -> Value {
    let mut fallback = defaults["scopes"].clone();
    fallback["computer_use"] = false.into();
    let selection = |key: &str| {
        if kind == "local" && text(&value[key]).is_empty() {
            text(&defaults[key])
        } else {
            text(&value[key])
        }
    };
    json!({
        "configured":value["configured"] == true,
        "masterEnabled":value["masterEnabled"].as_bool().unwrap_or(defaults["masterEnabled"] == true),
        "folder":normalize_host_folder(selection("folder")),
        "scopes":normalize_host_access_scopes(&value["scopes"], &fallback),
        "browserSelection":normalize_browser_selection(selection("browserSelection"))
    })
}

pub fn normalize_host_access_instance(value: &Value, kind: &str, defaults: &Value) -> Value {
    instance(value, kind, &normalize_host_access_defaults(defaults))
}

pub fn normalize_host_access_settings(value: &Value) -> Value {
    let defaults = normalize_host_access_defaults(&value["defaults"]);
    let mut instances = serde_json::Map::new();
    if let Some(raw) = value["instances"].as_object() {
        for (key, config) in raw {
            let Some((kind, id)) = key.split_once(':') else {
                continue;
            };
            let key = host_access_instance_key(kind, id);
            if !key.is_empty() {
                instances.insert(key, instance(config, kind, &defaults));
                if instances.len() == 512 {
                    break;
                }
            }
        }
    }
    json!({
        "version":1,
        "onboardingComplete":value["onboardingComplete"] == true,
        "installationId":normalize_installation_id(text(&value["installationId"])),
        "defaults":defaults,
        "instances":instances
    })
}

pub fn resolve_instance_host_access(settings: &Value, target: &Value, current: &Value) -> Value {
    let settings = normalize_host_access_settings(settings);
    let kind = target["kind"].as_str().unwrap_or("local");
    let key = host_access_instance_key(kind, text(&target["id"]));
    let unconfigured = json!({"configured":false,"masterEnabled":false});
    let input = settings["instances"]
        .get(&key)
        .or_else(|| current.is_object().then_some(current))
        .unwrap_or(&unconfigured);
    let mut config = instance(input, kind, &settings["defaults"]);
    let folder = normalize_host_folder(text(&target["folder"]));
    let source = if !folder.is_empty() {
        config["folder"] = folder.into();
        "instance_workspace"
    } else if !text(&config["folder"]).is_empty() {
        "configured"
    } else {
        ""
    };
    config["folderSource"] = source.into();
    config["key"] = key.into();
    config["kind"] = kind.into();
    config
}

pub fn host_access_matches_gateway(config: &Value, gateway: &Value) -> bool {
    (config["masterEnabled"] != false) == (gateway["master_enabled"] != false)
        && [
            "files",
            "file_write",
            "code_execution",
            "browser",
            "computer_use",
        ]
        .iter()
        .all(|scope| (config["scopes"][scope] == true) == (gateway["scopes"][scope] == true))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_do_not_grant_access_to_unconfigured_or_legacy_instances() {
        let settings = normalize_host_access_settings(&json!({
            "defaults":{"folder":"/home/default","browserSelection":"safari:default"},
            "instances":{"local:old":{"configured":true,"scopes":{"files":true}}}
        }));
        assert_eq!(
            settings["defaults"]["scopes"],
            json!({"files":true,"file_write":true,"code_execution":true,"browser":false,"computer_use":true})
        );
        assert_eq!(
            settings["instances"]["local:old"]["scopes"]["computer_use"],
            false
        );
        for kind in ["local", "remote"] {
            let config = resolve_instance_host_access(
                &settings,
                &json!({"kind":kind,"id":"other"}),
                &Value::Null,
            );
            assert_eq!(config["configured"], false);
            assert_eq!(config["masterEnabled"], false);
            if kind == "remote" {
                assert_eq!(config["folder"], "");
                assert_eq!(config["browserSelection"], "");
            }
        }
    }

    #[test]
    fn saved_scope_choices_override_stale_tabs_and_enforce_dependencies() {
        let settings = json!({"instances":{"local:abc":{
            "configured":true,"folder":"/previous","scopes":{"file_write":false,"code_execution":true,"browser":true}
        }}});
        let resolved = resolve_instance_host_access(
            &settings,
            &json!({"kind":"local","id":"abc","folder":"/workspace"}),
            &json!({"configured":false}),
        );
        assert_eq!(resolved["configured"], true);
        assert_eq!(resolved["folderSource"], "instance_workspace");
        assert_eq!(resolved["folder"], "/workspace");
        assert_eq!(resolved["scopes"]["code_execution"], false);
        assert_eq!(resolved["scopes"]["browser"], true);
        assert!(host_access_matches_gateway(
            &resolved,
            &json!({"master_enabled":true,"scopes":resolved["scopes"]})
        ));
        assert!(!host_access_matches_gateway(
            &resolved,
            &json!({"master_enabled":true,"scopes":{}})
        ));
    }

    #[test]
    fn stale_local_debugger_selections_are_dropped_but_browser_ids_survive() {
        assert_eq!(
            normalize_browser_selection("ws://localhost:9222/devtools/browser/previous"),
            ""
        );
        for selection in [
            "chrome-cdp",
            "safari:default",
            "ws://browser.example/devtools/browser/custom",
        ] {
            assert_eq!(normalize_browser_selection(selection), selection);
        }
        assert_eq!(normalize_host_folder("/bad\nfolder"), "");
        assert_eq!(normalize_host_folder("/bad\0folder"), "");
    }
}
