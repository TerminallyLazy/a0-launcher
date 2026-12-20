//! Actions for existing Instances. Authenticate the full id against the
//! selected engine immediately before work, including after time in a queue.
use super::{
    Operation, Service, container_id, dashboard::array, engine::Engine, error, now, text, workspace,
};
use anyhow::{Result, ensure};
use serde_json::{Value, json};

fn log_event(input: &Value) -> Value {
    let line: String = text(&input["line"])
        .chars()
        .filter(|c| matches!(c, '\t' | '\r' | '\n') || (*c >= ' ' && *c != '\u{7f}'))
        .take(12_000)
        .collect();
    json!({"line":line,"stream":if input["stream"]=="stderr"{"stderr"}else{"stdout"},"partial":input["partial"]==true})
}

impl Service {
    async fn logs(&self, id: &str, options: &Value) -> Result<Value> {
        let (engine, target) = self.local_target(id).await?;
        let limit = &options["maxLines"];
        let max = limit
            .as_f64()
            .or_else(|| text(limit).trim().parse().ok())
            .filter(|n| n.is_finite())
            .unwrap_or(400.)
            .floor()
            .clamp(1., 1500.) as u32;
        let fetched = engine
            .call(
                "readContainerLogs",
                json!([id,{"maxLines":max,"timestamps":true,"includeStderr":true}]),
            )
            .await?;
        let name = text(&target["containerName"]);
        let display = [text(&target["instanceName"]), name]
            .into_iter()
            .find(|v| !v.is_empty())
            .unwrap_or(&id[..id.len().min(12)]);
        let events: Vec<_> = array(&fetched["lines"]).iter().map(log_event).collect();
        Ok(
            json!({"containerId":id,"containerName":name,"instanceName":display,"fetchedAt":now(),
            "maxLines":max,"aborted":fetched["aborted"]==true,"lines":events}),
        )
    }
    async fn open_storage(&self, id: &str) -> Result<Value> {
        let (engine, _) = self.local_target(id).await?;
        let inspect = engine.call("inspectContainer", json!([id])).await?;
        let path = workspace::host_path(&inspect)
            .filter(|v| v.is_absolute())
            .ok_or_else(|| {
                error(
                    "WORKSPACE_FOLDER_UNAVAILABLE",
                    "This Instance does not expose a host storage folder.",
                )
            })?;
        let info = tokio::fs::metadata(&path).await.map_err(|_| {
            error(
                "WORKSPACE_FOLDER_NOT_FOUND",
                "Storage folder was not found.",
            )
        })?;
        ensure!(
            info.is_dir(),
            error("INVALID_INPUT", "Storage folder is not a directory.")
        );
        ensure!(self.native("openPath", json!({"path":path})).await? == true);
        Ok(json!({"opened":true}))
    }

    pub(super) async fn forget_local(&self, id: &str) {
        let _gate = self.settings_gate.lock().await;
        if self
            .store("deleteLocalInstanceAccess", json!([id]))
            .await
            .is_err()
        {
            eprintln!("Unable to clear access settings for a deleted local Instance.");
        }
        self.forget_instance_state("local", id).await;
        for action in [
            "deleteLocalInstanceName",
            "deleteLocalInstanceAppearance",
            "deleteLocalInstanceCredentials",
        ] {
            let _ = self.store(action, json!([id])).await;
        }
    }
    async fn delete_local(&self, engine: &Engine, row: &Value, remove: bool) -> Result<()> {
        let id = container_id(text(&row["containerId"]))?;
        let inspect = if remove {
            Some(engine.call("inspectContainer", json!([id])).await?)
        } else {
            None
        };
        engine
            .call("deleteContainer", json!([id,{"force":true}]))
            .await?;
        self.forget_local(id).await;
        // The cleanup container needs this image even when the deleted
        // Instance was the last reference to a migration snapshot.
        let cleanup = if let Some(inspect) = inspect {
            self.remove_storage(engine, &inspect).await.map_err(|_| {
                error(
                    "INSTANCE_DELETED_STORAGE_REMAINS",
                    "Instance deleted, but its /a0/usr folder could not be removed.",
                )
            })
        } else {
            Ok(())
        };
        let image = text(&row["labels"]["a0.launcher.cloneImageRef"]);
        if let Some(tag) = image.strip_prefix("a0-launcher-clone:")
            && !tag.is_empty()
            && tag
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"_-.".contains(&c))
        {
            let _ = engine
                .call("removeLocalImage", json!([image,{"force":false}]))
                .await;
        }
        cleanup
    }

    pub(super) fn end_local_session(&self, row: &Value) {
        self.close_instance("local", text(&row["containerId"]));
        // Earlier Open UI calls used the active URL as the tab key.
        if let Some(url) = row["uiUrl"].as_str().filter(|url| !url.is_empty()) {
            self.close_instance("local", url);
        }
    }

    pub(super) async fn stop_local(&self, engine: &Engine, row: &Value) -> Result<()> {
        let id = container_id(text(&row["containerId"]))?;
        if text(&row["state"]).eq_ignore_ascii_case("running")
            && let Err(e) = engine.call("stopContainer", json!([id,{"t":10}])).await
            && super::engine::status(&e) != Some(304)
        {
            return Err(e);
        }
        self.end_local_session(row);
        Ok(())
    }

    async fn change_local(&self, kind: &str, id: &str, remove: bool, op: &Operation) -> Result<()> {
        let (engine, row) = self.local_target(id).await?;
        let running = text(&row["state"]).eq_ignore_ascii_case("running");
        match kind {
            "delete_instance" => return self.delete_local(&engine, &row, remove).await,
            "stop" => return self.stop_local(&engine, &row).await,
            "restart" => {
                engine.call("restartContainer", json!([id,{"t":0}])).await?;
            }
            "start" if !running => {
                engine.call("startContainer", json!([id])).await?;
            }
            _ => {}
        }
        if op.cancel.is_cancelled() {
            return Ok(());
        }
        op.progress(json!({"message":"Waiting for UI","uiReady":false}));
        let result = self.wait_for_ui(&engine, id, 300_000, &op.cancel).await;
        // Stop intentionally interrupts a pending readiness probe.
        if op.cancel.is_cancelled() {
            return Ok(());
        }
        result?;
        op.progress(json!({"message":"UI ready","uiReady":true}));
        Ok(())
    }

    pub(super) async fn local_action(&self, action: &str, body: &Value) -> Result<Value> {
        match action {
            "pruneVolumes" => {
                let result = self.engine().await?.call("pruneVolumes", json!([])).await?;
                return Ok(json!({"pruned":true,"result":result}));
            }
            "removeVolume" => {
                let name = text(&body["volumeName"]).trim();
                ensure!(
                    !name.is_empty()
                        && !matches!(name, "." | "..")
                        && !name.contains(['/', '\\', '\0']),
                    error("INVALID_VOLUME_NAME", "Invalid volume name.")
                );
                self.engine()
                    .await?
                    .call("removeVolume", json!([name]))
                    .await?;
                return Ok(json!({"removed":true}));
            }
            _ => {}
        }
        let id = container_id(text(&body["containerId"]))?;
        let (kind, message) = match action {
            "getLocalInstanceLogs" => return self.logs(id, body).await,
            "openLocalInstanceStorageFolder" => return self.open_storage(id).await,
            "startLocalInstance" => ("start", "Starting"),
            "restartLocalInstance" => ("restart", "Restarting"),
            "stopLocalInstance" => ("stop", "Stopping"),
            "deleteLocalInstance" => ("delete_instance", "Deleting"),
            _ => return Err(error("INVALID_INPUT", "Unknown Instance action.")),
        };
        let target = id.to_owned();
        let remove = body["removeStorage"] == true;
        self.enqueue_instance(kind, id, message, move |app, op| async move {
            app.change_local(kind, &target, remove, &op).await
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn log_output_is_bounded_and_preserves_stderr() {
        let input = json!({"stream":"stderr","line":format!("A\0B\tC\u{7f}{}","x".repeat(13_000)),
            "partial":true,"other":"untrusted"});
        let event = log_event(&input);
        assert_eq!(event["stream"], "stderr");
        assert_eq!(event["partial"], true);
        assert!(text(&event["line"]).starts_with("AB\tC"));
        assert_eq!(text(&event["line"]).len(), 12_000);
        assert!(event.get("other").is_none());
    }

    #[tokio::test]
    async fn confirmed_stop_ends_only_the_stopped_instances_session() {
        use crate::service::engine::tests::{fixture, reply};
        tokio::task::LocalSet::new()
            .run_until(async {
                let profile = tempfile::tempdir().unwrap();
                let app = Service::fixture(profile.path());
                let path = profile.path().join("docker_manager/state.json");
                let settings = json!({
                    "hostAccess":{"installationId":"test","instances":{"local:ab":{"configured":false,"masterEnabled":false}}},
                    "a0Tag":{"enabled":true,"instanceKey":"local:ab","defaultProfile":"test"}
                });
                app.store("writeJson", json!([path,settings])).await.unwrap();
                app.fixture_tab("one", "local:ab");
                app.fixture_tab("two", "local:cd");
                app.start_gateway("one", false);
                assert_ne!(app.gateway_epoch("local:ab"), 0);
                let (engine, server) = fixture().await;
                let row = json!({"containerId":"ab","state":"running"});
                for status in [500, 204] {
                    let (result, _) = tokio::join!(
                        app.stop_local(&engine, &row),
                        reply(&server, "POST /containers/ab/stop?t=10", status, b"")
                    );
                    assert_eq!(result.is_ok(), status == 204);
                    assert_eq!(app.tab("one").is_null(), status == 204);
                    assert_eq!(app.gateway_epoch("local:ab") == 0, status == 204);
                    assert_eq!(app.tab("two")["containerId"], "cd");
                }
                assert_eq!(app.store("readJson", json!([path,null])).await.unwrap(), settings);
            })
            .await;
    }

    #[tokio::test]
    async fn only_confirmed_deletion_forgets_the_exact_local_grant_and_tag() -> Result<()> {
        use crate::service::engine::tests::{fixture, reply};
        tokio::task::LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir()?;
                let app = Service::fixture(root.path());
                let path = root.path().join("docker_manager/state.json");
                let original = json!({
                    "onboarding":"complete",
                    "hostAccess":{"installationId":"fixture","defaults":{"future":true},"instances":{
                        "local:ab":{"configured":true,"masterEnabled":false},
                        "local:abc":{"configured":true,"future":"kept"},
                        "remote:ab":{"configured":true}
                    }},
                    "a0Tag":{"enabled":true,"instanceKey":"local:ab","defaultProfile":"test","future":1}
                });
                app.store("writeJson", json!([path, original])).await?;
                let row = json!({"containerId":"ab"});
                *app.cached.borrow_mut() = original.clone();
                app.cached.borrow_mut()["containers"] = json!([row,{"containerId":"abc"}]);
                app.cached.borrow_mut()["retainedInstances"] = json!([row]);
                app.sync_tag(&original["a0Tag"]).await;
                let (engine, server) = fixture().await;
                for status in [500, 204] {
                    let (result, _) = tokio::join!(
                        app.delete_local(&engine, &row, false),
                        reply(&server, "DELETE /containers/ab?force=true", status, b"")
                    );
                    let saved = app.store("readJson", json!([path, null])).await?;
                    let cached = app.cached.borrow();
                    let tag = app.public_tag(&cached["a0Tag"]);
                    if status == 500 {
                        assert!(result.is_err());
                        assert_eq!(saved, original);
                        assert_eq!(cached["containers"][0], row);
                        assert_eq!(cached["retainedInstances"][0], row);
                        assert_ne!(tag["status"], "disabled");
                    } else {
                        result?;
                        let mut expected = original.clone();
                        expected["hostAccess"]["instances"].as_object_mut().unwrap().shift_remove("local:ab");
                        expected["a0Tag"] = json!({"enabled":false,"instanceKey":"","defaultProfile":"","future":1});
                        expected["updatedAt"] = saved["updatedAt"].clone();
                        assert_eq!(saved, expected);
                        assert_eq!(cached["containers"], json!([{"containerId":"abc"}]));
                        assert_eq!(cached["retainedInstances"], json!([]));
                        assert_eq!(tag["status"], "disabled");
                    }
                    assert_eq!(cached["hostAccess"], saved["hostAccess"]);
                    assert_eq!(cached["a0Tag"], saved["a0Tag"]);
                }
                Ok(())
            })
            .await
    }

    #[tokio::test]
    async fn migrated_image_outlives_workspace_cleanup_including_failures() {
        use crate::service::{
            code,
            engine::tests::{fixture, reply},
        };
        tokio::task::LocalSet::new().run_until(async {
            for exit_code in [0, 7] {
                let profile = tempfile::tempdir().unwrap();
                let app = Service::fixture(profile.path());
                let workspace = profile.path().join("data");
                std::fs::create_dir(&workspace).unwrap();
                let (engine, server) = fixture().await;
                let row = json!({"containerId":"a1", "labels":{"a0.launcher.cloneImageRef":"a0-launcher-clone:clone-test"}});
                let inspect = json!({"Image":"sha256:local","Mounts":[{"Destination":"/a0/usr","Type":"bind","Source":workspace}]});
                let serve = async {
                    reply(&server, "GET /containers/a1/json", 200, inspect.to_string().as_bytes()).await;
                    reply(&server, "DELETE /containers/a1?force=true", 204, b"").await;
                    reply(&server, "GET /containers/json?all=true", 200, b"[]").await;
                    let (_, body) = reply(&server, "POST /containers/create", 201, br#"{"Id":"helper"}"#).await;
                    assert_eq!(serde_json::from_slice::<Value>(&body).unwrap()["Image"], "sha256:local");
                    reply(&server, "POST /containers/helper/start", 204, b"").await;
                    reply(&server, "POST /containers/helper/wait", 200, json!({"StatusCode":exit_code}).to_string().as_bytes()).await;
                    reply(&server, "DELETE /containers/helper?force=true", 204, b"").await;
                    reply(&server, "DELETE /images/a0-launcher-clone:clone-test?force=false", 200, b"[]").await;
                };
                let (result, ()) = tokio::join!(app.delete_local(&engine, &row, true), serve);
                if exit_code == 0 {
                    result.unwrap();
                    assert!(!workspace.exists());
                } else {
                    assert_eq!(code(&result.unwrap_err()), "INSTANCE_DELETED_STORAGE_REMAINS");
                    assert!(workspace.exists());
                }
            }
        }).await;
    }
}
