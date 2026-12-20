//! Validate the saved choice and stable tab identity before calling the CLI.
//! Capability requests deliberately carry no credentials or browser cookies.
use super::{Lease, Service, error, host_access, identity, text};
use crate::service::{auth, gateway, public_error, read_bounded, workspace};
use anyhow::Result;
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    rc::Rc,
    time::Duration,
};

fn hostname() -> String {
    #[cfg(unix)]
    {
        let mut name = [0u8; 256];
        // SAFETY: The mutable buffer spans the supplied length. An OS that
        // truncates without a terminator is bounded by the slice, too.
        if unsafe { libc::gethostname(name.as_mut_ptr().cast(), name.len()) } == 0 {
            let end = name.iter().position(|&b| b == 0).unwrap_or(name.len());
            if end > 0 {
                return String::from_utf8_lossy(&name[..end]).into_owned();
            }
        }
    }
    #[cfg(windows)]
    if let Ok(value) = std::env::var("COMPUTERNAME")
        && !value.is_empty()
    {
        return value.chars().take(255).collect();
    }
    "Launcher host".into()
}

pub(super) fn status(state: &str, code: &str, message: &str, retry: bool) -> Value {
    gateway::status(state, &hostname(), code, message, retry)
}

fn problem(failure: anyhow::Error, stage: &str, code: &str, message: &str) -> Value {
    let failure = public_error(&failure);
    if failure["code"] == "LAUNCHER_ERROR" {
        status(stage, code, message, stage == "error")
    } else {
        status(
            stage,
            text(&failure["code"]),
            text(&failure["message"]),
            stage == "error",
        )
    }
}

async fn supports(host: &str, version: &str) -> Result<bool> {
    if host.is_empty() {
        return Ok(false);
    }
    let url = format!("{host}/api/plugins/_a0_connector/v1/capabilities");
    // Never let a redirected endpoint attest another Instance's capabilities.
    let res = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .timeout(Duration::from_secs(5))
        .build()?
        .post(url)
        .header(reqwest::header::ACCEPT, "application/json")
        .header(
            reqwest::header::USER_AGENT,
            format!("A0-Launcher/{version}"),
        )
        .send()
        .await?;
    if !res.status().is_success() {
        return Ok(false);
    }
    let bytes = read_bounded(res, 1024 * 1024).await?;
    Ok(gateway::supports_launcher(&serde_json::from_slice(&bytes)?))
}

pub(super) async fn directory(path: &Path) -> bool {
    path.is_absolute() && tokio::fs::metadata(path).await.is_ok_and(|m| m.is_dir())
}

impl Service {
    async fn resolve_host_folder(
        &self,
        tab: &Value,
        config: &Value,
    ) -> Result<Option<(PathBuf, &'static str)>> {
        if tab["kind"] == "local" {
            let id = text(&tab["containerId"]);
            let (engine, _) = self.local_target(id).await?;
            let inspect = engine.call("inspectContainer", json!([id])).await?;
            auth::verify_local(&inspect, id, text(&tab["gatewayHost"]))?;
            if let Some(path) = workspace::host_path(&inspect)
                && directory(&path).await
            {
                return Ok(Some((path, "instance_workspace")));
            }
        }
        let path = PathBuf::from(text(&config["folder"]));
        Ok(directory(&path).await.then_some((path, "configured")))
    }

    pub(in crate::service) async fn tag_workspace(&self, tab: &Value) -> Result<PathBuf> {
        let config = &tab["hostAccess"]["config"];
        let lease = self
            .live_lease(text(&tab["key"]))
            .filter(|l| tab["id"] == l.id)
            .ok_or_else(super::stopped)?;
        let (path, _) = self
            .resolve_host_folder(tab, config)
            .await?
            .ok_or_else(|| {
                error(
                    "HOST_FOLDER_REQUIRED",
                    "The selected Instance has no available Host access workspace.",
                )
            })?;
        if lease.cancel.is_cancelled() || path != Path::new(text(&config["folder"])) {
            return Err(error(
                "A0_TAG_LEASE_CHANGED",
                "The selected Instance workspace changed. Reconnect Host access.",
            ));
        }
        Ok(path)
    }

    pub(in crate::service) fn start_gateway(&self, id: &str, force: bool) {
        if let Some(lease) = self.begin_launch(id, force, false) {
            let app = self.clone();
            self.spawn(async move {
                app.launch_host(lease, force).await;
            });
        }
    }

    pub(super) async fn retry_gateway(&self, id: &str, reconnect: bool) -> Result<Value> {
        if let Some(lease) = self.begin_launch(id, true, reconnect) {
            self.launch_host(lease, true).await;
        }
        self.tab(id)
            .get("hostAccess")
            .cloned()
            .ok_or_else(super::missing)
    }

    fn begin_launch(&self, id: &str, force: bool, reconnect: bool) -> Option<Rc<Lease>> {
        let tab = self.tab(id);
        if self.smoke || self.closing.is_cancelled() || tab["canReload"] != true {
            return None;
        }
        let key = text(&tab["key"]);
        if identity(&tab).is_none() {
            self.set_tab_host(
                id,
                status(
                    "error",
                    "INSTANCE_NOT_FOUND",
                    "This tab has no stable Instance identity.",
                    false,
                ),
            );
            return None;
        }
        let suppressed = !reconnect && self.suppressed(&tab);
        // A grant is attached to the live tab, never to a pending launch.
        self.host.release(key);
        if !suppressed {
            if force {
                self.gateway_stop(
                    key,
                    if reconnect {
                        "user_reconnect"
                    } else {
                        "settings_changed"
                    },
                );
            }
            let mut next = status(
                "connecting",
                "",
                if reconnect {
                    "Reconnecting this computer…"
                } else if force {
                    "Updating Host access…"
                } else {
                    "Preparing Launcher Host access…"
                },
                false,
            );
            next["config"] = tab["hostAccess"]["config"].clone();
            self.set_tab_host(id, next);
            if let Some(paused) = self.host.paused.borrow_mut().as_mut() {
                paused.insert(id.to_owned());
                return None;
            }
        }
        Some(self.host.claim(id, key, &self.closing))
    }

    async fn launch_host(&self, lease: Rc<Lease>, force: bool) {
        let tab = self.tab(&lease.id);
        let Some(target) = identity(&tab) else { return };
        // Cancel the suspended operation itself. A late credential lookup,
        // CLI probe or capability reply must never resurrect a replaced tab.
        let mut config = tab["hostAccess"]["config"].clone();
        let mut next = tokio::select! {
            biased;
            _=lease.cancel.cancelled()=>return,
            result=self.prepare_host(&tab,&target,&mut config,force)=>result,
        };
        if !lease.cancel.is_cancelled() {
            next["config"] = config;
            self.set_tab_host(&lease.id, next);
        }
    }

    async fn prepare_host(
        &self,
        tab: &Value,
        target: &Value,
        config: &mut Value,
        force: bool,
    ) -> Value {
        let key = text(&tab["key"]);
        let settings = match self.store("readHostAccessSettings", json!([])).await {
            Ok(settings) => settings,
            Err(_) if self.suppressed(tab) => return tab["hostAccess"].clone(),
            Err(_) => {
                return status(
                    "error",
                    "HOST_SETTINGS_UNAVAILABLE",
                    "Unable to read Host access settings.",
                    true,
                );
            }
        };
        // A tab's last snapshot is display information, not a new grant.
        *config = host_access::resolve_instance_host_access(&settings, target, &Value::Null);
        if self.suppressed(tab) {
            let mut next = status(
                "disconnected",
                "",
                "Disconnected for this tab. Reconnect here or close and reopen the tab.",
                false,
            );
            next["suppressed"] = true.into();
            return next;
        }
        if config["configured"] != true {
            let message = if target["kind"] == "remote" {
                "Using the remote machine."
            } else {
                "This computer is not connected."
            };
            return status("disconnected", "", message, false);
        }
        let (workspace, source) = match self.resolve_host_folder(tab, config).await {
            Err(e) => {
                return problem(
                    e,
                    "error",
                    "WORKSPACE_LOOKUP_FAILED",
                    "Unable to resolve the host workspace.",
                );
            }
            Ok(None) => {
                return status(
                    "needs_action",
                    "HOST_FOLDER_REQUIRED",
                    "Choose a local folder for files and commands.",
                    false,
                );
            }
            Ok(Some(path)) => path,
        };
        let _ = self.ensure_cli().await;
        let Ok(cli) = self.find_cli(true).await else {
            return status(
                "needs_action",
                "CLI_UPDATE_REQUIRED",
                "Launcher Host access could not be prepared. Update A0 CLI, then retry.",
                false,
            );
        };
        let host = gateway::host_url(text(&tab["gatewayHost"]));
        match supports(&host, &self.version).await {
            Ok(true) => {}
            Ok(false) => {
                return status(
                    "needs_action",
                    "CORE_UPDATE_REQUIRED",
                    "Update this Agent Zero Instance to use Host access.",
                    false,
                );
            }
            Err(_) => {
                return status(
                    "error",
                    "CORE_UNREACHABLE",
                    "Unable to check Agent Zero gateway support.",
                    true,
                );
            }
        }
        let mut original = tab.clone();
        original["url"] = tab["gatewayHost"].clone();
        let credentials = match self.instance_credentials(&original).await {
            Ok(creds) => creds,
            Err(e) => {
                return problem(
                    e,
                    "needs_action",
                    "CREDENTIALS_UNREADABLE",
                    "Saved Instance credentials could not be read.",
                );
            }
        };
        let id = text(&tab["id"]);
        let latest = self.tab(id);
        if latest["key"] != key
            || latest["gatewayHost"] != tab["gatewayHost"]
            || self.suppressed(&latest)
            || self.host.paused.borrow().is_some()
            || self.closing.is_cancelled()
        {
            return status(
                "disconnected",
                "INSTANCE_CHANGED",
                "Reopen this Instance to connect.",
                false,
            );
        }
        let Some(path) = workspace.to_str() else {
            return status(
                "needs_action",
                "HOST_FOLDER_REQUIRED",
                "Choose a folder with a valid Unicode path.",
                false,
            );
        };
        config["folder"] = path.into();
        config["folderSource"] = source.into();
        let mut preparing = latest["hostAccess"].clone();
        preparing["config"] = config.clone();
        self.set_tab_host(id, preparing);
        let gateway_id = gateway::launcher_id(text(&settings["installationId"]));
        let launch = json!({
            "host":host,"workspace":path,"gatewayId":gateway_id,"hostLabel":hostname(),
            "masterEnabled":config["masterEnabled"],"scopes":config["scopes"],
            "browserSelection":config["browserSelection"],"credentials":credentials
        });
        self.gateway_start(key, &cli, &launch, force)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::engine::tests::{fixture, reply};

    #[tokio::test]
    async fn capability_probe_preserves_proxy_base_and_sends_no_saved_credentials() {
        let (_, listener) = fixture().await;
        let origin = format!("http://{}/proxy", listener.local_addr().unwrap());
        let serve = async {
            for data in [
                br#"{"features":["launcher_gateway"]}"#.as_slice(),
                br#"{"features":["launcher_gateway","launcher_gateway_file_write"]}"#.as_slice(),
            ] {
                let (header, _) = reply(
                    &listener,
                    "POST /proxy/api/plugins/_a0_connector/v1/capabilities",
                    200,
                    data,
                )
                .await;
                let headers = header.to_ascii_lowercase();
                assert!(headers.contains("user-agent: a0-launcher/1.11"));
                assert!(!headers.contains("authorization:"));
                assert!(!headers.contains("cookie:"));
            }
        };
        let run = async {
            assert!(!supports(&origin, "1.11").await.unwrap());
            assert!(supports(&origin, "1.11").await.unwrap());
        };
        tokio::join!(run, serve);
    }
}
