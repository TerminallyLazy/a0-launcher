//! Build and inspect the single workspace mount owned by the Launcher.
//! Keep host-native paths in labels even when the daemon uses WSL paths.
mod inspect;
#[cfg(test)]
mod tests;

use super::{Service, dashboard::array, engine::Engine, error, specs, store, text};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::{
    io::ErrorKind,
    path::{Path, PathBuf},
};
use tokio::fs;

pub(super) use inspect::{from_inspect, host_path};

pub(super) const TARGET: &str = "/a0/usr";
const HOST: &str = "host_directory";
const VOLUME: &str = "named_volume";
const EPHEMERAL: &str = "ephemeral";
const CUSTOM: &str = "custom_mount";
const MODE: &str = "a0.launcher.storage.mode";
const PERSISTENT: &str = "a0.launcher.storage.persistent";
const LEGACY: &str = "a0.launcher.storage.legacy";
const MOUNT_TARGET: &str = "a0.launcher.storage.target";
const HOST_PATH: &str = "a0.launcher.storage.hostPath";
const VOLUME_NAME: &str = "a0.launcher.storage.volumeName";

fn unavailable() -> anyhow::Error {
    error(
        "WORKSPACE_FOLDER_UNAVAILABLE",
        "Choose a writable workspace folder and try again.",
    )
}

fn nonempty(value: &Value) -> Option<&str> {
    value.as_str().map(str::trim).filter(|v| !v.is_empty())
}

fn folder_name(input: &str, fallback: &str) -> String {
    let name = specs::sanitize_name(input, fallback);
    if matches!(name.as_str(), "." | "..") {
        fallback.to_owned()
    } else {
        name
    }
}

fn volume_name(input: &str, fallback: &str) -> String {
    let mut output = String::new();
    let mut dash = false;
    for c in input.trim().chars() {
        if c.is_ascii_alphanumeric() || "_.-".contains(c) {
            if dash {
                output.push('-');
            }
            output.push(c);
            dash = false;
        } else {
            dash = true;
        }
    }
    let clean = output.trim_matches('-');
    if !clean
        .as_bytes()
        .first()
        .is_some_and(u8::is_ascii_alphanumeric)
    {
        return fallback.to_owned();
    }
    // The normalized alphabet is ASCII.
    clean[..clean.len().min(128)].to_owned()
}

pub(super) fn storage_override(raw: &Value) -> Value {
    let mode = match nonempty(&raw["storageMode"]).or_else(|| nonempty(&raw["mode"])) {
        Some(v @ (VOLUME | EPHEMERAL)) => v,
        Some(_) => HOST,
        None => "",
    };
    let host_root = text(&raw["hostRoot"]).trim_matches(' ');
    let path_mode = match nonempty(&raw["hostPathMode"]) {
        Some("exact") => "exact",
        Some(_) => "per_instance",
        None => "",
    };
    let volume = nonempty(&raw["volumeName"])
        .map(|v| volume_name(v, "a0-launcher-workspace"))
        .unwrap_or_default();
    if mode.is_empty() && host_root.is_empty() && path_mode.is_empty() && volume.is_empty() {
        return Value::Null;
    }
    json!({"mode":mode,"hostRoot":host_root,"hostPathMode":path_mode,"volumeName":volume})
}

fn expand_root(raw: &str) -> Result<PathBuf> {
    ensure!(
        raw.chars().count() <= 512 && !raw.chars().any(char::is_control),
        unavailable()
    );
    let expanded = if raw == "~" || raw.starts_with("~/") || raw.starts_with("~\\") {
        let mut home = dirs::home_dir().ok_or_else(unavailable)?;
        if let Some(suffix) = raw.get(2..) {
            let suffix = Path::new(suffix.trim_start_matches(['/', '\\']));
            ensure!(suffix.is_relative(), unavailable());
            home.push(suffix);
        }
        home
    } else {
        PathBuf::from(raw)
    };
    let result = std::path::absolute(expanded).map_err(|_| unavailable())?;
    ensure!(result.to_str().is_some(), unavailable());
    Ok(result)
}

// An exact workspace preference can name the source itself. In that case a
// normal clone must be a sibling. Creating a child would make the archive
// include its destination (and could re-introduce categories the user excluded).
async fn clone_root(root: PathBuf, source: &Path) -> Result<PathBuf> {
    ensure!(
        source.is_absolute()
            && !source
                .components()
                .any(|c| c == std::path::Component::ParentDir),
        unavailable()
    );
    let real_source = match fs::symlink_metadata(source).await {
        Ok(meta) if meta.is_dir() => fs::canonicalize(source).await.map_err(|_| unavailable())?,
        // A repository mounted at /a0 need not have created usr yet. Resolve
        // the existing parent only for a genuinely absent leaf, never a link.
        Err(e) if e.kind() == ErrorKind::NotFound && source.ends_with("usr") => {
            let parent = source.parent().ok_or_else(unavailable)?;
            fs::canonicalize(parent)
                .await
                .map_err(|_| unavailable())?
                .join("usr")
        }
        _ => return Err(unavailable()),
    };
    for ancestor in root.ancestors() {
        let real = match fs::canonicalize(ancestor).await {
            Ok(path) => path,
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(_) => return Err(unavailable()),
        };
        let resolved = real.join(root.strip_prefix(ancestor).map_err(|_| unavailable())?);
        if !resolved.starts_with(&real_source) {
            return Ok(root);
        }
        let parent = source
            .parent()
            .filter(|p| p.parent().is_some())
            .ok_or_else(unavailable)?;
        let real_parent = fs::canonicalize(parent).await.map_err(|_| unavailable())?;
        ensure!(!real_parent.starts_with(&real_source), unavailable());
        return Ok(parent.to_owned());
    }
    Err(unavailable())
}

// mkdir, never exists-then-create. A colliding slug must not inherit an
// existing workspace, even if several creation requests arrive together.
async fn allocate(root: &Path, name: &str) -> Result<PathBuf> {
    for i in 1..=1000 {
        let path = if i == 1 {
            root.join(name)
        } else {
            root.join(format!("{name}-{i}"))
        };
        match fs::create_dir(&path).await {
            Ok(()) => {
                let usr = path.join("usr");
                fs::create_dir(&usr).await.map_err(|_| unavailable())?;
                return Ok(usr);
            }
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(_) => return Err(unavailable()),
        }
    }
    Err(error(
        "WORKSPACE_FOLDER_UNAVAILABLE",
        "No available workspace folder name.",
    ))
}

impl Service {
    pub(super) async fn resolve_storage(&self, options: &Value) -> Result<Value> {
        let prefs = if options["preferences"].is_object() {
            store::normalize_storage_preferences(&options["preferences"])
        } else {
            self.store("readStoragePreferences", json!([])).await?
        };
        let selection = storage_override(&options["override"]);
        let setting = |key: &str| nonempty(&selection[key]).unwrap_or_else(|| text(&prefs[key]));
        let mode = setting("mode");
        let mut result =
            json!({"mode":mode,"target":TARGET,"persistent":mode!=EPHEMERAL,"legacy":false});
        if mode == EPHEMERAL {
            return Ok(result);
        }
        let name = nonempty(&options["instanceName"]);
        let container = nonempty(&options["containerName"]);
        let base = folder_name(
            container.or(name).unwrap_or("agent-zero"),
            "agent-zero-workspace",
        );
        if mode == VOLUME {
            let volume = nonempty(&selection["volumeName"])
                .map(str::to_owned)
                .unwrap_or_else(|| {
                    // Leave room for the per-container suffix even with a long prefix.
                    let prefix = text(&prefs["volumePrefix"]);
                    let prefix = &prefix[..prefix.len().min(128 - base.len() - 5)];
                    volume_name(
                        &format!("{prefix}-{base}-usr"),
                        &format!("a0-launcher-{base}-usr"),
                    )
                });
            result["volumeName"] = json!(volume);
            result["mount"] = json!({"Type":"volume","Source":volume,"Target":TARGET});
            return Ok(result);
        }
        let custom_root = text(&selection["hostRoot"]);
        let root = expand_root(if custom_root.is_empty() {
            text(&prefs["hostRoot"])
        } else {
            custom_root
        })?;
        let path_mode = setting("hostPathMode");
        let root = if let Some(source) = nonempty(&options["sourcePath"]) {
            ensure!(path_mode == "per_instance", unavailable());
            clone_root(root, Path::new(source)).await?
        } else {
            root
        };
        fs::create_dir_all(&root).await.map_err(|_| unavailable())?;
        let path = if path_mode == "exact" {
            root.clone()
        } else {
            allocate(&root, &folder_name(name.unwrap_or(""), &base)).await?
        };
        result["hostRoot"] = json!(root);
        result["hostPathMode"] = json!(path_mode);
        result["hostPath"] = json!(path);
        result["mount"] = json!({"Type":"bind","Source":path,"Target":TARGET});
        Ok(result)
    }
}

fn wsl_source(host: &str) -> Option<String> {
    let (drive, rest) = host.split_once(':')?;
    if drive.len() != 1
        || !drive.as_bytes()[0].is_ascii_alphabetic()
        || !rest.starts_with(['\\', '/'])
    {
        return None;
    }
    let relative = rest
        .split(['\\', '/'])
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("/");
    Some(format!("/mnt/{}/{relative}", drive.to_ascii_lowercase()))
}

fn wsl(engine: &Engine) -> bool {
    let env = engine.environment();
    let endpoint = &env["dockerHost"];
    env["dockerFlavor"] == "wsl_engine"
        || (endpoint["kind"] == "tcp"
            && endpoint["host"] == "127.0.0.1"
            && endpoint["port"] == 23750)
}

fn targets_workspace(mount: &Value) -> bool {
    nonempty(&mount["Target"])
        .or_else(|| nonempty(&mount["Destination"]))
        .is_some_and(|p| p.trim_end_matches('/') == TARGET)
}

fn bind_targets_workspace(bind: &Value) -> bool {
    // Read from the right to handle drive letters in Windows source paths.
    let Some((rest, last)) = text(bind).rsplit_once(':') else {
        return false;
    };
    last.trim_end_matches('/') == TARGET
        || (!last.contains('/')
            && rest
                .rsplit_once(':')
                .is_some_and(|(_, target)| target.trim_end_matches('/') == TARGET))
}

pub(super) fn has_custom_mount(host: &Value) -> bool {
    array(&host["Mounts"]).iter().any(targets_workspace)
        || array(&host["Binds"]).iter().any(bind_targets_workspace)
}

pub(super) fn strip_mounts(host: &mut Value) {
    if let Some(mounts) = host.get_mut("Mounts").and_then(Value::as_array_mut) {
        mounts.retain(|mount| !targets_workspace(mount));
    }
    if let Some(binds) = host.get_mut("Binds").and_then(Value::as_array_mut) {
        binds.retain(|entry| !bind_targets_workspace(entry));
    }
}

pub(super) fn apply(
    create: &mut Value,
    storage: &Value,
    skip_if_custom: bool,
    engine: &Engine,
) -> Result<()> {
    ensure!(create.is_object());
    if create["HostConfig"].is_null() {
        create["HostConfig"] = json!({});
    }
    if create["Labels"].is_null() {
        create["Labels"] = json!({});
    }
    ensure!(create["HostConfig"].is_object() && create["Labels"].is_object());
    let custom = skip_if_custom && has_custom_mount(&create["HostConfig"]);
    if !custom {
        ensure!(storage.is_object());
        let host = &mut create["HostConfig"];
        strip_mounts(host);
        if let Some(mut mount) = storage.get("mount").filter(|m| m.is_object()).cloned() {
            ensure!(mount["Target"] == TARGET);
            if mount["Type"] == "bind"
                && wsl(engine)
                && let Some(source) = wsl_source(text(&mount["Source"]))
            {
                mount["Source"] = source.into();
            }
            if host["Mounts"].is_null() {
                host["Mounts"] = json!([]);
            }
            host["Mounts"]
                .as_array_mut()
                .ok_or_else(unavailable)?
                .push(mount);
        }
    }
    // A clone may inherit labels from a different kind of workspace.
    let labels = &mut create["Labels"];
    if let Some(map) = labels.as_object_mut() {
        for key in [HOST_PATH, VOLUME_NAME, LEGACY] {
            map.remove(key);
        }
    }
    labels[MOUNT_TARGET] = TARGET.into();
    labels[MODE] = if custom {
        CUSTOM.into()
    } else {
        storage["mode"].clone()
    };
    labels[PERSISTENT] = (custom || storage["persistent"] == true).to_string().into();
    if !custom {
        labels[LEGACY] = (storage["legacy"] == true).to_string().into();
        for (key, field) in [(HOST_PATH, "hostPath"), (VOLUME_NAME, "volumeName")] {
            if let Some(value) = nonempty(&storage[field]) {
                labels[key] = value.into();
            }
        }
    }
    Ok(())
}
