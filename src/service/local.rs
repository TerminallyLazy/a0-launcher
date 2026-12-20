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
        self.close_instance("local", id);
        self.invalidate_health(&format!("local:{id}"));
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
        if let Some(inspect) = inspect {
            self.remove_storage(engine, &inspect).await.map_err(|_| {
                error(
                    "INSTANCE_DELETED_STORAGE_REMAINS",
                    "Instance deleted, but its /a0/usr folder could not be removed.",
                )
            })?;
        }
        Ok(())
    }

    async fn change_local(&self, kind: &str, id: &str, remove: bool, op: &Operation) -> Result<()> {
        let (engine, row) = self.local_target(id).await?;
        let running = text(&row["state"]).eq_ignore_ascii_case("running");
        match kind {
            "delete_instance" => return self.delete_local(&engine, &row, remove).await,
            "stop" => {
                if running {
                    engine.call("stopContainer", json!([id,{"t":10}])).await?;
                }
                return Ok(());
            }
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
}
