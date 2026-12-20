//! Trusted settings intents. Keep profile edits local so changing a name or a
//! credential does not rely on GitHub, Docker Hub or a fresh inventory.
use super::{Service, dashboard, error, store, text};
use anyhow::{Result, ensure};
use serde_json::{Value, json};

fn copy_strings(input: &Value, names: &[&str]) -> Value {
    let mut result = json!({});
    for &key in names {
        if let Some(val) = input[key].as_str() {
            result[key] = val.into();
        }
    }
    result
}

fn host_patch(input: &Value) -> Value {
    let mut patch = json!({});
    if let Some(flag) = input["onboardingComplete"].as_bool() {
        patch["onboardingComplete"] = flag.into();
    }
    if input["defaults"].is_object() {
        patch["defaults"] = input["defaults"].clone();
    }
    patch
}

impl Service {
    pub(super) fn patch_cached(&self, update: impl FnOnce(&mut Value)) {
        {
            let mut state = self.cached.borrow_mut();
            if !state.is_object() {
                return;
            }
            update(&mut state);
        }
        // A previously requested inventory may still be holding an older
        // profile snapshot while it waits on remote digest checks.
        self.refresh_sequence
            .set(self.refresh_sequence.get().wrapping_add(1));
        self.emit_cached();
    }

    fn patch_instance(&self, id: &str, remote: bool, patch: &Value) {
        let (field, key) = if remote {
            ("remoteInstances", "id")
        } else {
            ("containers", "containerId")
        };
        self.patch_cached(|state| {
            if let Some(records) = state[field].as_array_mut()
                && let Some(item) = records.iter_mut().find(|item| item[key] == id)
                && let (Some(dst), Some(src)) = (item.as_object_mut(), patch.as_object())
            {
                dst.extend(src.clone());
            }
        });
    }

    fn restart_gateways(&self) {
        for tab in self.open_tabs() {
            self.start_gateway(text(&tab["id"]), true);
        }
    }

    // A dashboard form can outlive its card. Resolve a new binding from the
    // same source as credential changes, even before the first full refresh.
    pub(super) async fn require_instance(&self, kind: &str, id: &str) -> Result<Value> {
        match kind {
            "remote" => self.remote_instance(id).await,
            "local" => self.require_local(id).await,
            _ => Err(error("INSTANCE_NOT_FOUND", "Instance not found.")),
        }
    }

    async fn valid_tag_target(&self, tag: &Value) -> Result<bool> {
        let key = text(&tag["instanceKey"]);
        let Some((kind, id)) = key.split_once(':') else {
            return Ok(key.is_empty());
        };
        // Editing unrelated preferences must still work while Docker is offline.
        let current = self.store("readA0TagSettings", json!([])).await?;
        Ok(current["instanceKey"] == key || self.require_instance(kind, id).await.is_ok())
    }

    async fn preferences(&self, action: &str, body: &Value) -> Result<Value> {
        if !matches!(
            action,
            "setInstanceDefaults" | "setHostAccessSettings" | "beginLocalSetup"
        ) {
            self.require_idle()?;
        }
        let (field, method, input) = match action {
            "setRetentionPolicy" => {
                let count = &body["keepCount"];
                ensure!(
                    count
                        .as_f64()
                        .or_else(|| text(count).trim().parse().ok())
                        .is_some_and(f64::is_finite),
                    error("INVALID_RETENTION_POLICY", "Invalid retention policy.")
                );
                (
                    "retentionPolicy",
                    "writeRetentionPolicy",
                    store::retention(body),
                )
            }
            "setPortPreferences" => ("portPreferences", "writePortPreferences", body.clone()),
            "setStoragePreferences" => (
                "storagePreferences",
                "writeStoragePreferences",
                body.clone(),
            ),
            "setInstanceDefaults" => ("instanceDefaults", "writeInstanceDefaults", body.clone()),
            "setHostAccessSettings" => ("hostAccess", "writeHostAccessSettings", host_patch(body)),
            "beginLocalSetup" => ("onboarding", "writeOnboarding", "local".into()),
            "setSettings" => {
                let mut update = json!({"portPreferences":body["portPreferences"],"storagePreferences":body["storagePreferences"],
                    "instanceDefaults":body["instanceDefaults"],"hostAccess":host_patch(&body["hostAccess"])});
                let tag = store::normalize_a0_tag_settings(&body["a0Tag"]);
                let valid_target = self.valid_tag_target(&tag).await?;
                if valid_target && body.get("a0Tag").is_some() {
                    update["a0Tag"] = tag;
                }
                let mut saved = self.store("writeSettings", json!([update])).await?;
                if !valid_target {
                    saved["saved"]["a0Tag"] = false.into();
                }
                self.patch_cached(|state| {
                    for key in [
                        "portPreferences",
                        "storagePreferences",
                        "instanceDefaults",
                        "hostAccess",
                        "a0Tag",
                    ] {
                        state[key] = saved[key].clone();
                    }
                });
                self.restart_gateways();
                self.sync_tag(&saved["a0Tag"]).await;
                saved["hostAccess"] = dashboard::public_host(&saved["hostAccess"]);
                saved["a0Tag"] = self.public_tag(&saved["a0Tag"]);
                return Ok(saved);
            }
            _ => return Err(error("INVALID_INPUT", "Unknown settings action.")),
        };
        let value = self.store(method, json!([input])).await?;
        self.patch_cached(|state| state[field] = value.clone());
        match action {
            "setHostAccessSettings" => {
                self.restart_gateways();
                Ok(dashboard::public_host(&value))
            }
            "beginLocalSetup" => Ok(json!({"onboarding":value})),
            _ => Ok(value),
        }
    }

    // Called under the settings gate only for a confirmed, permanent removal.
    pub(super) async fn forget_instance_state(&self, kind: &str, id: &str) {
        let key = format!("{kind}:{id}");
        self.close_instance(kind, id);
        // A failed first launch may have queued setup before a tab existed.
        self.stop_gateway(&key, "instance_deleted");
        self.invalidate_health(&key);
        self.patch_cached(|state| {
            store::remove_instance_access(state, kind, id);
            let mut remove = |list: &str, field: &str| {
                if let Some(rows) = state.get_mut(list).and_then(Value::as_array_mut) {
                    rows.retain(|row| row[field] != id);
                }
            };
            if kind == "remote" {
                remove("remoteInstances", "id");
            } else {
                remove("containers", "containerId");
                remove("retainedInstances", "containerId");
            }
        });
        self.forget_tag_target(&key).await;
    }

    async fn edit_remote(&self, action: &str, body: &Value) -> Result<Value> {
        let id = text(&body["id"]).trim();
        if action == "deleteRemoteInstance" {
            let result = self.store("deleteRemoteInstance", json!([id])).await?;
            self.forget_instance_state("remote", id).await;
            return Ok(result);
        }
        let previous = if action == "addRemoteInstance" {
            Value::Null
        } else {
            self.remote_instance(id).await?
        };
        let mut input = match action {
            "addRemoteInstance" => json!({"name":text(&body["name"]),"url":text(&body["url"]),
                "allowUntrustedCertificate":body["allowUntrustedCertificate"]==true}),
            "renameRemoteInstance" => json!({"name":text(&body["name"])}),
            "setRemoteInstanceAppearance" => copy_strings(body, &["color", "icon"]),
            "updateRemoteInstance" => {
                let mut update = copy_strings(body, &["name", "url"]);
                if let Some(flag) = body["allowUntrustedCertificate"].as_bool() {
                    update["allowUntrustedCertificate"] = flag.into();
                }
                update
            }
            _ => return Err(error("INVALID_INPUT", "Unknown remote Instance action.")),
        };
        if previous.is_object() {
            input["id"] = previous["id"].clone();
            if input.get("url").is_none() {
                input["url"] = previous["url"].clone();
            }
        }
        let mut saved = self.store("writeRemoteInstance", json!([input])).await?;
        let id = text(&saved["id"]).to_owned();
        let changed = previous.is_object() && previous["url"] != saved["url"];
        let origin_changed =
            changed && !super::auth::same(text(&previous["url"]), text(&saved["url"]));
        if changed {
            self.close_instance("remote", &id);
        }
        if changed || previous["allowUntrustedCertificate"] != saved["allowUntrustedCertificate"] {
            self.invalidate_health(&format!("remote:{id}"));
        }
        if action == "setRemoteInstanceAppearance" {
            self.update_appearance("remote", &id, &saved);
        }
        let meta = self
            .store("readRemoteInstanceCredentialsMetadata", json!([]))
            .await?;
        if meta[&id]["saved"] == true {
            saved["launcherCredentials"] = meta[&id].clone();
        }
        self.patch_cached(|state| {
            state["onboarding"] = "complete".into();
            if origin_changed {
                store::pause_remote_access(state, &id);
            }
            if let Some(list) = state["remoteInstances"].as_array_mut() {
                if let Some(item) = list.iter_mut().find(|r| r["id"] == id) {
                    *item = saved.clone();
                } else {
                    list.push(saved.clone());
                }
            }
        });
        dashboard::instance(&saved, true)
            .ok_or_else(|| error("INVALID_REMOTE_INSTANCE", "Invalid remote Instance."))
    }

    async fn credentials_action(&self, action: &str, body: &Value) -> Result<Value> {
        let remote = action.contains("Remote");
        let id = text(&body[if remote { "id" } else { "containerId" }]).trim();
        let instance = self
            .require_instance(if remote { "remote" } else { "local" }, id)
            .await?;
        if action.starts_with("clear") {
            let method = if remote {
                "deleteRemoteInstanceCredentials"
            } else {
                "deleteLocalInstanceCredentials"
            };
            self.store(method, json!([id])).await?;
            self.patch_instance(id, remote, &json!({"launcherCredentials":null}));
            return Ok(if remote {
                json!({"instanceId":id,"cleared":true})
            } else {
                json!({"containerId":id,"cleared":true})
            });
        }
        let login = body
            .get("loginTab")
            .map(|binding| {
                let address = text(&instance[if remote { "url" } else { "uiUrl" }]);
                self.check_login_tab(binding, remote, id, address)
            })
            .transpose()?;
        let method = if remote {
            "writeRemoteInstanceCredentials"
        } else {
            "writeLocalInstanceCredentials"
        };
        let fields = body
            .get("credentials")
            .filter(|v| v.is_object())
            .unwrap_or(body);
        let meta = self
            .store(
                method,
                json!([id, copy_strings(fields, &["username", "password"])]),
            )
            .await?;
        self.patch_instance(id, remote, &json!({"launcherCredentials":meta}));
        if let Some((tab, generation)) = login {
            self.retry_saved_login(&tab, generation);
        }
        Ok(meta)
    }

    pub(super) async fn settings_action(&self, action: &str, body: &Value) -> Result<Value> {
        ensure!(
            body.is_object() || action == "beginLocalSetup",
            error("INVALID_INPUT", "Invalid request.")
        );
        let _gate = self.settings_gate.lock().await;
        if action.ends_with("Credentials") {
            return self.credentials_action(action, body).await;
        }
        if action.contains("RemoteInstance") {
            return self.edit_remote(action, body).await;
        }
        let id = text(&body["containerId"]).trim();
        match action {
            "renameLocalInstance" => {
                self.require_local(id).await?;
                let saved = self
                    .store("writeLocalInstanceName", json!([id, body["name"]]))
                    .await?;
                let result = json!({"containerId":id,"instanceName":saved["name"]});
                self.patch_instance(id, false, &result);
                Ok(result)
            }
            "setLocalInstanceAppearance" => {
                self.require_local(id).await?;
                let saved = self
                    .store(
                        "writeLocalInstanceAppearance",
                        json!([id, copy_strings(body, &["color", "icon"])]),
                    )
                    .await?;
                self.patch_instance(
                    id,
                    false,
                    &json!({"instanceColor":saved["color"],"instanceIcon":saved["icon"]}),
                );
                self.update_appearance("local", id, &saved);
                Ok(saved)
            }
            _ => self.preferences(action, body).await,
        }
    }
}
