/*! Apply successful profile edits without rediscovering Docker or reloading
the release catalog. The worker serializes profile changes and publishes a
sanitized state when it has a cache. Replies also work during startup or
when a full inventory couldn't be built. Never copy a request into UI state. */
use super::*;
use crate::service;

pub(super) fn stale(data: &Value, started_at: i64) -> bool {
    chrono::DateTime::parse_from_rfc3339(txt(&data["lastSyncedAt"]))
        .map_or(true, |t| t.timestamp_millis() < started_at)
}

pub(super) fn request(
    s: &mut State,
    action: &str,
    body: Value,
    reply: impl FnOnce(&mut State, Result<Value, String>, bool) + 'static,
) {
    let name = action.to_owned();
    // Deletion only returns a flag. Carry its exact public target through
    // the callback, without retaining request bodies containing passwords.
    let deleted = (action == "deleteRemoteInstance").then(|| body["id"].clone());
    call_value(s, action, body, move |s, r| {
        let result = r.and_then(resolved);
        let applied = result.as_ref().is_ok_and(|value| {
            if let Some(id) = deleted {
                reconcile(s, &name, &json!({"id":id,"deleted":value["deleted"]}))
            } else {
                reconcile(s, &name, value)
            }
        });
        if applied {
            s.ui.snapshot_revision = s.ui.snapshot_revision.wrapping_add(1);
        }
        reply(s, result, applied);
    });
}

fn credentials(meta: &Value) -> Value {
    if meta["saved"] != true {
        return Value::Null;
    }
    let mut safe = json!({"saved":true,"updatedAt":txt(&meta["updatedAt"])});
    if meta["needsReentry"] == true {
        safe["needsReentry"] = true.into();
    } else {
        safe["username"] = txt(&meta["username"]).into();
    }
    safe
}

fn instance<'a>(data: &'a mut Value, remote: bool, id: &str) -> Option<&'a mut Value> {
    if id.is_empty() {
        return None;
    }
    let (field, key) = if remote {
        ("remoteInstances", "id")
    } else {
        ("containers", "containerId")
    };
    data[field]
        .as_array_mut()?
        .iter_mut()
        .find(|row| row[key] == id)
}

// A full saved record intentionally omits cleared fields. Keep observations
// for the same endpoint, never carry a grant across a change of origin.
fn remote_record(data: &mut Value, reply: &Value) -> bool {
    let id = txt(&reply["id"]);
    let address = txt(&reply["url"]);
    let Some(mut saved) = service::public_instance(reply, true) else {
        return false;
    };
    saved["allowUntrustedCertificate"] = (reply["allowUntrustedCertificate"] == true).into();
    if let Some(existing) = instance(data, true, id) {
        let old_address = txt(&existing["url"]);
        let moved = !service::same_origin(old_address, address);
        if old_address == address {
            if (existing["allowUntrustedCertificate"] == true)
                == (saved["allowUntrustedCertificate"] == true)
                && existing["health"].is_object()
            {
                saved["health"] = existing["health"].clone();
            }
            for key in [
                "runtimeTag",
                "runtimeVersion",
                "runtimeBranch",
                "runtimeCommit",
                "runtimeShortCommit",
                "runtimeSource",
            ] {
                if let Some(value) = existing.get(key) {
                    saved[key] = value.clone()
                }
            }
        }
        *existing = saved;
        if moved {
            service::pause_remote_access(data, id);
        }
    } else {
        if data["remoteInstances"].is_null() {
            data["remoteInstances"] = json!([])
        }
        let Some(rows) = data["remoteInstances"].as_array_mut() else {
            return false;
        };
        rows.push(saved);
    }
    data["onboarding"] = "complete".into();
    true
}

pub(super) fn reconcile(s: &mut State, action: &str, reply: &Value) -> bool {
    let data = &mut s.ui.data;
    if !data.is_object() || !reply.is_object() || reply["code"].is_string() {
        return false;
    }
    match action {
        "setSettings" if reply["saved"].is_object() => {
            for key in [
                "portPreferences",
                "storagePreferences",
                "instanceDefaults",
                "hostAccess",
                "a0Tag",
            ] {
                if reply["saved"][key] == true && reply[key].is_object() {
                    data[key] = reply[key].clone()
                }
            }
        }
        "setPortPreferences" => data["portPreferences"] = reply.clone(),
        "setStoragePreferences" => data["storagePreferences"] = reply.clone(),
        "setInstanceDefaults" => data["instanceDefaults"] = reply.clone(),
        "setHostAccessSettings" => data["hostAccess"] = reply.clone(),
        "setRetentionPolicy" => data["retentionPolicy"] = reply.clone(),
        "beginLocalSetup" if matches!(txt(&reply["onboarding"]), "local" | "complete") => {
            if data["onboarding"] != "complete" {
                data["onboarding"] = reply["onboarding"].clone()
            }
        }
        "addRemoteInstance"
        | "renameRemoteInstance"
        | "updateRemoteInstance"
        | "setRemoteInstanceAppearance" => {
            if !remote_record(data, reply) {
                return false;
            }
        }
        "deleteRemoteInstance" if reply["deleted"] == true && !txt(&reply["id"]).is_empty() => {
            if let Some(rows) = data["remoteInstances"].as_array_mut() {
                rows.retain(|v| v["id"] != reply["id"])
            }
        }
        "renameLocalInstance" | "setLocalInstanceAppearance" => {
            let Some(item) = instance(data, false, txt(&reply["containerId"])) else {
                return false;
            };
            if action == "renameLocalInstance" {
                item["instanceName"] = reply["instanceName"].clone();
            } else {
                item["instanceColor"] = reply["color"].clone();
                item["instanceIcon"] = reply["icon"].clone();
            }
        }
        "setRemoteInstanceCredentials"
        | "clearRemoteInstanceCredentials"
        | "setLocalInstanceCredentials"
        | "clearLocalInstanceCredentials" => {
            let remote = action.contains("Remote");
            let id = txt(&reply[if remote { "instanceId" } else { "containerId" }]);
            let Some(row) = instance(data, remote, id) else {
                return false;
            };
            row["launcherCredentials"] = if action.starts_with("clear") && reply["cleared"] == true
            {
                Value::Null
            } else if action.starts_with("set") && reply["saved"] == true {
                credentials(reply)
            } else {
                return false;
            };
        }
        "setInstanceHostAccess" => {
            let key = txt(&reply["key"]);
            let Some((kind, id)) = key.split_once(':') else {
                return false;
            };
            if id.is_empty()
                || !matches!(kind, "local" | "remote")
                || !reply["configured"].is_boolean()
            {
                return false;
            }
            data["hostAccess"]["instances"][key] = crate::service::normalize_host_access_instance(
                reply,
                kind,
                &data["hostAccess"]["defaults"],
            );
        }
        _ => return false,
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> State {
        let mut s = State::default();
        s.ui.data = json!({
            "onboarding":"new",
            "containers":[{"containerId":"demo","instanceName":"Local","state":"running"}],
            "remoteInstances":[{"id":"demo","name":"Remote","url":"https://old.example/","allowUntrustedCertificate":true,
                "color":"blue","icon":"terminal","runtimeTag":"v1.2","health":{"status":"online"}}],
            "hostAccess":{"instances":{"remote:demo":{"configured":true,"masterEnabled":true,"folder":"Project"}}}
        });
        s
    }

    #[test]
    fn only_full_records_reset_omitted_remote_choices() {
        let mut s = fixture();
        assert!(reconcile(
            &mut s,
            "setRemoteInstanceCredentials",
            &json!({"instanceId":"demo","username":"alice","saved":true,"password":"discard"})
        ));
        let remote = &s.ui.data["remoteInstances"][0];
        assert_eq!(remote["allowUntrustedCertificate"], true);
        assert_eq!(remote["launcherCredentials"]["username"], "alice");
        assert!(remote["launcherCredentials"].get("password").is_none());
        assert_eq!(remote["health"]["status"], "online");
        assert!(reconcile(
            &mut s,
            "clearRemoteInstanceCredentials",
            &json!({"instanceId":"demo","cleared":true})
        ));
        assert!(s.ui.data["remoteInstances"][0]["launcherCredentials"].is_null());
        assert_eq!(
            s.ui.data["remoteInstances"][0]["allowUntrustedCertificate"],
            true
        );

        let save = json!({"id":"demo","url":"https://old.example/","name":"Edited"});
        assert!(reconcile(&mut s, "updateRemoteInstance", &save));
        let remote = &s.ui.data["remoteInstances"][0];
        assert_eq!(remote["allowUntrustedCertificate"], false);
        assert!(remote["icon"].is_null() && remote["color"].is_null());
        assert!(remote["health"].is_null());
        assert_eq!(remote["runtimeTag"], "v1.2");
        assert_eq!(s.ui.data["onboarding"], "complete");
        assert!(reconcile(
            &mut s,
            "beginLocalSetup",
            &json!({"onboarding":"local"})
        ));
        assert_eq!(s.ui.data["onboarding"], "complete");
    }

    #[test]
    fn change_of_origin_preserves_the_folder_and_requires_explicit_consent() {
        let mut s = fixture();
        let saved = json!({"id":"demo","url":"https://new.example/","name":"Moved",
            "launcherCredentials":{"saved":true,"username":"hidden","needsReentry":true}});
        assert!(reconcile(&mut s, "updateRemoteInstance", &saved));
        let remote = &s.ui.data["remoteInstances"][0];
        assert_eq!(remote["launcherCredentials"]["needsReentry"], true);
        assert!(remote["launcherCredentials"].get("username").is_none());
        assert!(remote["runtimeTag"].is_null() && remote["health"].is_null());
        let host = &s.ui.data["hostAccess"]["instances"]["remote:demo"];
        assert_eq!(host["configured"], false);
        assert_eq!(host["masterEnabled"], false);
        assert_eq!(host["folder"], "Project");
        let allowed = json!({"key":"remote:demo","configured":true,"masterEnabled":true,
            "folder":"Project","scopes":{"computer_use":false}});
        assert!(reconcile(&mut s, "setInstanceHostAccess", &allowed));
        let host = &s.ui.data["hostAccess"]["instances"]["remote:demo"];
        assert_eq!(host["configured"], true);
        assert_eq!(host["scopes"]["computer_use"], false);
        assert!(host.get("key").is_none());
    }

    #[test]
    fn partial_settings_local_and_remote_edits_stay_scoped() {
        let mut s = fixture();
        s.ui.data["portPreferences"] = json!({"mode":"existing"});
        let response = json!({"saved":{"portPreferences":false,"instanceDefaults":true,"a0Tag":true},
            "portPreferences":{"mode":"rejected"},"instanceDefaults":{"name":"sample"},
            "a0Tag":{"config":{"enabled":true},"status":"waiting"}});
        assert!(reconcile(&mut s, "setSettings", &response));
        assert_eq!(s.ui.data["portPreferences"]["mode"], "existing");
        assert_eq!(s.ui.data["instanceDefaults"]["name"], "sample");
        assert_eq!(s.ui.data["a0Tag"]["status"], "waiting");
        assert!(reconcile(
            &mut s,
            "setLocalInstanceAppearance",
            &json!({"containerId":"demo","color":"red","icon":"code"})
        ));
        assert!(reconcile(
            &mut s,
            "renameLocalInstance",
            &json!({"containerId":"demo","instanceName":"Work"})
        ));
        assert_eq!(s.ui.data["containers"][0]["instanceName"], "Work");
        assert_eq!(s.ui.data["containers"][0]["instanceColor"], "red");
        assert_eq!(s.ui.data["remoteInstances"][0]["color"], "blue");
        assert!(reconcile(
            &mut s,
            "deleteRemoteInstance",
            &json!({"id":"demo","deleted":true})
        ));
        assert_eq!(s.ui.data["remoteInstances"], json!([]));
        assert_eq!(s.ui.data["containers"][0]["state"], "running");
        assert!(!reconcile(
            &mut s,
            "setRemoteInstanceCredentials",
            &json!({"instanceId":"demo","saved":true})
        ));
        assert!(!reconcile(
            &mut s,
            "deleteLocalInstance",
            &json!({"opId":"op1"})
        ));
    }

    #[test]
    fn startup_network_check_requires_missing_invalid_or_previous_sync() {
        let saved = json!({"lastSyncedAt":"2026-01-01T00:00:00.500Z"});
        let start = 1_767_225_600_500;
        assert!(stale(&Value::Null, start));
        assert!(stale(&json!({"lastSyncedAt":"invalid"}), start));
        assert!(stale(&saved, start + 1));
        assert!(!stale(&saved, start));
        assert!(!stale(&saved, start - 1));
    }
}
