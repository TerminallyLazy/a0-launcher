//! Launcher-owned interactive terminals. The renderer may select an Instance,
//! never an executable, shell command, working directory or credential.
use super::{Service, auth, cli, container_id, error, text};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

#[cfg(unix)]
mod unix;
#[cfg(unix)]
use unix as platform;
#[cfg(any(windows, test))]
mod windows;
#[cfg(windows)]
use windows as platform;

const HANDOFF: Duration = Duration::from_secs(90);

fn unavailable() -> anyhow::Error {
    error(
        "TERMINAL_UNAVAILABLE",
        "Could not open a terminal. Check your terminal application and try again.",
    )
}

fn changed() -> anyhow::Error {
    error(
        "INSTANCE_CHANGED",
        "This Instance changed. Open the Instance again.",
    )
}

fn launch_path(path: &Path) -> Result<&str> {
    path.to_str()
        .filter(|p| path.is_absolute() && !p.contains('\0'))
        .ok_or_else(unavailable)
}

struct Login {
    username: String,
    password: String,
}

impl Login {
    fn read(credentials: &Value) -> Result<Option<Self>> {
        let username = text(&credentials["username"]).trim();
        let password = text(&credentials["password"]);
        if username.is_empty() || password.is_empty() {
            return Ok(None);
        }
        ensure!(
            !username.contains('\0') && !password.contains('\0'),
            error(
                "CREDENTIALS_UNREADABLE",
                "Re-enter the saved sign-in details for this Instance."
            )
        );
        Ok(Some(Self {
            username: username.into(),
            password: password.into(),
        }))
    }
}

struct Connection {
    host: String,
    directory: PathBuf,
    direct: bool,
}

fn supports_direct(help: &str) -> bool {
    let mut flags = help.split(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '-' | '_'));
    flags.clone().any(|flag| flag == "--connect")
        && flags.any(|flag| flag == "--no-docker-discovery")
}

fn target(request: &Value, remote: Option<&Value>) -> Result<Value> {
    ensure!(
        request.is_object(),
        error("INVALID_INPUT", "Invalid request.")
    );
    if text(&request["kind"]).trim() == "remote" {
        let instance = text(&request["instanceId"]).trim();
        let url = remote
            .filter(|r| !instance.is_empty() && r["id"] == instance)
            .and_then(|r| auth::http(text(&r["url"])))
            .ok_or_else(|| error("INVALID_REMOTE_INSTANCE", "Invalid remote Instance."))?;
        return Ok(
            json!({"kind":"remote","instanceId":instance,"containerId":"","url":url.as_str()}),
        );
    }

    let url = auth::http(text(&request["host"]))
        .filter(auth::local)
        .ok_or_else(|| {
            error(
                "UI_UNAVAILABLE",
                "Start an Instance before opening the A0 CLI terminal.",
            )
        })?;
    // Older clients supplied just a loopback URL. They may still launch the
    // CLI, but cannot select a saved password without a valid Instance ID.
    let id = container_id(text(&request["containerId"]).trim()).unwrap_or_default();
    Ok(json!({"kind":"local","containerId":id,"instanceId":"","url":url.as_str()}))
}

fn matches_local(row: &Value, target: &Value) -> bool {
    row["containerId"] == target["containerId"]
        && row["state"] == "running"
        && auth::same(text(&row["uiUrl"]), text(&target["url"]))
}

async fn chosen_directory(reply: &Value) -> Result<Option<PathBuf>> {
    if reply["canceled"] == true {
        return Ok(None);
    }
    let dir = PathBuf::from(text(&reply["filePaths"][0]));
    ensure!(
        dir.is_absolute()
            && tokio::fs::metadata(&dir)
                .await
                .is_ok_and(|meta| meta.is_dir()),
        error(
            "INVALID_INPUT",
            "Choose an existing folder before opening the A0 CLI terminal."
        )
    );
    Ok(Some(dir))
}

impl Service {
    pub(super) async fn terminal_action(
        &self,
        surface: &str,
        action: &str,
        body: &Value,
    ) -> Result<Value> {
        ensure!(
            surface == "main" && !self.smoke,
            error("INVALID_INPUT", "Invalid request.")
        );
        if action == "openDockerLoginTerminal" {
            let program = self.docker_cli().await?;
            return self.open_terminal(&program, None, None).await;
        }
        ensure!(
            action == "openCliTerminal",
            error("INVALID_INPUT", "Invalid request.")
        );
        let remote = if text(&body["kind"]).trim() == "remote" {
            Some(
                self.remote_instance(text(&body["instanceId"]).trim())
                    .await?,
            )
        } else {
            None
        };
        let instance = target(body, remote.as_ref())?;
        let program = match self.find_cli(false).await {
            Ok(path) => path,
            Err(_) => self.ensure_cli().await?,
        };
        let reply = self
            .native(
                "dialog",
                json!({
                    "owner":surface,"save":false,"title":"Open A0 CLI From Folder",
                    "buttonLabel":"Open A0 CLI","defaultPath":dirs::home_dir(),
                    "properties":["openDirectory","createDirectory"]
                }),
            )
            .await?;
        let Some(directory) = chosen_directory(&reply).await? else {
            return Ok(json!({"opened":false,"canceled":true}));
        };
        let direct = cli::probe_cli(&program, &["--help"])
            .await
            .as_deref()
            .is_some_and(supports_direct);
        let login = Login::read(&self.instance_credentials(&instance).await?)?;
        // Recheck after slow pickers, capability probes and credential prompts.
        // A loopback port alone cannot identify the owner of a saved password.
        if remote.is_some() {
            let current = self.remote_instance(text(&instance["instanceId"])).await?;
            ensure!(target(body, Some(&current))? == instance, changed());
        } else if login.is_some() {
            let current = self.require_local(text(&instance["containerId"])).await?;
            ensure!(matches_local(&current, &instance), changed());
        }
        let connection = Connection {
            host: text(&instance["url"]).into(),
            directory,
            direct,
        };
        self.open_terminal(&program, Some(connection), login).await
    }

    async fn open_terminal(
        &self,
        program: &Path,
        connection: Option<Connection>,
        login: Option<Login>,
    ) -> Result<Value> {
        // Each invocation gets a private, short-lived folder. Multiple launches
        // cannot overwrite another terminal's wrapper before its shell starts.
        let mut builder = tempfile::Builder::new();
        builder.prefix("terminal-");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(std::fs::Permissions::from_mode(0o700));
        }
        let dir = builder
            .tempdir_in(&self.scratch)
            .map_err(|_| unavailable())?;
        let command = platform::open(self, dir, launch_path(program)?, connection.as_ref(), login)
            .await
            .map_err(|_| unavailable())?;
        Ok(json!({"opened":true,"command":command}))
    }
}

#[cfg(test)]
mod tests;
