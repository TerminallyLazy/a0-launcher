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
        if body["viewport"] == true {
            ensure!(surface == "main");
            return self.native("smoke.viewport", Value::Null).await;
        }
        // Exercise mixed local/remote cards and the setup walkthrough through
        // the same event and sanitization paths as a normal inventory refresh.
        // These display-only examples never become resolvable service targets.
        if let Some(preview) = body["preview"].as_str() {
            ensure!(surface == "main");
            match preview {
                "dashboard" => self.publish("docker-manager:state", self.sanitize_state(&demo_inventory())),
                "install" => self.publish("docker-manager:progress", json!({
                    "opId":"demo-install","type":"install","status":"running","targetTag":"latest",
                    "message":"Downloading Agent Zero","canCancel":true,
                    "progress":64,"downloadProgress":78,"extractProgress":42
                })),
                _ => anyhow::bail!("Unknown fixture"),
            }
            return Ok(json!(
                std::env::var("A0_LAUNCHER_SMOKE_CAPTURE").as_deref() == Ok("1")
            ));
        }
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

fn demo_inventory() -> Value {
    let local = |id: &str, name: &str, color: &str, icon: &str, port: u16| {
        let mut row = json!({
            "containerId":id, "containerName":format!("a0-{}",name.to_lowercase()), "instanceName":name,
            "isBackendImage":true,"tag":"latest","versionTag":"latest","instanceColor":color,"instanceIcon":icon,
            "state":if port == 0 {"exited"} else {"running"}, "imageRef":"agent0ai/agent-zero:latest",
            "workspaceStorage":{"target":"/a0/usr","mode":"host_directory","persistent":true}
        });
        if port > 0 {
            row["uiUrl"] = format!("http://127.0.0.1:{port}/").into();
            row["ports"] =
                json!([{"privatePort":80,"publicPort":port,"type":"tcp","ip":"127.0.0.1"}]);
        } else {
            row["status"] = if name == "Sandbox" {
                "Exited (0) 18 minutes ago"
            } else {
                "Exited (0) 3 hours ago"
            }
            .into();
        }
        row
    };
    let remote = |id: &str, name: &str, color: &str, icon: &str| {
        json!({
            "id":id,"name":name,"url":format!("https://{id}.example.org/"),
            "color":color,"icon":icon,"health":{"status":"online"}
        })
    };
    json!({
        "onboarding":"complete","runtime":{"state":"ready","platform":std::env::consts::OS},
        "versions":[{"id":"latest","displayVersion":"latest","category":"official_release","availability":"installed"}],
        "containers":[local("abc123","Workspace","blue","terminal",8880),local("abc456","Sandbox","violet","code",0),
            local("abc789","Research","green","science",8881),local("abcdef","Studio","amber","auto_awesome",0)],
        "remoteInstances":[remote("staging","Staging","rose","rocket_launch"),remote("team","Team","cyan","hub")]
    })
}
