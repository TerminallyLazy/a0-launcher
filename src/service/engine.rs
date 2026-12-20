//! Private Docker adapter. This interface is used only by the product layer.
//! Nothing from the renderer is dispatched here without a named product action.

mod archive;
mod inventory;
mod logs;
mod pull;
#[cfg(test)]
pub(super) mod tests;
mod transport;

use super::{error, now};
use anyhow::Result;
use reqwest::{Client, Method, Url};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use transport::{bytes, json_response, send};
pub use transport::{parse_host, status};

#[derive(Clone)]
pub struct Engine {
    client: Client,
    base: Url,
    env: std::sync::Arc<Value>,
    pulls: pull::Pulls,
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or("").trim()
}

fn invalid(message: &str) -> anyhow::Error {
    error("INVALID_INPUT", message)
}

fn required(value: &Value) -> Result<&str> {
    match text(value) {
        "" => Err(invalid("Missing Docker resource name.")),
        name => Ok(name),
    }
}

// A colon in the registry address is not a tag separator.
fn image_parts(reference: &str) -> (&str, &str) {
    if let Some((repo, _)) = reference.split_once('@') {
        return (repo, "");
    }
    match reference.rsplit_once(':') {
        Some((repo, tag)) if !tag.contains('/') => (repo, tag),
        _ => (reference, ""),
    }
}

impl Engine {
    pub(super) fn environment(&self) -> &Value {
        &self.env
    }

    pub async fn call(&self, action: &str, args: Value) -> Result<Value> {
        let first = || required(&args[0]);
        let options = &args[1];
        match action {
            "ping" => {
                let res = send(self.request(Method::GET, &["_ping"])?).await?;
                let body = bytes(res, 1024).await?;
                if !body.trim_ascii().eq_ignore_ascii_case(b"OK") {
                    return Err(error(
                        "DAEMON_UNAVAILABLE",
                        "Docker did not answer the API probe.",
                    ));
                }
                Ok(json!("OK"))
            }
            "version" | "info" => self.get(&[action]).await,
            "getEnvironment" => Ok(self.env.as_ref().clone()),
            "getRuntimeDiagnostics" => self.diagnostics().await,
            "listLocalImages" => self.images(text(&args[0])).await,
            "removeLocalImage" => {
                let mut path = vec!["images"];
                path.extend(first()?.split('/'));
                let request = self
                    .request(Method::DELETE, &path)?
                    .query(&[("force", options["force"] == true)]);
                send(request).await?;
                Ok(Value::Null)
            }
            "pullImage" => {
                self.pull(first()?, options, CancellationToken::new(), |_| {})
                    .await
            }
            "getPulls" => Ok(self.pulls.snapshot()),
            "cancelPull" => Ok(json!({"canceled":self.pulls.cancel(first()?)})),
            "listContainers" => {
                let repo = match text(&args[0]) {
                    "" => required(&self.env["imageRepo"])?,
                    repo => repo,
                };
                self.containers(repo).await
            }
            "listVolumes" => self.volumes().await,
            "removeVolume" => {
                send(self.request(Method::DELETE, &["volumes", first()?])?).await?;
                Ok(Value::Null)
            }
            "pruneVolumes" => {
                json_response(self.request(Method::POST, &["volumes", "prune"])?).await
            }
            "removeBindMountContents" => self.clean_workspace(first()?, required(options)?).await,
            "createContainer" => Ok(json!({"containerId":self.create(&args[0]).await?})),
            "inspectContainer" => self.inspect(first()?).await,
            "renameContainer" => {
                let request = self
                    .request(Method::POST, &["containers", first()?, "rename"])?
                    .query(&[("name", required(options)?)]);
                send(request).await?;
                Ok(Value::Null)
            }
            "commitContainer" => {
                let reference = required(options)?;
                let (repo, tag) = image_parts(reference);
                if repo.is_empty() || tag.is_empty() {
                    return Err(error(
                        "INVALID_IMAGE",
                        "Image reference must include a repository and tag.",
                    ));
                }
                let commit = &args[2];
                let request = self.request(Method::POST, &["commit"])?.query(&[
                    ("container", first()?),
                    ("repo", repo),
                    ("tag", tag),
                    (
                        "pause",
                        if commit["pause"] == false {
                            "false"
                        } else {
                            "true"
                        },
                    ),
                    ("comment", text(&commit["comment"])),
                    ("author", text(&commit["author"])),
                ]);
                let value = json_response(request).await?;
                Ok(json!({"imageRef":reference,"imageId":value["Id"]}))
            }
            "startContainer" => {
                self.start(first()?).await?;
                Ok(Value::Null)
            }
            "stopContainer" | "restartContainer" => {
                let op = if action == "stopContainer" {
                    "stop"
                } else {
                    "restart"
                };
                let mut request = self.request(Method::POST, &["containers", first()?, op])?;
                if let Some(seconds) = options["t"].as_i64() {
                    request = request.query(&[("t", seconds)]);
                }
                send(request).await?;
                Ok(Value::Null)
            }
            "deleteContainer" => {
                self.remove(first()?, options["force"] == true).await?;
                Ok(Value::Null)
            }
            "readContainerTextFile" | "listContainerDirectory" => {
                self.read_entry(
                    first()?,
                    required(options)?,
                    &args[2],
                    action == "listContainerDirectory",
                )
                .await
            }
            "writeContainerTextFile" => {
                let content = args[2]
                    .as_str()
                    .ok_or_else(|| invalid("Missing file content."))?;
                self.write_entry(first()?, required(options)?, Some(content))
                    .await
            }
            "ensureContainerDirectory" => {
                self.write_entry(first()?, required(options)?, None).await
            }
            "copyContainerPathToContainer" => {
                self.copy_path(
                    first()?,
                    required(options)?,
                    required(&args[2])?,
                    required(&args[3])?,
                )
                .await
            }
            "readContainerLogs" => self.snapshot_logs(first()?, options).await,
            _ => Err(invalid("Unknown Docker operation.")),
        }
    }

    async fn create(&self, options: &Value) -> Result<String> {
        let mut body = options.clone();
        let fields = body
            .as_object_mut()
            .ok_or_else(|| invalid("Container options required."))?;
        let mut request = self.request(Method::POST, &["containers", "create"])?;
        for key in ["name", "platform"] {
            if let Some(Value::String(value)) = fields.remove(key) {
                request = request.query(&[(key, value)]);
            }
        }
        let result = json_response(request.json(&body)).await?;
        let id = text(&result["Id"]);
        if id.is_empty() {
            return Err(error(
                "DOCKER_ERROR",
                "Docker did not return a container ID.",
            ));
        }
        Ok(id.to_owned())
    }

    async fn inspect(&self, id: &str) -> Result<Value> {
        self.get(&["containers", id, "json"]).await
    }

    async fn start(&self, id: &str) -> Result<()> {
        send(self.request(Method::POST, &["containers", id, "start"])?).await?;
        Ok(())
    }

    async fn remove(&self, id: &str, force: bool) -> Result<()> {
        // Preserve volumes even when forcing container removal.
        send(
            self.request(Method::DELETE, &["containers", id])?
                .query(&[("force", force)]),
        )
        .await?;
        Ok(())
    }

    async fn clean_workspace(&self, image: &str, source: &str) -> Result<Value> {
        // The manager validates the exact workspace and handles user consent.
        // Keep the path out of the shell command. Never mount a volume root.
        let path = std::path::Path::new(source);
        let host = &self.env["dockerHost"];
        let wsl = cfg!(windows) && host["host"] == "127.0.0.1" && host["port"] == 23750;
        let mapped = wsl
            && source
                .strip_prefix("/mnt/")
                .and_then(|s| s.split_once('/'))
                .is_some_and(|(drive, tail)| {
                    drive.len() == 1
                        && drive.as_bytes()[0].is_ascii_alphabetic()
                        && !tail.contains(['\\', '\0'])
                        && tail.split('/').all(|s| !matches!(s, "" | "." | ".."))
                });
        if (!mapped && (!path.is_absolute() || path.parent().is_none() || wsl))
            || path
                .components()
                .any(|p| p == std::path::Component::ParentDir)
        {
            return Err(invalid("Invalid workspace path."));
        }
        let helper = self
            .create(&json!({
                "Image":image, "Entrypoint":["/bin/sh","-c"],
                "Cmd":["find /workspace -xdev -mindepth 1 -delete"],
                "HostConfig":{"NetworkMode":"none","Mounts":[
                    {"Type":"bind","Source":source,"Target":"/workspace","ReadOnly":false,"BindOptions":{"NonRecursive":true}}
                ]}
            }))
            .await?;
        let cleanup = async {
            self.start(&helper).await?;
            let result =
                json_response(self.request(Method::POST, &["containers", &helper, "wait"])?)
                    .await?;
            if result["StatusCode"] != 0 || !text(&result["Error"]["Message"]).is_empty() {
                return Err(error("DOCKER_ERROR", "Workspace cleanup container failed."));
            }
            Ok(json!({"removed":true}))
        }
        .await;
        let removal = self.remove(&helper, true).await;
        let result = cleanup?;
        removal?;
        Ok(result)
    }
}
