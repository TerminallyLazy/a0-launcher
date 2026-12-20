//! Create a managed Instance, a replacement for the active slot or an
//! Advanced developer container. Only validated fields reach the Engine.
#[cfg(test)]
mod tests;

use super::{
    Operation, Service, ack, code, container_id, dashboard::array, engine::Engine, error,
    inventory::active_name, specs, store, text, workspace,
};
use anyhow::{Result, ensure};
use serde_json::{Value, json};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    Active,
    Instance,
    Developer,
}

impl Role {
    fn label(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Instance => "instance",
            Self::Developer => "developer",
        }
    }

    fn name(self, repo: &str, display: &str) -> String {
        match self {
            Self::Active => active_name(repo),
            Self::Developer => specs::sanitize_name(display, "agent-zero-dev"),
            Self::Instance => {
                let base = specs::sanitize_name(&format!("a0-inst-{display}"), "a0-inst");
                let suffix = uuid::Uuid::new_v4().simple().to_string();
                format!("{}-{}", &base[..base.len().min(48)], &suffix[..12])
            }
        }
    }
}

fn remember(credentials: &Value) -> bool {
    credentials["remember"] == true
        && !text(&credentials["username"]).is_empty()
        && !text(&credentials["password"]).is_empty()
}

fn needs_computer_setup(saved: &Value) -> bool {
    saved["configured"] == true
        && saved["masterEnabled"] == true
        && saved["scopes"]["computer_use"] == true
}

fn host_port(row: &Value) -> String {
    row["hostPort"]
        .as_u64()
        .map(|port| port.to_string())
        .unwrap_or_default()
}

async fn container_options(role: Role, image: &Value, options: &Value) -> Result<Value> {
    let display = specs::sanitize_name(text(&options["instanceName"]), "");
    let display = if display.is_empty() {
        specs::default_name()
    } else {
        display
    };
    let name = role.name(text(&image["imageRepo"]), &display);
    let requested = if array(&options["portMappings"]).is_empty() {
        specs::parse_ports("0:80")?
    } else {
        options["portMappings"].clone()
    };
    // Replacements prefer the previous published IPs. Only new managed
    // instances default to LAN access. Custom images default to loopback.
    let defaults = if role == Role::Developer {
        Value::Null
    } else {
        json!({"hostIp":"0.0.0.0"})
    };
    let mappings = specs::settle(&requested, &defaults).await?;
    let ports = specs::exposure(&mappings);
    let ssh = array(&mappings)
        .iter()
        .find(|m| m["containerPort"] == 22)
        .map(host_port)
        .unwrap_or_default();
    let map = array(&mappings)
        .iter()
        .map(|m| format!("{}:{}", m["hostPort"], m["containerPort"]))
        .collect::<Vec<_>>()
        .join(",");
    let mut labels = json!({
        "a0.launcher.managed":"true",
        "a0.launcher.role":role.label(),
        "a0.launcher.versionTag":image["tag"],
        "a0.launcher.instanceName":display,
        "a0.launcher.port.map":map,
        "a0.launcher.port.ui":host_port(&specs::preferred_ui(&mappings)),
        "a0.launcher.port.ssh":ssh
    });
    if role != Role::Active {
        labels["a0.launcher.imageRepo"] = image["imageRepo"].clone();
        labels["a0.launcher.imageRef"] = image["imageRef"].clone();
    }
    let mut create = json!({
        "name":name,"Image":image["imageRef"],"Labels":labels,"ExposedPorts":ports["exposedPorts"],
        "HostConfig":{"PortBindings":ports["portBindings"]}
    });
    if !array(&options["env"]).is_empty() {
        create["Env"] = options["env"].clone();
    }
    if role == Role::Developer && !array(&options["binds"]).is_empty() {
        create["HostConfig"]["Binds"] = options["binds"].clone();
    }
    Ok(create)
}

async fn create_and_start(engine: &Engine, options: Value) -> Result<Value> {
    let name = options["name"].clone();
    let result = engine
        .call("createContainer", Value::Array(vec![options]))
        .await?;
    // A pre-existing container with the requested name is never ours to
    // roll back. Only use the id returned by this exact create request.
    let id = container_id(text(&result["containerId"])).map_err(|_| {
        error(
            "CREATE_FAILED",
            "Docker did not return a valid container ID.",
        )
    })?;
    if let Err(failure) = engine.call("startContainer", json!([id])).await {
        let _ = engine
            .call("deleteContainer", json!([id,{"force":true}]))
            .await;
        return Err(failure);
    }
    Ok(json!({"containerId":id,"name":name}))
}

impl Service {
    async fn launch_container(
        &self,
        engine: &Engine,
        role: Role,
        image: &Value,
        options: &Value,
    ) -> Result<Value> {
        let mut create = container_options(role, image, options).await?;
        let custom = role == Role::Developer && workspace::has_custom_mount(&create["HostConfig"]);
        let storage = if custom {
            Value::Null
        } else {
            self.resolve_storage(&json!({
                "override":options["storage"], "instanceName":create["Labels"]["a0.launcher.instanceName"],
                "containerName":create["name"]
            })).await?
        };
        workspace::apply(&mut create, &storage, custom, engine)?;
        create_and_start(engine, create).await
    }

    pub(super) async fn create_active(
        &self,
        engine: &Engine,
        tag: &str,
        preferences: &Value,
        options: &Value,
    ) -> Result<Value> {
        let image = specs::activation_image(&self.image_repo, tag, "")?;
        let mut configured = options.clone();
        if array(&configured["portMappings"]).is_empty() {
            let prefs = if preferences.is_object() {
                store::saved_ports(preferences)
            } else {
                self.store("readPortPreferences", json!([])).await?
            };
            configured["portMappings"] = json!([
                {"hostPort":prefs["ui"],"containerPort":80,"key":"80/tcp"},
                {"hostPort":prefs["ssh"],"containerPort":22,"key":"22/tcp"}
            ]);
        }
        self.launch_container(engine, Role::Active, &image, &configured)
            .await
    }

    async fn configure_instance(&self, id: &str, credentials: Value, host: &Value) -> Result<()> {
        if remember(&credentials) {
            self.store("writeLocalInstanceCredentials", json!([id, credentials]))
                .await?;
        }
        if host.is_object() {
            let saved = self
                .store("writeInstanceHostAccess", json!(["local", id, host]))
                .await?;
            if needs_computer_setup(&saved) {
                self.request_computer_setup("local", id);
            }
        }
        Ok(())
    }

    async fn activate_instance(
        &self,
        engine: &Engine,
        image: &Value,
        mut options: Value,
        op: &Operation,
    ) -> Result<()> {
        op.progress(json!({"message":"Preparing instance","progress":null}));
        let credentials = options["credentials"].take();
        if remember(&credentials) {
            self.store("assertLocalInstanceCredentialStorageAvailable", json!([]))
                .await?;
        }
        let inventory = engine
            .call("listLocalImages", json!([image["imageRepo"]]))
            .await?;
        ensure!(
            array(&inventory)
                .iter()
                .any(|row| row["tag"] == image["tag"]),
            error("NOT_INSTALLED", "This version is not installed yet.")
        );
        op.progress(json!({"message":"Starting instance","progress":null}));
        let created = self
            .launch_container(engine, Role::Instance, image, &options)
            .await?;
        let id = text(&created["containerId"]);
        let host = options["hostAccess"].take();
        drop(options);
        self.finish_activation(engine, id, credentials, &host, op)
            .await
    }

    async fn finish_activation(
        &self,
        engine: &Engine,
        id: &str,
        credentials: Value,
        host: &Value,
        op: &Operation,
    ) -> Result<()> {
        let setup = async {
            self.configure_instance(id, credentials, host).await?;
            self.wait_with_progress(engine, id, "Starting instance (waiting for UI)", op)
                .await
        }
        .await;
        let (ready, message) = match setup {
            Ok(_) => (true, "Completed"),
            // Slow boots remain available from Instances. The UI must not
            // automatically open the tab until a later probe succeeds.
            Err(e) if code(&e) == "UI_NOT_READY" => {
                (false, "Instance created. Agent Zero is still starting.")
            }
            Err(e) => {
                if engine
                    .call("deleteContainer", json!([id,{"force":true}]))
                    .await
                    .is_ok()
                {
                    self.forget_local(id).await;
                }
                return Err(e);
            }
        };
        op.progress(json!({"message":message,"progress":100,"uiReady":ready}));
        Ok(())
    }

    pub(super) async fn create_action(&self, action: &str, body: &Value) -> Result<Value> {
        ensure!(body.is_object(), error("INVALID_INPUT", "Invalid request."));
        match action {
            "activate" => {
                let image = specs::activation_image(
                    &self.image_repo,
                    text(&body["tag"]),
                    text(&body["imageRef"]),
                )?;
                if !text(&body["dataLossAck"]).is_empty() {
                    ack(&body["dataLossAck"])?;
                }
                let options = specs::activation(body)?;
                let target = text(&image["tag"]).to_owned();
                self.operation("activate", &target, "", move |app, op| async move {
                    let engine = app.engine().await?;
                    app.activate_instance(&engine, &image, options, &op).await
                })
            }
            "runCustomImage" => {
                let options = specs::custom(body)?;
                let target = text(&options["imageRef"]).to_owned();
                self.operation("developer_run", &target, "", move |app, op| async move {
                    let engine = app.engine().await?;
                    if options["pull"] == true {
                        app.pull_image(&engine, text(&options["imageRef"]), &op, " custom image")
                            .await?;
                    }
                    op.progress(json!({
                        "message": "Creating developer container",
                        "progress": null,
                        "canCancel": false
                    }));
                    app.launch_container(&engine, Role::Developer, &options, &options)
                        .await?;
                    op.progress(json!({"message":"Started","progress":100}));
                    Ok(())
                })
            }
            _ => Err(error("INVALID_INPUT", "Unknown creation action.")),
        }
    }
}
