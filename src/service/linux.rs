//! Linux Runtime Setup. Discovery already tried the user's Docker endpoints.
//! A targeted Desktop start must never authorize or change the native Engine.
mod host;
#[cfg(test)]
mod tests;

use super::{Operation, Service, error, text};
use anyhow::{Result, ensure};
use host::{Host, System};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::time::{sleep, timeout};
use tokio_util::sync::CancellationToken;

const ENGINE: &str = "/var/run/docker.sock";
const START: &str = "if command -v systemctl >/dev/null 2>&1 && systemctl enable --now docker; then true; elif command -v service >/dev/null 2>&1; then service docker start; else exit 1; fi";
const MANUAL_PACKAGES: [&str; 5] = ["docker", "containerd", "runc", "iptables", "docker-cli"];
const MANUAL_AUTH: &str =
    "Automatic Runtime Setup needs a system authentication dialog or passwordless sudo.";
const START_TIMEOUT: Duration = Duration::from_secs(120);
const INSTALL_TIMEOUT: Duration = Duration::from_secs(15 * 60);

// Probe in order. Only these fixed commands may run with elevated privileges.
const MANAGERS: &[(&str, &str, Option<&str>)] = &[
    (
        "apt",
        "apt-get",
        Some("apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y docker.io"),
    ),
    (
        "dnf",
        "dnf",
        Some("dnf install -y moby-engine || dnf install -y docker"),
    ),
    ("pacman", "pacman", Some("pacman -Sy --noconfirm docker")),
    (
        "zypper",
        "zypper",
        Some("zypper --non-interactive install docker"),
    ),
    ("yast", "yast", None),
    ("rpm", "rpm", None),
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Socket {
    Ready,
    Denied,
    Unavailable,
}

#[derive(Clone, Copy)]
enum Authorization {
    Root,
    Polkit,
    Sudo,
}

struct Runtime<H>(H);

impl<H: Host> Runtime<H> {
    async fn binary(&self, name: &str) -> bool {
        self.0
            .check("/bin/sh", &["-c", r#"command -v "$1""#, "sh", name])
            .await
            .is_some_and(|s| !s.is_empty())
    }

    async fn authorization(&self) -> Option<Authorization> {
        if self.0.is_root() {
            Some(Authorization::Root)
        } else if self.binary("pkexec").await {
            Some(Authorization::Polkit)
        } else if self.0.check("sudo", &["-n", "true"]).await.is_some() {
            Some(Authorization::Sudo)
        } else {
            None
        }
    }

    async fn username(&self) -> Result<String> {
        let name = self.0.username().await;
        let name = name.trim();
        let mut bytes = name.strip_suffix('$').unwrap_or(name).bytes();
        ensure!(
            bytes
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic() || c == b'_')
                && bytes.all(|c| c.is_ascii_alphanumeric() || b"_.-".contains(&c)),
            error(
                "INVALID_USERNAME",
                "Refusing to run privileged Runtime Setup for an unusual username."
            )
        );
        Ok(name.to_owned())
    }

    async fn group_script(&self) -> Result<String> {
        if self.0.is_root() {
            return Ok("true".into());
        }
        let user = self.username().await?;
        Ok(format!(
            "if getent group docker >/dev/null 2>&1; then usermod -aG docker '{user}'; fi"
        ))
    }

    async fn install_script(&self, install: &str) -> Result<String> {
        Ok(format!(
            "{install} && {START} && {}",
            self.group_script().await?
        ))
    }

    async fn assess_access(&self) -> Result<Value> {
        let user = self.username().await?;
        let groups = self
            .0
            .check("id", &["-nG", &user])
            .await
            .unwrap_or_default();
        if groups.split_whitespace().any(|name| name == "docker") {
            return Ok(json!({
                "state":"needs_relogin",
                "detail":"Docker is installed, but this desktop session cannot access it yet. Log out and back in once, then return here."
            }));
        }
        if self.authorization().await.is_some() {
            return Ok(json!({
                "state":"needs_group_membership",
                "detail":"Docker is installed, but your user needs Docker access. The launcher can update access, then you will need to log out and back in once."
            }));
        }
        Ok(json!({
            "state":"manual_install", "manualPackages":[],
            "manualCommand": format!("sudo usermod -aG docker '{user}'"),
            "detail":"Docker is installed, but your user is not in the docker group. Add your user to docker, log out and back in, then return here."
        }))
    }

    async fn assess(&self, desktop_only: bool) -> Result<Value> {
        let native = !desktop_only && (self.binary("docker").await || self.binary("dockerd").await);
        if native {
            match self.0.probe(ENGINE).await {
                Socket::Ready => {
                    return Ok(json!({"state":"ready","detail":"Docker Engine is ready."}));
                }
                Socket::Denied => return self.assess_access().await,
                Socket::Unavailable => {}
            }
        }
        let service = self
            .0
            .check(
                "systemctl",
                &[
                    "--user",
                    "show",
                    "docker-desktop.service",
                    "--property=LoadState",
                    "--value",
                ],
            )
            .await;
        if service.as_deref() == Some("loaded") || self.0.desktop_installed().await {
            return Ok(json!({
                "state":"engine_stopped","mode":"docker_desktop",
                "detail":"Docker Desktop is installed but not running. Start Docker Desktop to continue."
            }));
        }
        if desktop_only {
            return Ok(Value::Null);
        }
        if native {
            return Ok(json!({
                "state":"engine_stopped",
                "detail":"Docker is installed but the service is not running. The launcher can start it for you."
            }));
        }
        for &(id, binary, install) in MANAGERS {
            if !self.binary(binary).await {
                continue;
            }
            let Some(install) = install else {
                return Ok(json!({
                    "state":"manual_install", "packageManager":id, "manualPackages":MANUAL_PACKAGES,
                    "detail":format!("This system uses {id}. Install the required Docker packages manually, then return here.")
                }));
            };
            if self.authorization().await.is_none() {
                let script = self.install_script(install).await?;
                return Ok(json!({
                    "state":"manual_install", "packageManager":id, "manualPackages":MANUAL_PACKAGES,
                    "manualCommand":script,
                    "detail":format!("{MANUAL_AUTH} Install Docker Engine manually, then return here.")
                }));
            }
            return Ok(json!({
                "state":"not_provisioned", "packageManager":id,
                "detail":"No container runtime was found. The launcher can install Docker Engine for this system."
            }));
        }
        Ok(json!({
            "state":"unsupported",
            "detail":"No supported Linux package manager was found. Install Docker Engine manually, then return here."
        }))
    }

    async fn wait_for_socket(&self, path: &str, limit: Duration) -> Socket {
        timeout(limit, async {
            loop {
                let status = self.0.probe(path).await;
                if status != Socket::Unavailable {
                    return status;
                }
                sleep(Duration::from_secs(1)).await;
            }
        })
        .await
        .unwrap_or(Socket::Unavailable)
    }

    async fn start_desktop(&self, progress: &dyn Fn(&str, &str)) -> Result<Value> {
        let path = self.0.desktop_socket()?;
        progress("Starting Docker Desktop", "start_desktop");
        let status = self
            .0
            .launch(
                "systemctl",
                &["--user", "start", "docker-desktop"],
                START_TIMEOUT,
                None,
            )
            .await?;
        ensure!(
            status == Some(0),
            error(
                "RUNTIME_START_FAILED",
                "Docker Desktop could not be started."
            )
        );
        progress("Waiting for Docker Desktop", "wait_desktop");
        ensure!(
            self.wait_for_socket(&path, START_TIMEOUT).await == Socket::Ready,
            error(
                "RUNTIME_START_FAILED",
                "Docker Desktop did not become reachable."
            )
        );
        Ok(endpoint(&path))
    }

    async fn start_native(
        &self,
        assessment: &Value,
        progress: &dyn Fn(&str, &str),
    ) -> Result<Value> {
        let state = text(&assessment["state"]);
        let script = match state {
            "engine_stopped" => START.to_owned(),
            "needs_group_membership" => self.group_script().await?,
            "not_provisioned" => {
                let install = MANAGERS
                    .iter()
                    .find(|(id, _, _)| assessment["packageManager"] == *id)
                    .and_then(|(_, _, command)| *command)
                    .ok_or_else(|| {
                        error(
                            "RUNTIME_UNSUPPORTED",
                            "Automatic Runtime Setup is not available on this system.",
                        )
                    })?;
                self.install_script(install).await?
            }
            _ => {
                return Err(error(
                    "RUNTIME_UNSUPPORTED",
                    "Automatic Runtime Setup is not available on this system.",
                ));
            }
        };
        let auth = self
            .authorization()
            .await
            .ok_or_else(|| error("RUNTIME_MANUAL_INSTALL", MANUAL_AUTH))?;
        progress("Requesting system authorization", "authorization");
        if state == "engine_stopped" {
            progress("Starting Docker Engine", "start_engine");
        } else if state == "needs_group_membership" {
            progress("Checking Docker access", "check_access");
        }

        let (program, args): (_, &[&str]) = match auth {
            Authorization::Root => ("/bin/sh", &["-c", &script]),
            Authorization::Polkit => ("pkexec", &["/bin/sh", "-c", &script]),
            Authorization::Sudo => ("sudo", &["-n", "/bin/sh", "-c", &script]),
        };
        let install = state == "not_provisioned";
        let on_install = || progress("Installing Docker Engine", "install_engine");
        let status = if install {
            self.0
                .launch(program, args, INSTALL_TIMEOUT, Some(&on_install))
                .await?
        } else {
            self.0.launch(program, args, START_TIMEOUT, None).await?
        };
        if matches!(status, Some(126 | 127)) {
            return Err(error(
                "RUNTIME_AUTH_DECLINED",
                "Authentication was cancelled.",
            ));
        }
        if status != Some(0) {
            return Err(match state {
                "engine_stopped" => error(
                    "RUNTIME_START_FAILED",
                    "Docker Engine could not be started.",
                ),
                "needs_group_membership" => error(
                    "RUNTIME_PROVISION_FAILED",
                    "Docker access could not be updated.",
                ),
                _ => error(
                    "RUNTIME_PROVISION_FAILED",
                    "Docker Engine could not be installed.",
                ),
            });
        }
        if state == "needs_group_membership" {
            return Err(error(
                "RUNTIME_NEEDS_RELOGIN",
                "Docker access was updated. Log out and back in once so your user gains access, then return here.",
            ));
        }
        if install {
            progress("Starting Docker Engine", "start_engine");
        }
        progress("Checking Docker access", "check_access");
        match self.wait_for_socket(ENGINE, Duration::from_secs(90)).await {
            Socket::Ready => Ok(endpoint(ENGINE)),
            Socket::Denied => Err(error(
                "RUNTIME_NEEDS_RELOGIN",
                if install {
                    "Docker is installed and running. Log out and back in once so your user gains access, then return here."
                } else {
                    "Docker is running, but this desktop session cannot access it yet. Log out and back in once, then return here."
                },
            )),
            Socket::Unavailable => Err(error(
                "RUNTIME_START_FAILED",
                if install {
                    "Docker Engine was installed, but the daemon is not reachable yet."
                } else {
                    "Docker Engine did not become reachable."
                },
            )),
        }
    }

    async fn provision(
        &self,
        assessment: &Value,
        cancel: &CancellationToken,
        progress: &dyn Fn(&str, &str),
    ) -> Result<Value> {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(error("OP_CANCELED", "Canceled")),
            result = async {
                if assessment["state"] == "engine_stopped" && assessment["mode"] == "docker_desktop" {
                    self.start_desktop(progress).await
                } else {
                    self.start_native(assessment, progress).await
                }
            } => result
        }
    }
}

fn endpoint(path: &str) -> Value {
    json!({"endpoint":{"kind":"unix", "socketPath":path, "dockerHost":format!("unix://{path}")}})
}

impl Service {
    pub(super) async fn platform_assessment(&self, desktop_only: bool) -> Result<Value> {
        ensure!(
            !self.smoke,
            error(
                "RUNTIME_UNSUPPORTED",
                "Runtime Setup is disabled during smoke testing."
            )
        );
        Runtime(System).assess(desktop_only).await
    }

    pub(super) async fn platform_provision(
        &self,
        assessment: &Value,
        op: &Operation,
    ) -> Result<Value> {
        ensure!(
            !self.smoke,
            error(
                "RUNTIME_UNSUPPORTED",
                "Runtime Setup is disabled during smoke testing."
            )
        );
        Runtime(System)
            .provision(assessment, &op.cancel, &|message, phase| {
                op.runtime_progress(message, None, phase);
            })
            .await
    }
}
