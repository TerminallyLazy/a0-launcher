//! Build one ordered registry for probes, diagnostics and user preferences.
//! Never use a context name, provider label or a socket's existence as proof
//! that an engine is running.
use super::{Candidate, command, parse_host, run, text};
use futures_util::{StreamExt, stream};
use serde_json::Value;
use std::{collections::HashSet, time::Duration};

const CONTEXT_TIMEOUT: Duration = Duration::from_millis(1200);

fn provider(host: &str, hint: &str) -> &'static str {
    let raw = format!("{host} {hint}").to_ascii_lowercase();
    if raw.contains("orbstack") {
        "orbstack"
    } else if raw.contains("rancher") || raw.contains("/.rd/") {
        "rancher_desktop"
    } else if raw.contains("podman") {
        "podman"
    } else if raw.contains("colima") {
        "colima"
    } else if raw.contains("desktop")
        || raw.contains("/.docker/run/docker.sock")
        || raw.contains("npipe:")
    {
        "docker_desktop"
    } else if raw.contains("127.0.0.1:23750") {
        "wsl_engine"
    } else {
        "docker_engine"
    }
}

fn label(provider: &str) -> &'static str {
    match provider {
        "orbstack" => "OrbStack",
        "rancher_desktop" => "Rancher Desktop",
        "podman" => "Podman",
        "colima" => "Colima",
        "docker_desktop" => "Docker Desktop",
        "wsl_engine" => "Agent Zero local runtime",
        "docker_engine" => "Docker Engine",
        _ => "Container runtime",
    }
}

fn id(provider: &str, host: &str) -> String {
    let mut key = String::new();
    for ch in format!("{provider}-{host}").chars() {
        if ch.is_ascii_alphanumeric() {
            key.push(ch.to_ascii_lowercase());
        } else if !key.is_empty() && !key.ends_with('-') {
            key.push('-');
        }
    }
    key.truncate(key.trim_end_matches('-').len().min(96));
    format!("runtime-{key}")
}

fn host_key(host: &Value) -> Option<String> {
    let kind = text(&host["kind"]);
    match kind {
        "npipe" | "unix" => Some(format!("{kind}:{}", text(&host["socketPath"]))),
        "tcp" | "https" | "http" => {
            Some(format!("{kind}:{}:{}", text(&host["host"]), host["port"]))
        }
        _ => None,
    }
}

#[derive(Default)]
pub(super) struct Registry {
    keys: HashSet<String>,
    ids: HashSet<String>,
    pub(super) entries: Vec<Candidate>,
}

impl Registry {
    fn add(&mut self, raw: &str, kind: &str, display: &str, source: &'static str, saved_id: &str) {
        let raw = raw.trim();
        let host = parse_host(raw);
        let Some(key) = host_key(&host) else { return };
        if !self.keys.insert(key) {
            return;
        }
        let provider = if kind.is_empty() {
            provider(raw, display)
        } else {
            kind
        };
        let display = if display.is_empty() {
            label(provider)
        } else {
            display
        };
        let mut endpoint_id = if super::valid_id(saved_id) {
            saved_id.into()
        } else {
            id(provider, raw)
        };
        if !self.ids.insert(endpoint_id.clone()) {
            // Long provider paths and paths differing only in punctuation
            // can share the old slug. Never let one choice select the other.
            let base = id(provider, raw);
            for n in 2.. {
                endpoint_id = format!("{base}-{n}");
                if self.ids.insert(endpoint_id.clone()) {
                    break;
                }
            }
        }
        self.entries.push(Candidate {
            id: endpoint_id,
            host,
            provider: provider.chars().take(64).collect(),
            label: display
                .chars()
                .filter(|c| !c.is_control())
                .take(120)
                .collect(),
            source,
            ..Candidate::default()
        });
    }
    pub(super) fn new(preference: &Value, explicit: &str, contexts: &[Value]) -> Self {
        let mut registry = Self::default();
        registry.add(
            text(&preference["dockerHost"]),
            text(&preference["provider"]).trim(),
            text(&preference["label"]).trim(),
            "preference",
            text(&preference["id"]).trim(),
        );
        registry.add(explicit, "", "Environment runtime", "env", "");
        for active in [true, false] {
            for entry in contexts {
                let current =
                    entry["Current"] == true || entry["current"] == true || entry["active"] == true;
                if current != active {
                    continue;
                }
                let raw = [
                    &entry["Endpoints"]["docker"]["Host"],
                    &entry["endpoints"]["docker"]["host"],
                    &entry["dockerHost"],
                ]
                .into_iter()
                .map(text)
                .find(|s| !s.is_empty())
                .unwrap_or_default();
                let name = entry["Name"]
                    .as_str()
                    .or_else(|| entry["name"].as_str())
                    .filter(|name| !name.is_empty())
                    .unwrap_or("Docker context");
                let display = if active {
                    format!("{name} (current)")
                } else {
                    name.to_owned()
                };
                registry.add(
                    raw,
                    provider(raw, name),
                    &display,
                    if active {
                        "active_context"
                    } else {
                        "docker_context"
                    },
                    "",
                );
            }
        }
        registry
    }

    pub(super) fn platform(&mut self, platform: &str, home: &str, runtime: &str) {
        let mut add =
            |raw: &str, kind: &str, display: &str| self.add(raw, kind, display, "known_socket", "");
        match platform {
            "darwin" => {
                if !home.is_empty() {
                    for (suffix, kind, display) in [
                        (".orbstack/run/docker.sock", "orbstack", ""),
                        (".colima/a0/docker.sock", "colima", ""),
                        (".colima/default/docker.sock", "colima", "Colima default"),
                        (".docker/run/docker.sock", "docker_desktop", ""),
                        (".rd/docker.sock", "rancher_desktop", ""),
                        (
                            ".local/share/containers/podman/machine/podman-machine-default/podman.sock",
                            "podman",
                            "",
                        ),
                        (
                            ".local/share/containers/podman/machine/qemu/podman.sock",
                            "podman",
                            "",
                        ),
                    ] {
                        add(&format!("unix://{home}/{suffix}"), kind, display);
                    }
                }
                add("unix:///var/run/docker.sock", "docker_engine", "");
            }
            "win32" => {
                add("npipe:////./pipe/docker_engine", "docker_desktop", "");
                add("tcp://127.0.0.1:23750", "wsl_engine", "");
            }
            "linux" => {
                add("unix:///var/run/docker.sock", "docker_engine", "");
                if !home.is_empty() {
                    add(
                        &format!("unix://{home}/.docker/desktop/docker.sock"),
                        "docker_desktop",
                        "",
                    );
                }
                if !runtime.is_empty() {
                    add(
                        &format!("unix://{runtime}/docker.sock"),
                        "docker_engine",
                        "Rootless Docker",
                    );
                    add(
                        &format!("unix://{runtime}/podman/podman.sock"),
                        "podman",
                        "",
                    );
                }
                if !home.is_empty() {
                    add(
                        &format!("unix://{home}/.rd/docker.sock"),
                        "rancher_desktop",
                        "",
                    );
                }
            }
            _ => {}
        }
    }
}

async fn docker_context(args: &[&str]) -> Option<String> {
    let mut cmd = command("docker");
    cmd.arg("context").args(args);
    let out = run(&mut cmd, CONTEXT_TIMEOUT, 1024 * 1024).await.ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8(out.stdout).ok()
}

async fn inspect(name: &str, current: &str) -> Vec<Value> {
    let Some(result) = docker_context(&["inspect", name]).await else {
        return vec![];
    };
    let Ok(data) = serde_json::from_str::<Value>(&result) else {
        return vec![];
    };
    let entries = match data {
        Value::Array(items) => items,
        other => vec![other],
    };
    entries
        .into_iter()
        .filter(Value::is_object)
        .take(1)
        .map(|mut entry| {
            entry["Current"] = Value::Bool(entry["Current"] == true || entry["Name"] == current);
            entry
        })
        .collect()
}

pub(super) async fn contexts() -> Vec<Value> {
    let Some(current) = docker_context(&["show"]).await else {
        return vec![];
    };
    let current = current.trim();
    let list = docker_context(&["ls", "--format", "{{.Name}}"])
        .await
        .unwrap_or_default();
    let mut names = HashSet::new();
    let include_current = (!list.lines().any(|line| line.trim() == current)).then_some(current);
    let unique = include_current
        .into_iter()
        .chain(list.lines())
        .map(|name| name.trim().trim_start_matches('*').trim())
        .filter(|name| {
            !name.is_empty()
                && name.len() <= 512
                && !name.starts_with('-')
                && !name.chars().any(char::is_control)
                && names.insert(*name)
        })
        .take(24);
    // Slow or unreadable contexts must not prevent discovery of local sockets.
    stream::iter(unique)
        .map(|name| inspect(name, current))
        .buffered(4)
        .collect::<Vec<_>>()
        .await
        .into_iter()
        .flatten()
        .collect()
}

pub(super) fn runtime_dir() -> String {
    let dir = std::env::var("XDG_RUNTIME_DIR").unwrap_or_default();
    if std::path::Path::new(&dir).is_absolute() {
        return dir;
    }
    #[cfg(target_os = "linux")]
    {
        // SAFETY: getuid has no preconditions and does not touch user memory.
        let uid = unsafe { libc::getuid() };
        format!("/run/user/{uid}")
    }
    #[cfg(not(target_os = "linux"))]
    String::new()
}
