//! Renderer-facing state is rebuilt from named fields. Credential handles,
//! raw inspections, gateway secrets and the installation ID stay private.
use super::{Service, auth, host_access, store, text};
use serde_json::{Value, json};

pub(super) fn array(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}
fn clean(value: &Value, max: usize) -> String {
    text(value)
        .trim()
        .chars()
        .filter(|c| !c.is_ascii_control())
        .take(max)
        .collect()
}
fn fields(source: &Value, names: &str) -> Value {
    let mut out = json!({});
    for key in names.split_ascii_whitespace() {
        if let Some(value) = source.get(key).filter(|v| !v.is_object() && !v.is_array()) {
            out[key] = value.clone();
        }
    }
    out
}
fn has(source: &Value, names: &str) -> bool {
    names
        .split_ascii_whitespace()
        .all(|key| !text(&source[key]).is_empty())
}
fn valid_tag(value: &Value) -> bool {
    let Some(raw) = text(value).strip_prefix('v') else {
        return false;
    };
    raw.bytes().all(|b| b.is_ascii_digit() || b == b'.') && super::releases::version(raw).is_ok()
}
fn version(input: &Value) -> Option<Value> {
    if !has(input, "id displayVersion")
        || !matches!(text(&input["category"]), "official_release" | "local_build")
        || !matches!(
            text(&input["availability"]),
            "available" | "installed" | "update_available" | "installing" | "error"
        )
    {
        return None;
    }
    let mut out = fields(
        input,
        "id displayVersion category availability matchHint digestHint differsFromPublished activeState publishedAt updatedAt sizeBytes",
    );
    out["isActive"] = json!(input["isActive"] == true);
    for key in ["matchedReleaseTag", "publishedReleaseTag"] {
        if valid_tag(&input[key]) {
            out[key] = input[key].clone();
        }
    }
    if input["channelBadges"]
        .as_array()
        .is_some_and(|v| v.iter().all(Value::is_string))
    {
        out["channelBadges"] = input["channelBadges"].clone();
    }
    if let Some(value) = input.get("installability")
        && (value.is_null()
            || matches!(text(value), "unknown" | "installable" | "not_yet_available"))
    {
        out["installability"] = value.clone();
    }
    Some(out)
}
fn copy_identity(out: &mut Value, input: &Value, prefix: bool) {
    let key = |field: &'static str, runtime: &'static str| if prefix { runtime } else { field };
    let tag = key("tag", "runtimeTag");
    if valid_tag(&input[tag]) {
        out[tag] = input[tag].clone();
    }
    for (field, n) in [
        (key("version", "runtimeVersion"), 80),
        (key("branch", "runtimeBranch"), 120),
        (key("commit", "runtimeCommit"), 64),
        (key("shortCommit", "runtimeShortCommit"), 12),
    ] {
        let mut v = clean(&input[field], n);
        if n <= 64 {
            if v.len() < 7 || !v.bytes().all(|c| c.is_ascii_hexdigit()) {
                continue;
            }
            v.make_ascii_lowercase();
        }
        if !v.is_empty() {
            out[field] = v.into();
        }
    }
    if prefix && input["runtimeSource"].is_object() {
        let mut source = json!({});
        copy_identity(&mut source, &input["runtimeSource"], false);
        if source.as_object().is_some_and(|s| !s.is_empty()) {
            out["runtimeSource"] = source;
        }
    } else if !prefix {
        if input["type"] == "health" {
            out["type"] = "health".into();
        }
        let describe = clean(&input["describe"], 160);
        if !describe.is_empty() {
            out["describe"] = describe.into();
        }
    }
}

pub(crate) fn instance(input: &Value, remote: bool) -> Option<Value> {
    let mut out = if remote {
        if !has(input, "id name") || auth::http(text(&input["url"])).is_none() {
            return None;
        }
        let mut row = fields(input, "id name url createdAt updatedAt");
        if input["allowUntrustedCertificate"] == true {
            row["allowUntrustedCertificate"] = true.into();
        }
        let health = &input["health"];
        if matches!(text(&health["status"]), "online" | "offline" | "checking") {
            row["health"] = fields(health, "status checkedAt");
            let err = clean(&health["error"], 160);
            if !err.is_empty() {
                row["health"]["error"] = err.into();
            }
        }
        row
    } else {
        if !has(input, "containerId containerName") {
            return None;
        }
        let mut row = fields(
            input,
            "containerId containerName instanceName imageRef isBackendImage tag versionTag state status createdAt",
        );
        if valid_tag(&input["matchedReleaseTag"]) {
            row["matchedReleaseTag"] = input["matchedReleaseTag"].clone();
        }
        if auth::http(text(&input["uiUrl"])).is_some() {
            row["uiUrl"] = input["uiUrl"].clone();
        }
        if let Some(labels) = input["labels"].as_object() {
            let mut safe = json!({});
            for (key, value) in labels {
                if value.is_string() && key.starts_with("a0.launcher.") {
                    safe[key] = value.clone();
                }
            }
            row["labels"] = safe;
        }
        if let Some(ports) = input["ports"].as_array() {
            row["ports"] = Value::Array(
                ports
                    .iter()
                    .map(|v| fields(v, "privatePort publicPort type ip"))
                    .collect(),
            );
        }
        let storage = &input["workspaceStorage"];
        if storage.is_object() {
            let mut public = fields(
                storage,
                "target hostPath volumeName persistent legacy migrationAvailable",
            );
            if matches!(
                text(&storage["mode"]),
                "host_directory"
                    | "named_volume"
                    | "custom_mount"
                    | "legacy_ephemeral"
                    | "ephemeral"
            ) {
                public["mode"] = storage["mode"].clone();
            }
            row["workspaceStorage"] = public;
        }
        row
    };
    let (color, icon) = if remote {
        ("color", "icon")
    } else {
        ("instanceColor", "instanceIcon")
    };
    let normalized = store::normalize_instance_color(text(&input[color]));
    if !normalized.is_empty() {
        out[color] = normalized.into();
    }
    let normalized = store::normalize_instance_icon(text(&input[icon]));
    if !normalized.is_empty() {
        out[icon] = normalized.into();
    }
    let metadata = &input["launcherCredentials"];
    if metadata["saved"] == true {
        let mut safe = json!({"saved":true,"updatedAt":text(&metadata["updatedAt"])});
        if metadata["needsReentry"] == true {
            safe["needsReentry"] = true.into();
        } else {
            safe["username"] = text(&metadata["username"]).into();
        }
        out["launcherCredentials"] = safe;
    }
    copy_identity(&mut out, input, true);
    Some(out)
}
pub(super) fn public_host(input: &Value) -> Value {
    let settings = host_access::normalize_host_access_settings(input);
    json!({"version":1,"onboardingComplete":settings["onboardingComplete"],"defaults":settings["defaults"],"instances":settings["instances"]})
}

fn runtime(input: &Value) -> Value {
    let mut row = fields(
        input,
        "platform mode distro requiresAdmin requiresRestart setupActionLabel dockerFlavor dockerHost packageManager manualCommand",
    );
    row["state"] = match text(&input["state"]) {
        value @ ("ready"
        | "engine_stopped"
        | "needs_relogin"
        | "needs_group_membership"
        | "not_provisioned"
        | "manual_install"
        | "unsupported") => value,
        _ => "unsupported",
    }
    .into();
    row["action"] = match text(&input["action"]) {
        value @ ("install" | "start" | "manual" | "refresh") => value,
        _ => "",
    }
    .into();
    row["canProvision"] = json!(input["canProvision"] == true);
    row["detail"] = text(&input["detail"]).into();
    if input["manualPackages"]
        .as_array()
        .is_some_and(|a| a.iter().all(Value::is_string))
    {
        row["manualPackages"] = input["manualPackages"].clone();
    }
    if auth::http(text(&input["manualUrl"])).is_some() {
        row["manualUrl"] = input["manualUrl"].clone();
    }
    let valid = |key: &Value| {
        let v = text(key);
        !v.is_empty()
            && v.len() <= 160
            && v.bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"_.:-".contains(&c))
    };
    if valid(&input["selectedRuntimeEndpointId"]) {
        row["selectedRuntimeEndpointId"] = input["selectedRuntimeEndpointId"].clone();
    }
    if let Some(candidates) = input["runtimeCandidates"].as_array() {
        row["runtimeCandidates"]=Value::Array(candidates.iter().take(32).filter_map(|item|{
            if !valid(&item["id"])||!has(item,"provider label"){return None}
            let daemon=clean(&item["daemonId"],128);
            let mut out=json!({"id":item["id"],"label":clean(&item["label"],120),"provider":clean(&item["provider"],64),
                "source":clean(&item["source"],64),"daemonId":(!daemon.is_empty()).then_some(daemon),
                "isSelected":item["isSelected"]==true,"available":item["available"]==true});
            if item["provider"]=="docker_desktop" && item["available"]!=true && item["startable"]==true && item["state"]=="engine_stopped"{
                out["startable"]=true.into();
                out["state"]="engine_stopped".into();
            }
            Some(out)
        }).collect());
    }
    row
}

impl Service {
    pub(super) fn sanitize_state(&self, input: &Value) -> Value {
        let mut out = fields(input, "lastSyncedAt offline uiUrl");
        out["onboarding"] = match text(&input["onboarding"]) {
            value @ ("new" | "local" | "complete") => value.into(),
            _ => Value::Null,
        };
        out["containers"] = Value::Array(
            array(&input["containers"])
                .iter()
                .filter_map(|v| instance(v, false))
                .collect(),
        );
        out["remoteInstances"] = Value::Array(
            array(&input["remoteInstances"])
                .iter()
                .filter_map(|v| instance(v, true))
                .collect(),
        );
        out["versions"] = Value::Array(
            array(&input["versions"])
                .iter()
                .filter_map(version)
                .collect(),
        );
        out["retainedInstances"] = Value::Array(
            array(&input["retainedInstances"])
                .iter()
                .filter(|v| has(v, "containerId containerName versionTag retainedAt"))
                .map(|v| {
                    fields(
                        v,
                        "containerId containerName versionTag retainedAt createdAt sizeBytes",
                    )
                })
                .collect(),
        );
        out["backgroundOperations"]=Value::Array(array(&input["backgroundOperations"]).iter()
            .filter(|v|has(v,"opId containerId") && matches!(text(&v["type"]),"start"|"stop"|"restart"|"delete_instance")
                    && matches!(text(&v["status"]),"queued"|"running"|"failed"|"completed"))
            .map(|v|fields(v,"opId type status containerId message error errorCode uiReady queuedAt startedAt finishedAt")).collect());
        out["cli"] = if self.smoke {
            json!({"installed":false,"status":"idle"})
        } else {
            self.cli_status()
        };
        out["a0Tag"] = self.public_tag(&input["a0Tag"]);
        out["hostAccess"] = public_host(&input["hostAccess"]);
        out["instanceDefaults"] = store::instance_defaults(&input["instanceDefaults"]);
        out["storagePreferences"] =
            store::normalize_storage_preferences(&input["storagePreferences"]);
        out["portPreferences"] = store::saved_ports(&input["portPreferences"]);
        out["retentionPolicy"] = store::retention(&input["retentionPolicy"]);
        if input["runtime"].is_object() {
            out["runtime"] = runtime(&input["runtime"]);
        }
        if input["storage"].is_object() {
            out["storage"] = fields(
                &input["storage"],
                "dockerRootDir freeBytes usedBytes estimateAfterUpdateBytes",
            );
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dashboard_never_exposes_password_records_or_host_identity() {
        let raw = json!({"containerId":"abc","containerName":"test","Env":["secret"],
            "launcherCredentials":{"credentialId":"secret","username":"secret","saved":true,"needsReentry":true,"encryptedPassword":"secret"},
            "labels":{"a0.launcher.role":"managed","unrelated":"secret"}});
        let row = instance(&raw, false).unwrap();
        assert!(row["launcherCredentials"]["needsReentry"] == true);
        assert!(!row.to_string().contains("secret"));
        assert!(
            public_host(&json!({"installationId":"fixture-1234567890"}))
                .get("installationId")
                .is_none()
        );
    }
}
