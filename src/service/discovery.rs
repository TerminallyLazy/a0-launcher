//! Docker endpoint discovery and explicit runtime preferences.
//! Preserve reachable aliases with their daemon IDs. The first-run picker
//! groups daemon IDs, while operations bind to the exact selected endpoint.
mod candidates;
mod runtime;
#[cfg(test)]
mod tests;

use super::{
    Service, code, command,
    engine::{Engine, parse_host, status},
    error, now, public_error, run, text,
};
use anyhow::Result;
use candidates::Registry;
use futures_util::future::join_all;
use serde_json::{Value, json};
use std::{
    cell::{Cell, RefCell},
    time::Duration,
};
use tokio::{sync::Mutex, time::timeout};

const PROBE_TIMEOUT: Duration = Duration::from_millis(1500);
const WSL_TIMEOUT: Duration = Duration::from_secs(10);

fn platform() -> &'static str {
    match std::env::consts::OS {
        "macos" => "darwin",
        "windows" => "win32",
        other => other,
    }
}
fn architecture() -> &'static str {
    match std::env::consts::ARCH {
        "aarch64" => "arm64",
        "x86_64" => "x64",
        other => other,
    }
}
fn valid_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 160
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b":_.-".contains(&b))
}

#[derive(Default)]
struct Candidate {
    id: String,
    host: Value,
    provider: String,
    label: String,
    source: &'static str,
    available: bool,
    version: Option<String>,
    daemon_id: Option<String>,
    diagnostic: Value,
}

impl Candidate {
    fn public(&self, selected: &str) -> Value {
        json!({
            "id":self.id,"label":self.label,"provider":self.provider,
            "dockerHost":self.host["raw"],"source":self.source,"available":self.available,
            "isSelected":self.id==selected, "daemonId":self.daemon_id,
            "diagnosticCode":self.diagnostic["code"],"diagnosticMessage":self.diagnostic["message"]
        })
    }
    fn failure_priority(&self) -> u8 {
        match text(&self.diagnostic["code"]) {
            "INVALID_DOCKER_HOST" => 60,
            "PERMISSION_DENIED" => 50,
            "DAEMON_UNAVAILABLE" => 40,
            "UNAUTHORIZED" => 35,
            "DOCKER_ERROR" => 25,
            "DOCKER_NOT_FOUND" => 15,
            _ => 0,
        }
    }
    fn wsl(&self) -> bool {
        self.host["kind"] == "tcp" && self.host["host"] == "127.0.0.1" && self.host["port"] == 23750
    }
    async fn check(&mut self, limit: Duration) {
        let engine = match ping(&self.host, limit).await {
            Ok(engine) => engine,
            Err(e) => {
                self.available = false;
                self.diagnostic = if status(&e) == Some(401) {
                    json!({"code":"UNAUTHORIZED","message":"Unauthorized to access Docker daemon."})
                } else {
                    public_error(&e)
                };
                return;
            }
        };
        self.available = true;
        self.diagnostic = Value::Null;
        // Some compatible daemons omit version or daemon ID. A valid ping
        // remains useful for fallback, but cannot invent a picker choice.
        let (version, info) = tokio::join!(
            timeout(limit, engine.call("version", json!([]))),
            timeout(limit, engine.call("info", json!([])))
        );
        if let Ok(Ok(data)) = version {
            self.version = data["Version"]
                .as_str()
                .map(|s| s.chars().filter(|c| !c.is_control()).take(120).collect());
        }
        if let Ok(Ok(data)) = info {
            let id = text(&data["ID"]).trim();
            if id.len() <= 128 && valid_id(id) {
                self.daemon_id = Some(id.to_owned());
            }
        }
    }
}

async fn ping(host: &Value, limit: Duration) -> Result<Engine> {
    let engine = Engine::new(host)?;
    timeout(limit, engine.call("ping", json!([])))
        .await
        .map_err(|_| error("DAEMON_UNAVAILABLE", "Docker daemon is not reachable."))??;
    Ok(engine)
}

/// Startup verification deliberately bypasses discovery, contexts and WSL.
/// Starting one provider cannot be confirmed by a different running daemon.
pub(super) async fn probe(host: &str, limit: Duration) -> bool {
    !host.trim().is_empty() && ping(&parse_host(host), limit).await.is_ok()
}

fn environment(candidates: &[Candidate]) -> Value {
    let selected = candidates.iter().find(|item| item.available);
    let selected_id = selected.map(|item| item.id.as_str());
    // Preserve the highest-priority endpoint on equal diagnostics.
    let best = selected.or_else(|| {
        candidates
            .iter()
            .rev()
            .max_by_key(|item| item.failure_priority())
    });
    let empty = Candidate {
        host: parse_host(""),
        ..Default::default()
    };
    let target = best.unwrap_or(&empty);
    json!({
        "platform":platform(),"arch":architecture(),
        "dockerHost":target.host,"dockerAvailable":target.available,
        "dockerFlavor":target.provider,"daemonVersion":target.version,
        "diagnosticCode":target.diagnostic["code"],
        "diagnosticMessage":target.diagnostic["message"],
        "diagnosticDetails":Value::Null,
        "runtimeCandidates":candidates.iter().map(|item|item.public(selected_id.unwrap_or_default())).collect::<Vec<_>>(),
        "selectedRuntimeEndpointId":selected_id
    })
}

pub(super) fn normalize_assessment(assessment: &Value, env: &Value) -> Value {
    let detail = assessment["detail"]
        .as_str()
        .unwrap_or("Automatic Runtime Setup is not available.");
    let mut state = assessment["state"].as_str().unwrap_or("unsupported");
    if state == "unsupported" {
        let reason = detail.to_ascii_lowercase();
        if reason.contains("user needs docker access") || reason.contains("not in the docker group")
        {
            state = "needs_group_membership";
        }
    }
    let action = match state {
        "not_provisioned" | "needs_group_membership" => "install",
        "engine_stopped" => "start",
        "manual_install" | "unsupported" => "manual",
        "needs_relogin" => "refresh",
        _ => "",
    };
    let mut runtime = json!({
        "platform":platform(),"state":state,"detail":detail,
        "dockerFlavor":env["dockerFlavor"].as_str(),"dockerHost":env["dockerHost"]["raw"].as_str(),
        "selectedRuntimeEndpointId":env["selectedRuntimeEndpointId"].as_str(),
        "runtimeCandidates":env["runtimeCandidates"].as_array().map(Vec::as_slice).unwrap_or_default(),
        "canProvision":assessment["canProvision"]==true||matches!(action,"install"|"start"),
        "action":action
    });
    for key in [
        "mode",
        "distro",
        "setupActionLabel",
        "packageManager",
        "manualCommand",
        "manualUrl",
    ] {
        if assessment[key].is_string() {
            runtime[key] = assessment[key].clone();
        }
    }
    for key in ["requiresAdmin", "requiresRestart"] {
        if assessment[key].is_boolean() {
            runtime[key] = assessment[key].clone();
        }
    }
    if let Some(packages) = assessment["manualPackages"].as_array() {
        runtime["manualPackages"] =
            Value::Array(packages.iter().filter(|v| v.is_string()).cloned().collect());
    }
    runtime
}

pub(super) fn ready(env: &Value) -> Value {
    normalize_assessment(&json!({"state":"ready","detail":"Runtime is ready."}), env)
}

#[derive(Default)]
pub(super) struct Discovery {
    // Hold only this dedicated async lock over probes. Select/refresh never
    // interleave a new preference with a stale in-flight cache publication.
    gate: Mutex<()>,
    revision: Cell<u64>,
    cached: RefCell<Option<(Value, Engine)>>,
}

impl Service {
    async fn inspect_endpoints(&self) -> Value {
        let preference = self
            .store("readRuntimeEndpointPreference", json!([]))
            .await
            .unwrap_or_default();
        let explicit = std::env::var("DOCKER_HOST").unwrap_or_default();
        let contexts = candidates::contexts().await;
        let mut registry = Registry::new(&preference, &explicit, &contexts);
        let home = dirs::home_dir();
        registry.platform(
            platform(),
            home.as_deref().and_then(|p| p.to_str()).unwrap_or_default(),
            &candidates::runtime_dir(),
        );
        let mut entries = registry.entries;
        // Synced profiles or contexts can include socket transports that
        // cannot exist on this OS. Never let one mask a failed local probe.
        entries.retain(|entry| match text(&entry.host["kind"]) {
            "unix" => cfg!(unix),
            "npipe" => cfg!(windows),
            _ => true,
        });
        join_all(entries.iter_mut().map(|candidate| async move {
            let limit = if cfg!(windows) && candidate.wsl() {
                #[cfg(windows)]
                if matches!(candidate.source, "preference" | "env" | "active_context") {
                    let _ = self.prepare_wsl_proxy(false).await;
                }
                WSL_TIMEOUT
            } else {
                PROBE_TIMEOUT
            };
            candidate.check(limit).await;
        }))
        .await;

        #[cfg(windows)]
        {
            let running_only = entries.iter().any(|candidate| candidate.available);
            // Do not cold-start dormant WSL distributions when a working
            // alternative is available. A running independent WSL Engine can
            // still be offered beside a running Docker Desktop instance.
            if let Some(candidate) = entries
                .iter_mut()
                .find(|candidate| candidate.wsl() && candidate.source == "known_socket")
            {
                let _ = self.prepare_wsl_proxy(running_only).await;
                candidate.check(WSL_TIMEOUT).await;
            }
        }
        environment(&entries)
    }

    pub(super) fn reset_discovery(&self) {
        self.discovery
            .revision
            .set(self.discovery.revision.get().wrapping_add(1));
        self.discovery.cached.borrow_mut().take();
    }

    pub(super) async fn endpoint(&self, force: bool) -> Result<(Value, Engine)> {
        if self.smoke {
            return Err(error(
                "DAEMON_UNAVAILABLE",
                "Docker is disabled during smoke testing.",
            ));
        }
        let state = &self.discovery;
        let revision = state.revision.get();
        let _guard = state.gate.lock().await;
        if (!force || state.revision.get() != revision)
            && let Some(cached) = state.cached.borrow().clone()
        {
            return Ok(cached);
        }
        loop {
            let before = state.revision.get();
            let env = self.inspect_endpoints().await;
            if state.revision.get() != before {
                continue;
            }
            let mut adapter = env.clone();
            adapter["imageRepo"] = self.image_repo.clone().into();
            let engine = Engine::new(&adapter)?;
            state.revision.set(before.wrapping_add(1));
            *state.cached.borrow_mut() = Some((env.clone(), engine.clone()));
            return Ok((env, engine));
        }
    }

    pub(super) async fn discover(&self, force: bool) -> Result<Value> {
        Ok(self.endpoint(force).await?.0)
    }
    pub(super) async fn engine(&self) -> Result<Engine> {
        Ok(self.endpoint(false).await?.1)
    }

    pub(super) async fn runtime_diagnostics(&self, env: &Value) -> Value {
        let result = async {
            if self.smoke {
                return Err(error(
                    "DAEMON_UNAVAILABLE",
                    "Docker is disabled during smoke testing.",
                ));
            }
            let engine = Engine::new(env)?;
            timeout(
                Duration::from_secs(5),
                engine.call("getRuntimeDiagnostics", json!([])),
            )
            .await
            .map_err(|_| {
                error(
                    "DAEMON_UNAVAILABLE",
                    "Docker runtime diagnostics timed out.",
                )
            })?
        }
        .await;
        match result {
            Ok(data) => data,
            Err(e) => json!({
                "checkedAt":now(),"reachable":false,"dockerHost":env["dockerHost"]["raw"],
                "dockerHostKind":env["dockerHost"]["kind"], "dockerFlavor":env["dockerFlavor"],
                "diagnosticCode":code(&e),"diagnosticMessage":public_error(&e)["message"]
            }),
        }
    }
}
