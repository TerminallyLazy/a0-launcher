//! Serialized profile changes, backed by the existing docker_manager files.
//! The operation names are a private service interface, never renderer IPC.
mod credentials;
mod instances;
mod preferences;
#[cfg(test)]
mod tests;

use super::{Service, error, host_access, now, text};
use anyhow::{Result, bail, ensure};
use credentials::Kind::{Local, Remote};
use serde_json::{Value, json};
use std::{
    io::{BufWriter, Write},
    path::{Path, PathBuf},
};
use tokio::sync::OwnedMutexGuard;

pub(crate) use instances::pause_remote_access;
pub use instances::{
    normalize_instance_color, normalize_instance_favicon, normalize_instance_icon,
    normalize_remote_instance_url,
};
pub(crate) use preferences::instance_defaults;
pub use preferences::{normalize_a0_tag_settings, normalize_storage_preferences};
pub(super) use preferences::{retention, saved_ports};

const STATE: &str = "state.json";
const RELEASES: &str = "cache/releases.json";
const INSTALLABILITY: &str = "cache/installability.json";
const IDENTITIES: &str = "cache/runtime-identities.json";

async fn read_json(path: &Path, fallback: Value) -> Result<Value> {
    let path = path.to_owned();
    tokio::task::spawn_blocking(move || match std::fs::read(path) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(fallback),
        Err(e) => Err(e.into()),
    })
    .await?
}

// Keep ownership of the lock on the blocking thread through the rename, even
// if the requesting tab closes or the outer service future is cancelled.
async fn write_json(path: PathBuf, data: Value, guard: OwnedMutexGuard<()>) -> Result<()> {
    tokio::task::spawn_blocking(move || {
        let _guard = guard;
        let dir = path
            .parent()
            .ok_or_else(|| anyhow::anyhow!("Missing profile directory"))?;
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(dir)?;
        let mut pending = tempfile::NamedTempFile::new_in(dir)?;
        {
            let mut writer = BufWriter::new(pending.as_file_mut());
            serde_json::to_writer_pretty(&mut writer, &data)?;
            writer.write_all(b"\n")?;
            writer.flush()?;
        }
        pending.as_file().sync_all()?;
        pending.persist(path)?;
        Ok(())
    })
    .await?
}

struct Profile {
    state: Value,
    path: PathBuf,
    guard: OwnedMutexGuard<()>,
}

impl Profile {
    async fn open(service: &Service) -> Result<Self> {
        let path = service.data.join("docker_manager").join(STATE);
        let guard = service.store_lock.clone().lock_owned().await;
        let state = read_json(&path, json!({})).await?;
        ensure!(state.is_object(), "Invalid Launcher profile");
        Ok(Self { state, path, guard })
    }

    async fn commit(mut self) -> Result<()> {
        self.state["updatedAt"] = now().into();
        write_json(self.path, self.state, self.guard).await
    }
}

fn entries(mut data: Value) -> Value {
    if !data.is_object() {
        data = json!({});
    }
    if !data["entries"].is_object() {
        data["entries"] = json!({});
    }
    data
}

fn cache_action(action: &str) -> Option<&'static str> {
    match action {
        "readReleasesCache" | "writeReleasesCache" => Some(RELEASES),
        "readInstallabilityCache" | "writeInstallabilityCache" => Some(INSTALLABILITY),
        "readRuntimeIdentityCache" | "writeRuntimeIdentityCache" => Some(IDENTITIES),
        _ => None,
    }
}

fn has_history(cache: &Value) -> bool {
    cache["entries"].as_object().is_some_and(|entries| {
        entries.iter().any(|(k, entry)| {
            k.split_once(':').is_some_and(|(kind, id)| {
                matches!(kind, "local" | "remote")
                    && !id.is_empty()
                    && !id.contains(char::is_whitespace)
            }) && entry["runtimeSource"].is_object()
        })
    })
}

fn discovered(state: &Value, input: &Value) -> bool {
    input["containers"].as_array().is_some_and(|items| {
        items.iter().any(|item| {
            !text(&item["containerId"]).is_empty() || !text(&item["containerName"]).is_empty()
        })
    }) || !instances::remotes(input).is_empty()
        || !instances::remotes(state).is_empty()
        || instances::names(state)
            .as_object()
            .is_some_and(|m| !m.is_empty())
        || host_access::normalize_host_access_settings(&state["hostAccess"])["instances"]
            .as_object()
            .is_some_and(|m| !m.is_empty())
}

fn onboarding(state: &mut Value, next: &str) -> Result<Value> {
    ensure!(
        matches!(next, "local" | "complete"),
        "Invalid onboarding state"
    );
    if state["onboarding"] != "complete" {
        state["onboarding"] = next.into();
    }
    Ok(state["onboarding"].clone())
}

fn snapshot(state: &Value, host: &Value) -> Value {
    let remotes = instances::remotes(state);
    json!({
        "retentionPolicy":preferences::retention(&state["retentionPolicy"]),
        "portPreferences":preferences::saved_ports(&state["portPreferences"]),
        "storagePreferences":normalize_storage_preferences(&state["storagePreferences"]),
        "instanceDefaults":preferences::instance_defaults(&state["instanceDefaults"]),
        "a0Tag":normalize_a0_tag_settings(&state["a0Tag"]),
        "hostAccess":host,
        "remoteInstances":remotes,
        "remoteInstanceCredentials":credentials::remote_metadata(state,&remotes),
        "localInstanceNames":instances::names(state),
        "localInstanceColors":instances::colors(state),
        "localInstanceIcons":instances::icons(state),
        "localInstanceCredentials":credentials::local_metadata(state)
    })
}

fn replace(state: &mut Value, field: &str, value: Value) -> Value {
    state[field] = value.clone();
    value
}

// Edit the raw profile in place. Rebuilding all grants from the normalized
// snapshot would discard unrelated fields and entries beyond the read limit.
pub(super) fn remove_instance_access(state: &mut Value, kind: &str, id: &str) -> bool {
    let mut changed = false;
    if let Some(grants) = state
        .get_mut("hostAccess")
        .and_then(|host| host.get_mut("instances"))
        .and_then(Value::as_object_mut)
    {
        let before = grants.len();
        grants.retain(|key, _| {
            !key.split_once(':')
                .is_some_and(|(k, saved)| k == kind && saved.trim() == id)
        });
        changed = grants.len() != before;
    }
    if text(&state["a0Tag"]["instanceKey"]).trim() == format!("{kind}:{id}") {
        let tag = &mut state["a0Tag"];
        tag["enabled"] = false.into();
        tag["instanceKey"] = "".into();
        tag["defaultProfile"] = "".into();
        changed = true;
    }
    changed
}

impl Service {
    pub async fn store(&self, action: &str, args: Value) -> Result<Value> {
        let base = self.data.join("docker_manager");
        let input = &args[0];
        if let Some(file) = cache_action(action) {
            let guard = self.store_lock.clone().lock_owned().await;
            let path = base.join(file);
            let normalize = |v: Value| if file == RELEASES { v } else { entries(v) };
            if action.starts_with("read") {
                return Ok(normalize(read_json(&path, Value::Null).await?));
            }
            write_json(path, normalize(input.clone()), guard).await?;
            return Ok(Value::Null);
        }
        match action {
            "baseDir" => return Ok(json!(base)),
            "cacheDir" => return Ok(json!(base.join("cache"))),
            "stateFile" => return Ok(json!(base.join(STATE))),
            "releasesCacheFile" => return Ok(json!(base.join(RELEASES))),
            "installabilityCacheFile" => return Ok(json!(base.join(INSTALLABILITY))),
            "runtimeIdentityCacheFile" => return Ok(json!(base.join(IDENTITIES))),
            "readJson" | "writeJson" => {
                // Limit the old shared storage helpers to these four files.
                let path = Path::new(text(input));
                ensure!(
                    [STATE, RELEASES, INSTALLABILITY, IDENTITIES]
                        .iter()
                        .any(|file| path == base.join(file)),
                    "Unknown profile path"
                );
                let guard = self.store_lock.clone().lock_owned().await;
                if action == "readJson" {
                    return read_json(path, args[1].clone()).await;
                }
                let mut data = args[1].clone();
                if path == base.join(STATE) {
                    ensure!(data.is_object(), "Invalid Launcher profile");
                    let current = read_json(path, json!({})).await?;
                    ensure!(current.is_object(), "Invalid Launcher profile");
                    if current["onboarding"] == "complete"
                        || (current["onboarding"] == "local" && data["onboarding"] != "complete")
                    {
                        data["onboarding"] = current["onboarding"].clone();
                    }
                }
                write_json(path.into(), data, guard).await?;
                return Ok(Value::Null);
            }
            "normalizeA0TagSettings" => return Ok(normalize_a0_tag_settings(input)),
            "normalizeStoragePreferences" => return Ok(normalize_storage_preferences(input)),
            "assertLocalInstanceCredentialStorageAvailable" => {
                return self.check_credentials().await;
            }
            "readLocalInstanceCredentials" => return self.credentials_read(Local, input).await,
            "readRemoteInstanceCredentials" => return self.credentials_read(Remote, input).await,
            "writeLocalInstanceCredentials" => return self.credentials_write(Local, &args).await,
            "writeRemoteInstanceCredentials" => return self.credentials_write(Remote, &args).await,
            "deleteLocalInstanceCredentials" => {
                return self.credentials_delete(Local, input, false).await;
            }
            "deleteRemoteInstanceCredentials" => {
                return self.credentials_delete(Remote, input, false).await;
            }
            "deleteRemoteInstance" => return self.credentials_delete(Remote, input, true).await,
            _ => {}
        }
        let mut profile = Profile::open(self).await?;
        let state = &mut profile.state;
        let result = match action {
            "readOnboarding" => {
                if state["onboarding"] == "complete" {
                    return Ok("complete".into());
                }
                if !discovered(state, input)
                    && !has_history(&read_json(&base.join(IDENTITIES), Value::Null).await?)
                {
                    return Ok(if state["onboarding"] == "local"
                        || state["runtimeSetupResume"]["pending"] == true
                    {
                        "local"
                    } else {
                        "new"
                    }
                    .into());
                }
                onboarding(state, "complete")?
            }
            "writeOnboarding" => onboarding(state, text(input))?,
            "readRetentionPolicy" => return Ok(preferences::retention(&state["retentionPolicy"])),
            "writeRetentionPolicy" => {
                replace(state, "retentionPolicy", preferences::retention(input))
            }
            "readPortPreferences" => {
                return Ok(preferences::saved_ports(&state["portPreferences"]));
            }
            "writePortPreferences" => replace(state, "portPreferences", preferences::ports(input)?),
            "readStoragePreferences" => {
                return Ok(normalize_storage_preferences(&state["storagePreferences"]));
            }
            "writeStoragePreferences" => {
                replace(state, "storagePreferences", preferences::storage(input)?)
            }
            "readInstanceDefaults" => {
                return Ok(preferences::instance_defaults(&state["instanceDefaults"]));
            }
            "writeInstanceDefaults" => replace(
                state,
                "instanceDefaults",
                preferences::instance_defaults(input),
            ),
            "readA0TagSettings" => return Ok(normalize_a0_tag_settings(&state["a0Tag"])),
            "readHostAccessSettings" | "readProfile" => {
                let host = preferences::host_access(&state["hostAccess"]);
                let result = if action == "readProfile" {
                    snapshot(state, &host)
                } else {
                    host.clone()
                };
                if host["installationId"] == state["hostAccess"]["installationId"] {
                    return Ok(result);
                }
                state["hostAccess"] = host;
                result
            }
            "writeHostAccessSettings" => {
                let host = preferences::merge_host_access(&state["hostAccess"], input);
                replace(state, "hostAccess", host)
            }
            "writeSettings" => preferences::settings(state, input),
            "writeInstanceHostAccess" => preferences::set_instance_host_access(state, &args)?,
            "deleteLocalInstanceAccess" => {
                let Some(id) = instances::instance_id(text(input), false) else {
                    return Ok(false.into());
                };
                if !remove_instance_access(state, "local", id) {
                    return Ok(false.into());
                }
                true.into()
            }
            "readRemoteInstances" => return Ok(Value::Array(instances::remotes(state))),
            "writeRemoteInstance" => instances::save_remote(state, input)?,
            "readLocalInstanceNames" => return Ok(instances::names(state)),
            "readLocalInstanceColors" => return Ok(instances::colors(state)),
            "readLocalInstanceIcons" => return Ok(instances::icons(state)),
            "writeLocalInstanceName"
            | "deleteLocalInstanceName"
            | "writeLocalInstanceAppearance"
            | "deleteLocalInstanceAppearance" => {
                let result = instances::set_local(state, action, &args)?;
                if result == false {
                    return Ok(result);
                }
                result
            }
            "readLocalInstanceCredentialsMetadata" => {
                return Ok(credentials::local_metadata(state));
            }
            "readRemoteInstanceCredentialsMetadata" => {
                return Ok(credentials::remote_metadata(
                    state,
                    &instances::remotes(state),
                ));
            }
            "readRuntimeEndpointPreference" => {
                return Ok(preferences::endpoint(&state["runtimeEndpointPreference"]));
            }
            "writeRuntimeEndpointPreference" => preferences::save_endpoint(state, input)?,
            "readRuntimeSetupResume" => {
                return Ok(preferences::resume(&state["runtimeSetupResume"]));
            }
            "writeRuntimeSetupResume" => preferences::save_resume(state, input),
            "clearRuntimeSetupResume" => {
                if state
                    .as_object_mut()
                    .and_then(|m| m.remove("runtimeSetupResume"))
                    .is_none()
                {
                    return Ok(false.into());
                }
                true.into()
            }
            _ => bail!("Unknown profile operation"),
        };
        profile.commit().await?;
        Ok(result)
    }
}
