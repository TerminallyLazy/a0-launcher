//! Decisions for the startup gate. Only a saved local choice enters setup.
//! Returning users may always open the same recovery view explicitly.
use super::*;

pub(super) fn has_instances(data: &Value) -> bool {
    list(&data["containers"]).iter().any(|v| {
        let name = txt(&v["containerName"]);
        v["role"] != "retained"
            && v["labels"]["a0.launcher.role"] != "retained"
            && !name.starts_with("a0-svc-retained__")
            && (!name.is_empty() || !txt(&v["containerId"]).is_empty())
    }) || list(&data["remoteInstances"])
        .iter()
        .any(|v| !txt(&v["id"]).is_empty() && !txt(&v["url"]).is_empty())
}

pub(super) fn automatic(data: &Value, handed_off: bool) -> bool {
    data["stateLoaded"] == true
        && !has_instances(data)
        && (data["onboarding"] == "new" || (data["onboarding"] == "local" && !handed_off))
}

pub(super) fn ready(data: &Value) -> bool {
    data["stateLoaded"] == true
        && (data["dockerAvailable"] == true || data["runtime"]["state"] == "ready")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Stage {
    Welcome,
    Setup,
    Ready,
}

pub(super) fn stage(data: &Value, m: &Model) -> Stage {
    if !m.running()
        && ((!m.requested && data["onboarding"] == "new") || (m.choosing && m.first(data)))
    {
        Stage::Welcome
    } else if !m.running() && ready(data) {
        Stage::Ready
    } else {
        Stage::Setup
    }
}

pub(super) fn title<'a>(data: &'a Value, m: &'a Model) -> &'a str {
    match stage(data, m) {
        Stage::Welcome => "Welcome to Agent Zero",
        Stage::Ready if m.progress["status"] == "failed" => "Runtime Setup failed",
        Stage::Ready => "Runtime ready",
        Stage::Setup if m.progress["status"] == "failed" => "Runtime Setup failed",
        Stage::Setup if m.running() => "Setting up Agent Zero",
        Stage::Setup => {
            let runtime = &data["runtime"];
            match txt(&runtime["state"]) {
                "engine_stopped" if kind(runtime) == "docker_desktop" => {
                    "Docker Desktop is not running"
                }
                "manual_install" | "unsupported" => "Manual Runtime Setup",
                "needs_relogin" => "Finish Docker access setup",
                _ => "Set up Agent Zero",
            }
        }
    }
}

pub(super) fn kind(runtime: &Value) -> &'static str {
    let mode = txt(&runtime["mode"]);
    // A failed probe can name Desktop even when setup selected WSL or Colima.
    if mode == "docker_desktop" || (mode.is_empty() && runtime["dockerFlavor"] == "docker_desktop")
    {
        return "docker_desktop";
    }
    match mode {
        "wsl_feature" | "wsl_distribution" | "wsl_engine" | "wsl_bridge_dependency" => {
            "windows_wsl"
        }
        "colima" => "macos_colima",
        _ => match txt(&runtime["platform"]) {
            "win32" | "windows" => "windows_wsl",
            "darwin" | "macos" => "macos_colima",
            "linux" => "linux",
            _ if runtime["packageManager"].is_string() => "linux",
            _ => "generic",
        },
    }
}

fn phase(runtime: &Value) -> &'static str {
    match txt(&runtime["state"]) {
        "engine_stopped" if kind(runtime) == "docker_desktop" => "desktop_stopped",
        "needs_relogin" | "needs_group_membership" => "check_access",
        "manual_install" | "unsupported" => "check_runtime",
        _ if runtime["mode"] == "wsl_distribution" => "install_ubuntu",
        _ if runtime["mode"] == "wsl_bridge_dependency" => "start_bridge",
        "engine_stopped" => match kind(runtime) {
            "macos_colima" => "start_runtime",
            "windows_wsl" => "start_wsl_engine",
            _ => "start_engine",
        },
        _ => "check_runtime",
    }
}

pub(super) fn steps(runtime: &Value, event: &Value) -> Value {
    if !list(&event["steps"]).is_empty() && event["status"] != "completed" {
        return event["steps"].clone();
    }
    let status = match txt(&event["status"]) {
        "running" => "running",
        "failed" => "failed",
        _ => "current",
    };
    crate::service::runtime_steps(kind(runtime), phase(runtime), status)
}

pub(super) fn detail(runtime: &Value, event: &Value) -> String {
    if event["status"] == "failed" && !txt(&event["error"]).is_empty() {
        return txt(&event["error"]).into();
    }
    if event["status"] == "running" || event["status"] == "completed" {
        for key in ["detail", "message"] {
            if !txt(&event[key]).is_empty() {
                return txt(&event[key]).into();
            }
        }
    }
    match txt(&runtime["detail"]) {
        "" => "Agent Zero needs a local container runtime to start an Instance.",
        value => value,
    }
    .into()
}

// Only official guides already provided by platform assessments are clickable.
// Manual command text stays selectable and is never sent to a process.
pub(super) fn guide(runtime: &Value) -> Option<&'static str> {
    match txt(&runtime["manualUrl"]) {
        "https://learn.microsoft.com/windows/wsl/install" => {
            Some("https://learn.microsoft.com/windows/wsl/install")
        }
        "https://learn.microsoft.com/windows/wsl/install-on-server" => {
            Some("https://learn.microsoft.com/windows/wsl/install-on-server")
        }
        "https://docs.docker.com/engine/install/ubuntu/" => {
            Some("https://docs.docker.com/engine/install/ubuntu/")
        }
        "https://docs.docker.com/engine/install/" => {
            Some("https://docs.docker.com/engine/install/")
        }
        "" if runtime["platform"] == "linux" && runtime["state"] == "manual_install" => {
            Some("https://docs.docker.com/engine/install/")
        }
        _ => None,
    }
}

pub(super) fn provision_label(runtime: &Value) -> Option<&str> {
    if runtime["canProvision"] != true
        || matches!(
            txt(&runtime["state"]),
            "needs_relogin" | "manual_install" | "unsupported" | "ready"
        )
    {
        return None;
    }
    match txt(&runtime["action"]) {
        "start" if kind(runtime) == "docker_desktop" => Some("Start Docker Desktop"),
        "start" => Some("Continue"),
        "install" => Some(match txt(&runtime["setupActionLabel"]) {
            "" | "Setup Agent Zero" | "Continue Setup" => "Continue",
            value => value,
        }),
        _ => None,
    }
}

#[derive(Debug)]
pub(super) struct Endpoint {
    pub(super) id: String,
    pub(super) label: String,
    pub(super) selected: bool,
    pub(super) startable: bool,
}

pub(super) fn endpoints(data: &Value) -> Vec<Endpoint> {
    let runtime = &data["runtime"];
    let source = runtime["runtimeCandidates"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_else(|| list(&data["environment"]["runtimeCandidates"]));
    let mut by_daemon = std::collections::HashMap::new();
    let mut options: Vec<Endpoint> = Vec::new();
    for candidate in source {
        let id = txt(&candidate["id"]);
        let daemon = txt(&candidate["daemonId"]);
        let startable = candidate["provider"] == "docker_desktop"
            && candidate["available"] == false
            && candidate["state"] == "engine_stopped"
            && candidate["startable"] == true;
        if id.is_empty() || (!startable && (candidate["available"] != true || daemon.is_empty())) {
            continue;
        }
        let label = match txt(&candidate["label"]) {
            "" => "Container runtime",
            value => value,
        };
        let option = Endpoint {
            id: id.into(),
            label: if startable {
                format!("{label} (stopped)")
            } else {
                label.to_owned()
            },
            selected: candidate["isSelected"] == true || runtime["selectedRuntimeEndpointId"] == id,
            startable,
        };
        let identity = if startable { None } else { Some(daemon) };
        if let Some(&i) = by_daemon.get(&identity) {
            if option.selected {
                options[i] = option;
            }
        } else {
            by_daemon.insert(identity, options.len());
            options.push(option);
        }
    }
    if options.len() < 2 {
        options.clear();
    }
    options
}

pub(super) fn selected<'a>(options: &'a [Endpoint], id: &str) -> Option<&'a Endpoint> {
    options
        .iter()
        .find(|v| v.id == id)
        .or_else(|| options.iter().find(|v| v.selected))
        .or_else(|| options.first())
}
