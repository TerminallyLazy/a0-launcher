//! Single allowlist for trusted Launcher intents. Native events, OS services
//! and the Docker Engine adapter are never reachable via action names.
#[cfg(test)]
mod tests;
use super::{Service, error, smoke, text};
use anyhow::{Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};

impl Service {
    pub(super) fn authorize(&self, surface: &str, action: &str, body: &Value) -> bool {
        if self.closing.is_cancelled() || (self.smoke && !smoke::allowed(action, body)) {
            return false;
        }
        if surface == "startup" {
            return !self.showing.get()
                && matches!(
                    action,
                    "check-launcher-update"
                        | "download-launcher-update"
                        | "install-launcher-update"
                        | "continue-after-launcher-update"
                );
        }
        self.showing.get()
            && (surface == "main"
                || self
                    .tabs
                    .borrow()
                    .authorized(surface, action, body, self.smoke))
    }
    pub(super) fn receive_event(&self, action: &str, payload: Value) {
        match action {
            "instance.event" => return self.instance_event(payload),
            "window.closed" => self.window_closed(text(&payload)),
            "launcher.link" => self.safe_external(text(&payload)),
            "app.quitCancelled" => self.quit_cancelled(),
            "document.ready" if payload["surface"] == "main" => self.close_projects(),
            _ => {}
        }
        if !self.smoke
            && matches!(
                action,
                "tag.invoke" | "tag.intent" | "tag.blur" | "window.closed" | "document.ready"
            )
        {
            self.tag_event(action, payload);
        }
    }
    pub(super) async fn start_service(&self) -> Result<()> {
        if !self.smoke {
            self.clean_installer();
            self.prepare_computer_resume().await;
            self.init_tag_shortcut();
            self.init_tag();
            self.maintain_cli();
        }
        self.start_content().await
    }
    pub(super) fn on_dashboard_open(&self) {
        self.refresh_tag();
        self.resume_runtime_setup();
        self.resume_computer_setup();
    }
    pub(super) async fn shutdown_service(&self) {
        self.tabs.replace(Default::default());
        self.close_projects();
        if !self.smoke {
            self.dispose_tag();
            // Allow a canceled switch to roll back while gateways drain.
            tokio::join!(
                self.shutdown_gateways(),
                self.drain_operations(),
                self.end_tag_shortcut()
            );
            #[cfg(windows)]
            self.wsl.shutdown().await;
        }
    }
    pub(super) async fn invoke(&self, surface: &str, action: &str, body: Value) -> Result<Value> {
        match action {
            "get-app-version" => Ok(json!(self.version)),
            "get-shell-icon-data-url" => {
                let data = tokio::fs::read(self.root.join("shell/assets/icon.png")).await?;
                Ok(json!(format!(
                    "data:image/png;base64,{}",
                    STANDARD.encode(data)
                )))
            }
            "get-content-version"
            | "get-launcher-update-status"
            | "check-launcher-update"
            | "begin-launcher-update"
            | "download-launcher-update"
            | "install-launcher-update"
            | "launcher-debug-reinstall"
            | "continue-after-launcher-update" => self.update_action(action, &body).await,
            "developer-project-dirty" => {
                if let Some(dirty) = body.as_bool()
                    && self.dirty.replace(dirty) != dirty
                {
                    self.post("project.dirty", json!({"dirty":dirty}));
                }
                Ok(Value::Null)
            }
            "launcher-shortcut" => {
                self.shortcut(surface, &body);
                Ok(Value::Null)
            }
            "smoke.report" if self.smoke => self.report(surface, body).await,
            _ => {
                let Some(method) = action.strip_prefix("docker-manager:") else {
                    bail!("Invalid Launcher request")
                };
                Box::pin(self.manager(surface, method, body)).await
            }
        }
    }
    async fn manager(&self, surface: &str, action: &str, body: Value) -> Result<Value> {
        match action {
            "getInstanceTabs"
            | "setInstanceTabBounds"
            | "openInstanceUi"
            | "selectInstanceTab"
            | "selectInstanceHome"
            | "reorderInstanceTabs"
            | "closeInstanceTab"
            | "reloadInstanceTab"
            | "detachInstanceTab"
            | "reattachInstanceTab"
            | "setDetachedInstanceContentVisible"
            | "openUi"
            | "openContainerUi"
            | "openRemoteInstance" => self.tab_action(surface, action, &body).await,
            "getState" | "refresh" | "getInventory" if self.smoke => {
                Ok(self.sanitize_state(&self.smoke_state()?))
            }
            _ if self.smoke => bail!("Unavailable during fixture checks"),
            "getState" => Ok(self.sanitize_state(&self.get_state().await?)),
            "refresh" => {
                Ok(self.sanitize_state(&self.refresh_state(body["forceRefresh"] != false).await?))
            }
            "getInventory" => self.inventory().await,
            "openResourceLink" | "openHomepage" => {
                let key = if action == "openHomepage" {
                    "apiDashboard"
                } else {
                    text(&body["id"]).trim()
                };
                let url = match key {
                    "docs" => "https://www.agent-zero.ai/p/docs/",
                    "apiDashboard" => "https://www.agent-zero.ai/p/community/api-dashboard/",
                    "support" => "https://discord.gg/8bz37YKSwT",
                    _ => {
                        return Err(error(
                            "INVALID_RESOURCE_LINK",
                            "Unknown Agent Zero resource link.",
                        ));
                    }
                };
                self.native("openExternal", json!({"url":url})).await?;
                Ok(json!({"opened":true}))
            }
            "chooseInstanceIcon" => self.choose_icon(surface).await,
            "setRetentionPolicy"
            | "setPortPreferences"
            | "setStoragePreferences"
            | "setInstanceDefaults"
            | "setHostAccessSettings"
            | "setSettings"
            | "beginLocalSetup"
            | "addRemoteInstance"
            | "deleteRemoteInstance"
            | "renameRemoteInstance"
            | "updateRemoteInstance"
            | "setRemoteInstanceAppearance"
            | "renameLocalInstance"
            | "setLocalInstanceAppearance"
            | "setLocalInstanceCredentials"
            | "clearLocalInstanceCredentials"
            | "setRemoteInstanceCredentials"
            | "clearRemoteInstanceCredentials" => self.settings_action(action, &body).await,
            "getA0TagProfiles" => self.tag_profiles(text(&body["instanceKey"])).await,
            "setInstanceHostAccess"
            | "chooseHostAccessFolder"
            | "retryHostGateway"
            | "hostGatewayCommand" => self.host_action(surface, action, &body).await,
            "openCliTerminal" | "openDockerLoginTerminal" => {
                self.terminal_action(surface, action, &body).await
            }
            "installCli" => self.install_cli().await,
            "installDocker" => self.install_docker_desktop().await,
            "provisionRuntime" => self.provision_runtime(super::runtime::Setup::reviewed(body)?),
            "deferRuntimeSetup" if body == json!({}) => self.defer_runtime_setup().await,
            "selectRuntimeEndpoint" => self.select_runtime_endpoint(text(&body["id"]).trim()).await,
            "install" | "removeInstalledImage" => self.image_action(action, &body).await,
            "startLocalInstance"
            | "stopLocalInstance"
            | "restartLocalInstance"
            | "deleteLocalInstance"
            | "getLocalInstanceLogs"
            | "openLocalInstanceStorageFolder"
            | "removeVolume"
            | "pruneVolumes" => self.local_action(action, &body).await,
            "startActive"
            | "stopActive"
            | "deleteRetainedInstance"
            | "activateRetainedInstance"
            | "updateToLatest" => self.active_action(action, &body).await,
            "activate" | "runCustomImage" => self.create_action(action, &body).await,
            "cloneLocalInstance" | "migrateLocalInstanceStorage" => {
                self.clone_action(action, &body)
            }
            "backupLocalInstance" | "restoreLocalInstance" => {
                self.backup_action(surface, action, &body).await
            }
            "openDeveloperProject"
            | "saveDeveloperProjectFile"
            | "exportDeveloperFile"
            | "inspectDeveloperProject"
            | "runDeveloperProject" => self.project_action(surface, action, &body).await,
            "cancel" => self.cancel_operation(text(&body["opId"])),
            _ => Err(error(
                "INVALID_INPUT",
                "This action is unavailable in this window.",
            )),
        }
    }
    async fn choose_icon(&self, surface: &str) -> Result<Value> {
        let result=self.native("dialog",json!({
            "owner":surface,"title":"Choose Instance icon","properties":["openFile"],
            "filters":[{"name":"Images","extensions":["png","jpg","jpeg","gif","webp","svg","ico"]}],"save":false
        })).await?;
        let name = text(&result["filePaths"][0]);
        if name.is_empty() || result["canceled"] == true {
            return Ok(Value::Null);
        }
        let path = std::path::Path::new(name);
        let invalid = || error("INVALID_ICON", "Choose an image or SVG smaller than 5 MB.");
        let mime = match path
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase()
            .as_str()
        {
            "png" => "image/png",
            "jpg" | "jpeg" => "image/jpeg",
            "gif" => "image/gif",
            "webp" => "image/webp",
            "svg" => "image/svg+xml",
            "ico" => "image/x-icon",
            _ => return Err(invalid()),
        };
        let file = tokio::fs::File::open(path).await.map_err(|_| invalid())?;
        let stat = file.metadata().await?;
        const LIMIT: u64 = 5 * 1024 * 1024;
        ensure!(stat.is_file() && stat.len() <= LIMIT, invalid());
        use tokio::io::AsyncReadExt;
        let mut data = Vec::new();
        file.take(LIMIT + 1).read_to_end(&mut data).await?;
        ensure!(data.len() as u64 <= LIMIT, invalid());
        Ok(json!({"dataUrl":format!("data:{mime};base64,{}",STANDARD.encode(data))}))
    }
}
