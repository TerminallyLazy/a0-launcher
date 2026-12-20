//! Assemble the two dashboard views from an endpoint snapshot, profile
//! metadata and cached probes. Passwords never enter either view.
use super::{
    Service,
    dashboard::{array, public_host},
    discovery,
    engine::Engine,
    text,
};
use anyhow::Result;
use serde_json::{Value, json};
use std::collections::HashMap;

pub(super) fn active_name(repo: &str) -> String {
    format!("a0-svc-active__{}", repo.replace('/', "-"))
}

pub(super) fn retained_name(repo: &str, tag: &str) -> String {
    let stamp = chrono::Utc::now().format("%Y%m%dT%H%M%SZ");
    let mut name = String::new();
    for ch in tag.chars().filter(|c| c.is_ascii_graphic() || *c == ' ') {
        if ch.is_ascii_alphanumeric() || "_.-".contains(ch) {
            name.push(ch);
        } else if !name.ends_with('-') {
            name.push('-');
        }
    }
    let slug = name.trim_matches('-');
    format!(
        "a0-svc-retained__{}__{stamp}__{}",
        repo.replace('/', "-"),
        if slug.is_empty() { "unknown" } else { slug }
    )
}

fn retained_instances(repo: &str, containers: &Value) -> Value {
    let mut items: Vec<_> = array(containers)
        .iter()
        .filter_map(|c| super::active::retained(repo, c))
        .collect();
    items.sort_by(|a, b| text(&b["retainedAt"]).cmp(text(&a["retainedAt"])));
    Value::Array(items)
}

pub(super) fn identity(input: &mut Value, profile: &Value, remote: bool) {
    let id = text(&input[if remote { "id" } else { "containerId" }]).to_owned();
    if id.is_empty() {
        return;
    }
    if !remote {
        for (key, property) in [
            ("localInstanceNames", "instanceName"),
            ("localInstanceColors", "instanceColor"),
            ("localInstanceIcons", "instanceIcon"),
        ] {
            let value = &profile[key][&id];
            if !text(value).is_empty() {
                input[property] = value.clone();
            }
        }
    }
    let meta = &profile[if remote {
        "remoteInstanceCredentials"
    } else {
        "localInstanceCredentials"
    }][&id];
    if meta["saved"] == true {
        let mut visible = json!({"saved":true,"updatedAt":text(&meta["updatedAt"])});
        if meta["needsReentry"] == true {
            visible["needsReentry"] = true.into();
        } else {
            visible["username"] = text(&meta["username"]).into();
        }
        input["launcherCredentials"] = visible;
    }
}

fn storage(images: &Value, free: Option<u64>, latest: &Value) -> Value {
    let mut sizes = HashMap::new();
    for image in array(images) {
        let id = text(&image["imageId"]);
        if id.is_empty() {
            continue;
        }
        if let Some(size) = image["sizeBytes"].as_u64().filter(|&n| n > 0) {
            let bytes = sizes.entry(id).or_insert(0u64);
            *bytes = (*bytes).max(size);
        }
    }
    let used = (!sizes.is_empty()).then(|| sizes.values().copied().fold(0u64, u64::saturating_add));
    let estimate = free.and_then(|n| {
        if text(latest).is_empty() {
            None
        } else if array(images).iter().any(|i| i["tag"] == *latest) {
            Some(n)
        } else {
            sizes.values().max().map(|size| n.saturating_sub(*size))
        }
    });
    json!({"dockerRootDir":null,"freeBytes":free,"usedBytes":used,"estimateAfterUpdateBytes":estimate})
}

impl Service {
    async fn inspect_inventory(&self, engine: &Engine, containers: &mut Value) {
        self.load_health().await;
        self.enrich_storage(engine, containers).await;
        self.enrich_git(engine, containers).await;
    }

    // The user may edit the lightweight inventory while a cold catalog refresh
    // is in flight. No cache exists for patch_cached to update in that case.
    // Read the profile last and publish synchronously once this returns.
    async fn apply_profile(&self, containers: &mut Value, force: bool) -> Result<Value> {
        let guard = self.settings_gate.lock().await;
        let mut profile = self.store("readProfile", json!([])).await?;
        let mut remotes = profile["remoteInstances"].take();
        profile["onboarding"] = self
            .store(
                "readOnboarding",
                json!([{"containers":containers,"remoteInstances":remotes}]),
            )
            .await?;
        drop(guard);
        for (list, kind) in [(containers, "local"), (&mut remotes, "remote")] {
            if let Some(rows) = list.as_array_mut() {
                for row in rows {
                    identity(row, &profile, kind == "remote");
                }
            }
            self.enrich_health(list, kind, force);
        }
        profile["remoteInstances"] = remotes;
        Ok(profile)
    }

    async fn derived(&self, force: bool) -> Result<Value> {
        let (env, engine) = self.endpoint(force).await?;
        let runtime = async {
            let mut runtime = self.assess_runtime(&env).await;
            let mut diagnostics = Value::Null;
            if env["dockerAvailable"] != true {
                diagnostics = self.runtime_diagnostics(&env).await;
                if diagnostics["reachable"] == true {
                    runtime = discovery::ready(&env);
                }
            }
            (runtime, diagnostics)
        };
        let dir = self.data.clone();
        let ((runtime, diagnostics), catalog, free) = tokio::join!(
            runtime,
            self.catalog_data(force),
            tokio::task::spawn_blocking(move || fs2::available_space(dir).ok())
        );
        let (images, mut containers) =
            if env["dockerAvailable"] == true || diagnostics["reachable"] == true {
                tokio::try_join!(
                    engine.call("listLocalImages", json!([self.image_repo])),
                    engine.call("listContainers", json!([self.image_repo]))
                )?
            } else {
                (json!([]), json!([]))
            };
        self.inspect_inventory(&engine, &mut containers).await;
        let retained = retained_instances(&self.image_repo, &containers);
        let active = active_name(&self.image_repo);
        let id = array(&containers)
            .iter()
            .find(|c| {
                c["containerName"] == active && text(&c["state"]).eq_ignore_ascii_case("running")
            })
            .and_then(|c| c["containerId"].as_str())
            .unwrap_or("")
            .to_owned();
        let ui = async {
            if id.is_empty() {
                Value::Null
            } else {
                self.active_ui_url(&engine, &id).await
            }
        };
        let (versions, url) = tokio::join!(
            self.build_catalog(&catalog, &images, &mut containers, &retained, force),
            ui
        );
        let versions = versions?;
        let mut profile = self.apply_profile(&mut containers, force).await?;
        let mut state = json!({
            "versions":versions["versions"],"retainedInstances":retained,
            "uiUrl":url,"lastSyncedAt":versions["lastSyncedAt"],"offline":versions["offline"],
            "storage":storage(&images,free.ok().flatten(),&versions["latestReleaseTag"]),
            "runtime":runtime,"runtimeDiagnostics":diagnostics,
        });
        state["containers"] = containers;
        for field in [
            "onboarding",
            "remoteInstances",
            "retentionPolicy",
            "portPreferences",
            "storagePreferences",
            "instanceDefaults",
            "a0Tag",
            "hostAccess",
        ] {
            state[field] = profile[field].take();
        }
        Ok(state)
    }

    pub(super) fn emit_cached(&self) {
        if self.closing.is_cancelled() {
            return;
        }
        let mut state = self.cached.take();
        if state.is_null() {
            return;
        }
        self.enrich_health(&mut state["containers"], "local", false);
        self.enrich_health(&mut state["remoteInstances"], "remote", false);
        state["backgroundOperations"] = self.background_operations();
        let public = self.sanitize_state(&state);
        self.cached.replace(state);
        self.publish("docker-manager:state", public);
    }

    pub(super) async fn refresh_state(&self, force: bool) -> Result<Value> {
        let request = self.refresh_sequence.get().wrapping_add(1);
        self.refresh_sequence.set(request);
        let state = self.derived(force).await?;
        if self.refresh_sequence.get() == request || self.cached.borrow().is_null() {
            self.cached.replace(state);
            self.emit_cached();
        }
        Ok(self.cached.borrow().clone())
    }

    pub(super) async fn get_state(&self) -> Result<Value> {
        if !self.cached.borrow().is_null() {
            return Ok(self.cached.borrow().clone());
        }
        self.refresh_state(false).await
    }

    pub(super) async fn inventory(&self) -> Result<Value> {
        let (env, engine) = self.endpoint(false).await?;
        // Ping can fail independently of Engine API requests, especially
        // through a reverse proxy. Always try the listings as well.
        let listings = async {
            tokio::try_join!(
                engine.call("listLocalImages", json!([])),
                engine.call("listContainers", json!([self.image_repo])),
                engine.call("listVolumes", json!([]))
            )
        };
        let (mut runtime, diagnostics, items) = tokio::join!(
            self.assess_runtime(&env),
            self.runtime_diagnostics(&env),
            listings
        );
        let (mut images, mut containers, volumes) =
            items.unwrap_or_else(|_| (json!([]), json!([]), json!([])));
        if let Some(rows) = images.as_array_mut() {
            for row in rows {
                row["isBackendImage"] = json!(row["imageRepo"] == self.image_repo);
            }
        }
        let available = env["dockerAvailable"] == true
            || diagnostics["reachable"] == true
            || [&images, &containers, &volumes]
                .iter()
                .any(|items| !array(items).is_empty());
        if available && runtime["state"] != "ready" {
            runtime = discovery::ready(&env);
        }
        self.inspect_inventory(&engine, &mut containers).await;
        let profile = self.apply_profile(&mut containers, false).await?;
        let visible=self.sanitize_state(&json!({"containers":containers,"remoteInstances":profile["remoteInstances"],"runtime":runtime,
            "backgroundOperations":self.background_operations(),"a0Tag":profile["a0Tag"],"hostAccess":profile["hostAccess"]}));
        Ok(json!({
            "dockerAvailable":available,"onboarding":profile["onboarding"],"environment":env,"runtime":visible["runtime"],
            "runtimeDiagnostics":diagnostics,"images":images,"volumes":volumes,"containers":visible["containers"],
            "remoteInstances":visible["remoteInstances"],"hostAccess":public_host(&profile["hostAccess"]),
            "a0Tag":visible["a0Tag"],"backgroundOperations":visible["backgroundOperations"]
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn cold_publication_includes_an_edit_submitted_during_discovery() -> Result<()> {
        let root = tempfile::tempdir()?;
        let mut app = Service::fixture(root.path());
        std::rc::Rc::get_mut(&mut app.0).unwrap().smoke = true;

        // Queue the save before publication without relying on scheduler timing.
        // Until the first full refresh, there is no cached snapshot to patch.
        let gate = app.settings_gate.lock().await;
        let input = json!({"name":"Workspace","url":"https://fixture.example.test/"});
        let save = app.settings_action("addRemoteInstance", &input);
        let mut containers = json!([]);
        let publish = app.apply_profile(&mut containers, false);
        tokio::pin!(save, publish);
        assert!(futures_util::poll!(&mut save).is_pending());
        assert!(futures_util::poll!(&mut publish).is_pending());
        drop(gate);
        let (saved, profile) = tokio::join!(save, publish);
        let (saved, profile) = (saved?, profile?);
        assert!(app.cached.borrow().is_null());
        assert_eq!(profile["onboarding"], "complete");
        assert_eq!(profile["remoteInstances"][0]["id"], saved["id"]);
        assert_eq!(profile["remoteInstances"][0]["name"], "Workspace");
        Ok(())
    }

    #[test]
    fn retained_order_and_original_tag() {
        let rows = retained_instances(
            "agent0ai/agent-zero",
            &json!([
                {"containerId":"ab","isBackendImage":true,"containerName":"a0-svc-retained__agent0ai-agent-zero__20250301T224458Z__v0.2"},
                {"containerId":"ab","isBackendImage":true,"containerName":"a0-svc-retained__agent0ai-agent-zero__20260301T224458Z__branch__nightly"},
                {"containerId":"ca","isBackendImage":true,"containerName":"a0-svc-retained__agent0ai-agent-zero__no-date__v0.99"},
                {"containerId":"da","isBackendImage":true,"containerName":"a0-svc-retained__other__20260301T224458Z__v3.0"},
                {"containerName":active_name("agent0ai/agent-zero")}
            ]),
        );
        assert_eq!(array(&rows).len(), 2);
        assert_eq!(rows[0]["versionTag"], "branch__nightly");
        assert_eq!(rows[0]["retainedAt"], "2026-03-01T22:44:58Z");
    }

    #[test]
    fn count_layers_by_id_and_reserve_space_once() {
        let images = json!([{"imageId":"a","sizeBytes":10,"tag":"v1.1"},{"imageId":"a","sizeBytes":12,"tag":"latest"},
            {"imageId":"b","sizeBytes":3}]);
        let stats = storage(&images, Some(20), &json!("v1.2"));
        assert_eq!(stats["usedBytes"], 15);
        assert_eq!(stats["estimateAfterUpdateBytes"], 8);
        assert_eq!(
            storage(&images, Some(20), &json!("v1.1"))["estimateAfterUpdateBytes"],
            20
        );
        assert!(storage(&images, None, &json!("v1.1"))["estimateAfterUpdateBytes"].is_null());
    }

    #[test]
    fn identity_uses_only_credential_metadata() {
        let mut row = json!({"containerId":"ab12"});
        let profile = json!({"localInstanceNames":{"ab12":"Work"},"localInstanceCredentials":{
            "ab12":{"saved":true,"needsReentry":true,"username":"private","password":"private"}}});
        identity(&mut row, &profile, false);
        assert_eq!(row["instanceName"], "Work");
        assert_eq!(row["launcherCredentials"]["needsReentry"], true);
        assert!(!row.to_string().contains("private"));
    }
}
