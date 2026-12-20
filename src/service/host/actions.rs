//! Renderer intents are fixed and scoped to the requesting Launcher surface.
//! The renderer cannot provide CLI paths, raw gateway payloads or launch URLs.
use super::{
    Lease, Service, computer_allowed, ensure, error, host_access, identity, launch, missing, setup,
    stopped, text,
};
use anyhow::Result;
use serde_json::{Value, json};
use std::{path::Path, rc::Rc};

fn save_target(tab: &Value, body: &Value, surface: &str) -> Result<Value> {
    let tab_id = text(&body["tabId"]);
    if !tab.is_null() {
        ensure!(surface == "main" || tab["id"] == surface, missing());
        return identity(tab).ok_or_else(missing);
    }
    // An unopened Instance card may use its persistent id as tabId. A stale
    // detached header must never fall through to this dashboard-only path.
    let id = text(&body["id"]).trim();
    let kind = text(&body["kind"]);
    ensure!(
        surface == "main" && (tab_id.is_empty() || tab_id == id),
        missing()
    );
    ensure!(
        !host_access::host_access_instance_key(kind, id).is_empty(),
        error(
            "INVALID_HOST_ACCESS_INSTANCE",
            "Invalid Host access Instance"
        )
    );
    Ok(json!({"kind":kind,"id":id}))
}

impl Service {
    pub(super) async fn save_host_config(&self, target: &Value, changes: &Value) -> Result<Value> {
        let saved = self
            .store(
                "writeInstanceHostAccess",
                json!([target["kind"], target["id"], changes]),
            )
            .await?;
        self.patch_cached(|state| {
            let mut entry = saved.clone();
            if let Some(fields) = entry.as_object_mut() {
                fields.remove("key");
            }
            state["hostAccess"]["instances"][text(&saved["key"])] = entry;
        });
        Ok(saved)
    }

    async fn set_host_config(&self, surface: &str, body: &Value) -> Result<Value> {
        let _guard = self.settings_gate.lock().await;
        let tab_id = text(&body["tabId"]);
        let tab = self.tab(tab_id);
        let target = save_target(&tab, body, surface)?;
        let kind = text(&target["kind"]);
        let id = text(&target["id"]);
        if tab.is_null() {
            // A dashboard form can outlive its Instance. Resolve it while
            // holding the same gate as removal, before saving a new grant.
            self.require_instance(kind, id).await?;
        }
        let key = host_access::host_access_instance_key(kind, id);
        let settings = self.store("readHostAccessSettings", json!([])).await?;
        let previous = computer_allowed(&settings["instances"][&key]);
        ensure!(
            surface == "main" || self.tab(surface)["key"] == key,
            missing()
        );
        let saved = self.save_host_config(&target, &body["config"]).await?;
        if !previous && computer_allowed(&saved) {
            self.request_computer_setup(kind, id);
        } else if !computer_allowed(&saved) {
            self.host.prompt.borrow_mut().remove(&key);
        }
        for tab in self.open_tabs().into_iter().filter(|tab| tab["key"] == key) {
            let mut status = tab["hostAccess"].clone();
            status["config"] = saved.clone();
            let live_id = text(&tab["id"]);
            self.set_tab_host(live_id, status);
            self.start_gateway(live_id, true);
        }
        Ok(saved)
    }

    async fn choose_host_folder(&self, surface: &str, body: &Value) -> Result<Value> {
        let initial = Path::new(text(&body["defaultPath"]));
        let default = if launch::directory(initial).await {
            Some(initial.to_owned())
        } else {
            dirs::home_dir()
        };
        let result=self.native("dialog",json!({
            "owner":surface,"title":"Choose Host access folder","buttonLabel":"Use this folder",
            "defaultPath":default,"properties":["openDirectory","createDirectory"],"save":false
        })).await?;
        if result["canceled"] == true {
            return Ok(json!({"canceled":true,"path":""}));
        }
        let folder = text(&result["filePaths"][0]);
        ensure!(
            launch::directory(Path::new(folder)).await,
            error("INVALID_INPUT", "Choose an existing folder.")
        );
        Ok(json!({"canceled":false,"path":folder}))
    }

    fn disconnect_host(&self, tab: &Value) -> Result<Value> {
        let key = text(&tab["key"]);
        let id = text(&tab["id"]);
        let stopped_child = self.gateway_disconnect(key);
        ensure!(
            stopped_child || tab["hostAccess"]["state"] == "connecting",
            stopped()
        );
        self.host.release(key);
        if let Some(paused) = self.host.paused.borrow_mut().as_mut() {
            paused.remove(id);
        }
        let mut status = if stopped_child {
            self.gateway_status(key)
        } else {
            launch::status(
                "disconnected",
                "",
                "Disconnected for this tab. Reconnect here or close and reopen the tab.",
                false,
            )
        };
        status["suppressed"] = true.into();
        status["config"] = tab["hostAccess"]["config"].clone();
        self.set_tab_host(id, status.clone());
        Ok(status)
    }

    fn require_host_scope(&self, tab: &Value, scope: &str) -> Result<Rc<Lease>> {
        let config = &tab["hostAccess"]["config"];
        let lease = self
            .live_lease(text(&tab["key"]))
            .filter(|l| tab["id"] == l.id)
            .ok_or_else(stopped)?;
        ensure!(
            !self.suppressed(tab)
                && config["configured"] == true
                && config["masterEnabled"] == true
                && config["scopes"][scope] == true,
            error(
                "HOST_ACCESS_DISABLED",
                "Enable this permission in Host access before continuing."
            )
        );
        Ok(lease)
    }

    async fn host_command(&self, tab: &Value, body: &Value) -> Result<Value> {
        let action = text(&body["action"]);
        let key = text(&tab["key"]);
        let id = text(&tab["id"]);
        let result = match action {
            "disconnect" => {
                return Ok(json!({"accepted":true,"status":self.disconnect_host(tab)?}));
            }
            "reconnect" => {
                ensure!(
                    self.suppressed(tab),
                    error(
                        "RECONNECT_UNAVAILABLE",
                        "Host access is not waiting to reconnect."
                    )
                );
                let status = self.retry_gateway(id, true).await?;
                return Ok(json!({"accepted":true,"status":status}));
            }
            "restart_computer_use" => return self.restart_computer_setup(tab),
            "prepare_browser" | "rearm_computer_use" => {
                let (scope, timeout) = if action == "prepare_browser" {
                    ("browser", 75_000)
                } else {
                    ("computer_use", 150_000)
                };
                self.require_host_scope(tab, scope)?;
                self.gateway_request(key, json!({"action":action}), timeout, true)
                    .await?
            }
            "setup_computer_use" => {
                ensure!(
                    setup::supported(&tab["hostAccess"]),
                    error(
                        "CLI_UPDATE_REQUIRED",
                        "Update A0 CLI to finish Computer Use setup."
                    )
                );
                let lease = self.require_host_scope(tab, "computer_use")?;
                self.setup_computer(&lease, body["prompt"] == true).await?
            }
            _ => return Err(error("INVALID_INPUT", "Unsupported Host access command.")),
        };
        Ok(json!({"accepted":true,"result":result}))
    }

    pub(in crate::service) async fn host_action(
        &self,
        surface: &str,
        action: &str,
        body: &Value,
    ) -> Result<Value> {
        match action {
            "chooseHostAccessFolder" => self.choose_host_folder(surface, body).await,
            "setInstanceHostAccess" => self.set_host_config(surface, body).await,
            "retryHostGateway" | "hostGatewayCommand" => {
                let id = text(&body["tabId"]);
                let tab = self.tab(id);
                ensure!(
                    (surface == "main" || surface == id) && !tab.is_null(),
                    missing()
                );
                if action == "retryHostGateway" {
                    self.retry_gateway(id, false).await
                } else {
                    self.host_command(&tab, body).await
                }
            }
            _ => Err(error("INVALID_INPUT", "Unsupported Host access command.")),
        }
    }
}
