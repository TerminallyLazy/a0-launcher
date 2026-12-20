//! End-to-end fixture. Even if the synthetic dashboard sends a different
//! command, the service never uses real state, gateways, Docker or installers.
use super::{Service, auth, text};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

pub(super) fn allowed(action: &str, body: &Value) -> bool {
    if action == "docker-manager:openInstanceUi" {
        return text(&body["kind"]).trim() == "remote";
    }
    matches!(
        action,
        "get-app-version"
            | "get-content-version"
            | "get-shell-icon-data-url"
            | "get-launcher-update-status"
            | "docker-manager:getState"
            | "docker-manager:getInventory"
            | "docker-manager:refresh"
            | "docker-manager:getInstanceTabs"
            | "docker-manager:setInstanceTabBounds"
            | "docker-manager:selectInstanceTab"
            | "docker-manager:selectInstanceHome"
            | "docker-manager:closeInstanceTab"
            | "docker-manager:detachInstanceTab"
            | "docker-manager:reattachInstanceTab"
            | "docker-manager:reloadInstanceTab"
            | "docker-manager:setDetachedInstanceContentVisible"
            | "docker-manager:reorderInstanceTabs"
            | "launcher-shortcut"
            | "smoke.report"
    )
}

impl Service {
    pub(super) fn smoke_state(&self) -> Result<Value> {
        ensure!(self.smoke);
        let url = std::env::var("A0_LAUNCHER_SMOKE_URL")?;
        let origin = auth::http(&url).context("Missing fixture server")?;
        ensure!(
            origin.host_str() == Some("127.0.0.1")
                && origin.scheme() == "http"
                && origin.port().is_some()
                && url == format!("{}/", origin.origin().ascii_serialization())
        );
        Ok(json!({
            "onboarding":"complete","dockerAvailable":false,
            "remoteInstances":[
                {"id":"fixture","name":"Rune fixture","url":url,"health":{"status":"online"},
                    "launcherCredentials":{"saved":true,"needsReentry":true}},
                {"id":"second","name":"Signed-in fixture","url":format!("{url}signed-in"),"health":{"status":"online"}}
            ],
            "versions":[],"containers":[],"retainedInstances":[],"backgroundOperations":[]
        }))
    }
    pub(super) async fn report(&self, surface: &str, body: Value) -> Result<Value> {
        ensure!(self.smoke);
        if let Some(id) = body["probe"].as_str() {
            let tab = self.tab(id);
            if tab["canReload"] != true || (surface != "main" && surface != id) {
                return Ok(json!(false));
            }
            if cfg!(target_os = "macos")
                && self
                    .native("smoke.ownsTab", json!({"id":id,"surface":surface}))
                    .await?
                    != true
            {
                return Ok(json!(false));
            }
            let session=self.page_task(id,"innerWidth > 320 && innerHeight > 200 && !document.cookie.includes('session=') && fetch('/session', {cache:'no-store'}).then(response=>response.text())").await?;
            return Ok(json!(
                session
                    == if tab["instanceId"] == "second" {
                        "signed-in"
                    } else {
                        "guest"
                    }
            ));
        }
        eprintln!(
            "[smoke] {surface} {}",
            text(&body["step"]).chars().take(320).collect::<String>()
        );
        if let Some(ok) = body["ok"].as_bool() {
            self.post("smoke.finish", json!({"ok":ok && surface=="main"}));
        }
        Ok(Value::Null)
    }
}
