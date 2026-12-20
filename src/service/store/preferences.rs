use super::{
    error,
    host_access::{
        host_access_instance_key, normalize_host_access_defaults, normalize_host_access_instance,
        normalize_host_access_settings,
    },
    now, text,
};
use anyhow::Result;
use serde_json::{Value, json};
use uuid::Uuid;

fn number(value: &Value) -> Option<f64> {
    let n = value
        .as_f64()
        .or_else(|| text(value).trim().parse::<f64>().ok())?;
    n.is_finite().then_some(n)
}

pub(in crate::service) fn retention(value: &Value) -> Value {
    let count = number(&value["keepCount"])
        .unwrap_or(1.)
        .floor()
        .clamp(0., 20.);
    json!({"keepCount":count as u8})
}

pub(super) fn ports(value: &Value) -> Result<Value> {
    let port = |key: &str, fallback: u16| {
        number(&value[key])
            .map(f64::floor)
            .filter(|n| (1.0..=65535.0).contains(n))
            .map(|n| n as u16)
            .unwrap_or(fallback)
    };
    let ui = port("ui", 8880);
    let ssh = port("ssh", 55022);
    if ui == ssh {
        return Err(error(
            "INVALID_PORT_PREFERENCES",
            "Choose different ports for UI and SSH.",
        ));
    }
    Ok(json!({"ui":ui,"ssh":ssh}))
}

pub(in crate::service) fn saved_ports(value: &Value) -> Value {
    ports(value).unwrap_or_else(|_| json!({"ui":8880,"ssh":55022}))
}

fn preference(value: &Value, max: usize) -> String {
    text(value)
        .trim()
        .chars()
        .filter(|c| (' '..='~').contains(c))
        .take(max)
        .collect()
}

fn volume_prefix(value: &Value) -> String {
    let mut out = String::new();
    let mut separator = false;
    for c in preference(value, 120).chars() {
        if c.is_ascii_alphanumeric() || "_.-".contains(c) {
            if separator && !out.is_empty() {
                out.push('-')
            }
            out.push(c);
            separator = false;
        } else {
            separator = true;
        }
    }
    let trimmed = out.trim_matches('-');
    if trimmed.starts_with(|c: char| c.is_ascii_alphanumeric()) {
        trimmed.to_owned()
    } else {
        "a0-launcher".into()
    }
}

pub(super) fn storage(value: &Value) -> Result<Value> {
    let root = text(&value["hostRoot"]);
    if root.contains(char::is_control) || root.chars().count() > 512 {
        return Err(error(
            "INVALID_STORAGE_PREFERENCES",
            "Choose a valid workspace folder with a shorter path.",
        ));
    }
    Ok(normalize_storage_preferences(value))
}

pub fn normalize_storage_preferences(value: &Value) -> Value {
    // A filesystem path is not a display preference. Dropping non-ASCII
    // characters can point the next Instance at a different workspace.
    let root = text(&value["hostRoot"]).trim();
    json!({
        "mode":if text(&value["mode"]).trim()=="named_volume" {"named_volume"} else {"host_directory"},
        "hostRoot":if root.is_empty() {"~/agent-zero"} else {root},
        "hostPathMode":if text(&value["hostPathMode"]).trim()=="exact" {"exact"} else {"per_instance"},
        "volumePrefix":volume_prefix(&value["volumePrefix"])
    })
}

pub(in crate::service) fn instance_defaults(value: &Value) -> Value {
    let mut models = json!({});
    for (id, fallback) in [
        ("Main", "openrouter"),
        ("Utility", "openrouter"),
        ("Embedding", "huggingface"),
    ] {
        let item = &value["models"][id];
        let provider = preference(&item["provider"], 96);
        models[id] = json!({
            "provider":if provider.is_empty() {fallback} else {&provider},
            "model":preference(&item["model"],256),
            "apiKey":preference(&item["apiKey"],4096)
        });
    }
    json!({"models":models})
}

pub fn normalize_a0_tag_settings(value: &Value) -> Value {
    let key = preference(&value["instanceKey"], 263);
    let valid_key = key
        .split_once(':')
        .is_some_and(|(kind, id)| host_access_instance_key(kind, id) == key);
    let profile = preference(&value["defaultProfile"], 64);
    let valid_profile = profile.starts_with(|c: char| c.is_ascii_alphanumeric())
        && profile
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b));
    json!({
        "version":1,
        "enabled":value["enabled"]==true,
        "instanceKey":if valid_key {&key} else {""},
        "defaultProfile":if valid_profile {&profile} else {""}
    })
}

pub(super) fn host_access(value: &Value) -> Value {
    let mut settings = normalize_host_access_settings(value);
    if text(&settings["installationId"]).is_empty() {
        settings["installationId"] = Uuid::new_v4().to_string().into();
    }
    settings
}

// Keep independent switches when a dialog updates only one permission.
fn merge_config(existing: &Value, patch: &Value) -> Value {
    let mut next = existing.as_object().cloned().unwrap_or_default();
    let mut scopes = existing["scopes"].as_object().cloned().unwrap_or_default();
    if let Some(fields) = patch.as_object() {
        next.extend(fields.clone());
    }
    if let Some(fields) = patch["scopes"].as_object() {
        scopes.extend(fields.clone());
    }
    next.insert("scopes".into(), Value::Object(scopes));
    Value::Object(next)
}

pub(super) fn merge_host_access(current: &Value, update: &Value) -> Value {
    let mut settings = host_access(current);
    if let Some(flag) = update["onboardingComplete"].as_bool() {
        settings["onboardingComplete"] = flag.into();
    }
    if let Some(patch) = update.get("defaults") {
        settings["defaults"] =
            normalize_host_access_defaults(&merge_config(&settings["defaults"], patch));
    }
    // Fill only inherited local folder/browser values against the new defaults.
    // Explicit saved choices, including Computer Use opt-outs, remain authoritative.
    normalize_host_access_settings(&settings)
}

pub(super) fn set_instance_host_access(state: &mut Value, args: &Value) -> Result<Value> {
    let kind = text(&args[0]);
    let key = host_access_instance_key(kind, text(&args[1]));
    if key.is_empty() {
        return Err(error(
            "INVALID_HOST_ACCESS_INSTANCE",
            "Invalid Host access Instance",
        ));
    }
    let mut settings = host_access(&state["hostAccess"]);
    let existing = &settings["instances"][&key];
    if existing.is_null()
        && settings["instances"]
            .as_object()
            .is_some_and(|m| m.len() >= 512)
    {
        return Err(error(
            "INVALID_HOST_ACCESS_INSTANCE",
            "Too many saved Host access settings.",
        ));
    }
    let mut config = normalize_host_access_instance(
        &merge_config(existing, &args[2]),
        kind,
        &settings["defaults"],
    );
    settings["instances"][&key] = config.clone();
    state["hostAccess"] = settings;
    config["key"] = key.into();
    Ok(config)
}

pub(super) fn settings(state: &mut Value, value: &Value) -> Value {
    let ports = ports(&value["portPreferences"]);
    let ports_saved = ports.is_ok();
    let ports = ports.unwrap_or_else(|_| saved_ports(&state["portPreferences"]));
    if ports_saved {
        state["portPreferences"] = ports.clone();
    }
    let storage = storage(&value["storagePreferences"]);
    let storage_saved = storage.is_ok();
    if let Ok(storage) = storage {
        state["storagePreferences"] = storage;
    }
    state["instanceDefaults"] = instance_defaults(&value["instanceDefaults"]);
    state["hostAccess"] = merge_host_access(&state["hostAccess"], &value["hostAccess"]);

    let current = normalize_a0_tag_settings(&state["a0Tag"]);
    let candidate = value
        .get("a0Tag")
        .map(normalize_a0_tag_settings)
        .unwrap_or_else(|| current.clone());
    let tag_saved = candidate["enabled"] != true
        || (candidate["instanceKey"] != "" && candidate["defaultProfile"] != "");
    let tag = if tag_saved {
        state["a0Tag"] = candidate.clone();
        candidate
    } else {
        current
    };
    json!({
        "portPreferences":ports,
        "storagePreferences":normalize_storage_preferences(&state["storagePreferences"]),
        "instanceDefaults":state["instanceDefaults"],
        "hostAccess":state["hostAccess"],
        "a0Tag":tag,
        "saved":{"portPreferences":ports_saved,"storagePreferences":storage_saved,
                 "instanceDefaults":true,"hostAccess":true,"a0Tag":tag_saved}
    })
}

pub(super) fn endpoint(value: &Value) -> Value {
    let id = text(&value["id"]).trim();
    let docker_host = text(&value["dockerHost"]).trim();
    if id.is_empty() || docker_host.is_empty() {
        return Value::Null;
    }
    json!({
        "id":id, "dockerHost":docker_host, "label":text(&value["label"]).trim(),
        "provider":text(&value["provider"]).trim(), "updatedAt":text(&value["updatedAt"])
    })
}

pub(super) fn save_endpoint(state: &mut Value, value: &Value) -> Result<Value> {
    let mut preference = endpoint(value);
    if preference.is_null() {
        return Err(error(
            "INVALID_RUNTIME_ENDPOINT",
            "Invalid runtime endpoint",
        ));
    }
    preference["updatedAt"] = now().into();
    state["runtimeEndpointPreference"] = preference.clone();
    Ok(preference)
}

pub(super) fn resume(value: &Value) -> Value {
    if value["pending"] != true {
        return Value::Null;
    }
    json!({"pending":true,"reason":text(&value["reason"]),
        "createdAt":text(&value["createdAt"]),"updatedAt":text(&value["updatedAt"])})
}

pub(super) fn save_resume(state: &mut Value, value: &Value) -> Value {
    let now = now();
    let previous = resume(&state["runtimeSetupResume"]);
    let created = text(&previous["createdAt"]);
    let marker = json!({"pending":true,"reason":text(&value["reason"]),
        "createdAt":if created.is_empty() {&now} else {created},"updatedAt":now});
    state["runtimeSetupResume"] = marker.clone();
    marker
}
