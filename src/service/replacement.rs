//! Clone and persistence migration have different ownership rules. Ordinary
//! clones reuse the image and get fresh ports and storage. Only migration may
//! commit a legacy Instance. Neither path removes the original container.
use super::{
    Operation, Service, clone_data, container_id,
    dashboard::array,
    engine::{self, Engine},
    error, now, specs, text, workspace,
};
use anyhow::{Result, ensure};
use serde_json::{Value, json};

pub(super) const CATEGORIES: &[&str] = &[
    "auth",
    "secrets",
    "providers",
    "mcp",
    "settings",
    "agents",
    "chats",
    "skills",
    "plugins",
    "projects",
    "memory",
    "files",
];

pub(super) fn selection(raw: &Value) -> Vec<&'static str> {
    let source = raw
        .get("workspaceCategories")
        .filter(|v| v.is_object() || v.is_array())
        .unwrap_or(raw);
    CATEGORIES
        .iter()
        .copied()
        .filter(|&key| match source {
            Value::Object(_) => source[key] == true || source[key] == "true" || source[key] == 1,
            Value::Array(items) => items.iter().any(|i| i == key),
            Value::Bool(v) => *v,
            _ => true,
        })
        .collect()
}

pub(super) fn source_name(inspect: &Value, fallback: &str) -> String {
    let config = &inspect["Config"];
    let raw = [
        text(&config["Labels"]["a0.launcher.instanceName"]),
        text(&inspect["Name"]).trim_start_matches('/'),
        text(&config["Hostname"]),
        fallback,
        "instance",
    ]
    .into_iter()
    .find(|s| !s.trim().is_empty())
    .unwrap_or("instance");
    raw.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(80)
        .collect()
}

fn source_image(inspect: &Value) -> Result<&str> {
    [&inspect["Config"]["Image"], &inspect["Image"]]
        .into_iter()
        .map(|v| text(v).trim())
        .find(|s| !s.is_empty())
        .ok_or_else(|| {
            error(
                "SOURCE_IMAGE_NOT_FOUND",
                "The source Instance image is unavailable.",
            )
        })
}

fn clone_env(config: &Value, host: &Value) -> Value {
    let mut env = array(&config["Env"]).to_vec();
    let repository = array(&host["Mounts"]).iter().any(|m| {
        ["Target", "Destination"]
            .iter()
            .any(|&k| text(&m[k]).trim_end_matches('/') == "/a0")
    }) || array(&host["Binds"]).iter().any(|bind| {
        text(bind).rsplit_once(":/a0").is_some_and(|(_, rest)| {
            rest.is_empty() || rest.strip_prefix(':').is_some_and(|v| !v.contains(':'))
        })
    });
    if repository {
        let count = env
            .iter()
            .rev()
            .find_map(|item| text(item).strip_prefix("GIT_CONFIG_COUNT="))
            .unwrap_or("0")
            .parse::<usize>();
        if let Ok(n @ 0..64) = count
            && !(0..n).any(|i| {
                env.contains(&json!(format!("GIT_CONFIG_KEY_{i}=safe.directory")))
                    && env.contains(&json!(format!("GIT_CONFIG_VALUE_{i}=/a0")))
            })
        {
            env.retain(|entry| !text(entry).starts_with("GIT_CONFIG_COUNT="));
            env.push(format!("GIT_CONFIG_COUNT={}", n + 1).into());
            env.push(format!("GIT_CONFIG_KEY_{n}=safe.directory").into());
            env.push(format!("GIT_CONFIG_VALUE_{n}=/a0").into());
        }
    }
    Value::Array(env)
}

// A fresh workspace must not inherit a source bind mounted beneath /a0/usr.
// A nested mount would bypass category selection and let the clone write
// directly to the source, even when the user asked for an empty workspace.
pub(super) fn isolate_clone(options: &mut Value, selected: &[&str]) {
    let host = &mut options["HostConfig"];
    let external = |target: &str| !std::path::Path::new(target).starts_with(workspace::TARGET);
    if let Some(mounts) = host.get_mut("Mounts").and_then(Value::as_array_mut) {
        mounts.retain(|mount| {
            external(text(&mount["Target"])) && external(text(&mount["Destination"]))
        });
    }
    if let Some(binds) = host.get_mut("Binds").and_then(Value::as_array_mut) {
        // Scan from the right past optional flags and leave drive letters intact.
        binds.retain(|bind| {
            let target = text(bind)
                .rsplit(':')
                .find(|part| part.starts_with('/'))
                .unwrap_or("");
            external(target)
        });
    }

    // Create also passes credentials and model defaults via Docker, outside
    // the files filtered by clone_data. Leave unrelated runtime variables alone.
    if let Some(env) = options.get_mut("Env").and_then(Value::as_array_mut) {
        for item in env {
            let Some((key, _)) = text(item).split_once('=') else {
                continue;
            };
            if let Some(category) = clone_data::launcher_env_category(key)
                && !selected.contains(&category)
            {
                // A bare name unsets the variable in Docker. Omitting it can
                // restore a value inherited from a migration snapshot image.
                *item = key.into();
            }
        }
    }
}

fn port_key(key: &str) -> bool {
    key.split_once('/').is_some_and(|(port, proto)| {
        port.parse::<u16>().is_ok_and(|n| n > 0)
            && (proto.eq_ignore_ascii_case("tcp") || proto.eq_ignore_ascii_case("udp"))
    })
}

fn fresh_ports(host: &Value) -> Value {
    let mut out = json!({});
    if let Some(ports) = host["PortBindings"].as_object() {
        for (key, bindings) in ports {
            if !port_key(key) {
                continue;
            }
            let mut list: Vec<_> = array(bindings)
                .iter()
                .map(|b| {
                    let ip = b["HostIp"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .unwrap_or("127.0.0.1");
                    json!({"HostIp":ip,"HostPort":"0"})
                })
                .collect();
            if list.is_empty() {
                list.push(json!({"HostIp":"127.0.0.1","HostPort":"0"}));
            }
            out[key] = Value::Array(list);
        }
    }
    out
}

fn present(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::String(v) => !v.is_empty(),
        Value::Array(v) => !v.is_empty(),
        Value::Object(v) => !v.is_empty(),
        _ => true,
    }
}
fn copy(from: &Value, to: &mut Value, fields: &str) {
    for key in fields.split_ascii_whitespace() {
        if present(&from[key]) {
            to[key] = from[key].clone();
        }
    }
}

fn base_options(inspect: &Value, image: &str, ports: &Value) -> Value {
    let config = &inspect["Config"];
    let source = &inspect["HostConfig"];
    let mut host = json!({});
    copy(
        source,
        &mut host,
        "Binds Mounts ExtraHosts Dns DnsOptions DnsSearch CapAdd CapDrop SecurityOpt GroupAdd Devices DeviceRequests ShmSize IpcMode PidMode Privileged RestartPolicy LogConfig",
    );
    let mode = text(&source["NetworkMode"]).to_ascii_lowercase();
    if !mode.is_empty() && !mode.starts_with("host") && !mode.starts_with("container:") {
        host["NetworkMode"] = source["NetworkMode"].clone();
    }
    if present(ports) {
        host["PortBindings"] = ports.clone();
    }
    workspace::strip_mounts(&mut host);
    let mut out = json!({"Image":image,"HostConfig":host});
    copy(
        config,
        &mut out,
        "Cmd Entrypoint WorkingDir User Volumes Healthcheck Tty OpenStdin StdinOnce AttachStdin AttachStdout AttachStderr StopSignal StopTimeout",
    );
    let env = clone_env(config, &host);
    if present(&env) {
        out["Env"] = env;
    }
    let mut exposed = json!({});
    for source in [&config["ExposedPorts"], ports] {
        if let Some(entries) = source.as_object() {
            for key in entries.keys().filter(|k| port_key(k)) {
                exposed[key] = json!({});
            }
        }
    }
    if present(&exposed) {
        out["ExposedPorts"] = exposed;
    }
    out
}

async fn require_empty(path: &str) -> Result<()> {
    let unavailable = || {
        error(
            "WORKSPACE_FOLDER_UNAVAILABLE",
            "Choose an empty workspace folder for the replacement.",
        )
    };
    let mut dir = tokio::fs::read_dir(path).await.map_err(|_| unavailable())?;
    ensure!(matches!(dir.next_entry().await, Ok(None)), unavailable());
    Ok(())
}

struct Source<'a> {
    inspect: &'a Value,
    id: &'a str,
    name: &'a str,
    selected: &'a [&'a str],
    migration: bool,
}

impl Source<'_> {
    fn labels(&self, image: &str, ports: &Value, display: &str) -> Value {
        let config = &self.inspect["Config"];
        let mut labels = json!({});
        if let Some(original) = config["Labels"].as_object() {
            for (key, value) in original {
                if !key.starts_with("a0.launcher.storage.") && !key.is_empty() && value.is_string()
                {
                    labels[key] = value.clone();
                }
            }
        }
        let source = text(&config["Image"]);
        let tag = source
            .rsplit('/')
            .next()
            .and_then(|v| v.rsplit_once(':'))
            .map(|(_, tag)| tag)
            .unwrap_or("latest");
        if text(&labels["a0.launcher.versionTag"]).is_empty() {
            labels["a0.launcher.versionTag"] = tag.into();
        }
        if !source.is_empty() {
            labels["a0.launcher.imageRef"] = source.into();
        }
        labels["a0.launcher.managed"] = "true".into();
        labels["a0.launcher.role"] = if self.migration { "instance" } else { "clone" }.into();
        labels["a0.launcher.instanceName"] = display.into();
        labels["a0.launcher.cloneSourceContainerId"] = self.id.into();
        let name = text(&self.inspect["Name"]).trim_start_matches('/');
        labels["a0.launcher.cloneSourceName"] =
            if name.is_empty() { self.name } else { name }.into();
        labels["a0.launcher.cloneCreatedAt"] = now().into();
        labels["a0.launcher.cloneWorkspaceCategories"] = self.selected.join(",").into();
        labels["a0.launcher.cloneWorkspaceFull"] =
            (self.selected.len() == CATEGORIES.len()).to_string().into();
        if let Some(record) = labels.as_object_mut() {
            record.remove("a0.launcher.cloneImageRef");
        }
        if self.migration {
            labels["a0.launcher.migratedFromContainerId"] = self.id.into();
            labels["a0.launcher.migratedAt"] = now().into();
        }
        // A clone of a migrated Instance may be the last user of its snapshot.
        if image.strip_prefix("a0-launcher-clone:").is_some_and(|tag| {
            !tag.is_empty()
                && tag
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"_-.".contains(&c))
        }) {
            labels["a0.launcher.cloneImageRef"] = image.into();
        }
        let mut mappings = vec![];
        if let Some(entries) = ports.as_object() {
            for (key, bindings) in entries {
                if let Some((port, _)) = key.split_once('/') {
                    for binding in array(bindings) {
                        mappings.push(format!("{}:{port}", text(&binding["HostPort"])));
                    }
                }
            }
        }
        labels["a0.launcher.port.map"] = mappings.join(",").into();
        for (key, label) in [("80/tcp", "ui"), ("22/tcp", "ssh")] {
            let port = specs::first_port(ports, key);
            labels[format!("a0.launcher.port.{label}")] = if port == 0 {
                String::new()
            } else {
                port.to_string()
            }
            .into();
        }
        labels
    }

    async fn options(
        &self,
        app: &Service,
        engine: &Engine,
        image: &str,
        storage: &Value,
    ) -> Result<Value> {
        let requested = if self.migration {
            specs::bindings(&specs::replacement_mappings(self.inspect))
        } else {
            fresh_ports(&self.inspect["HostConfig"])
        };
        let ports = specs::settle_bindings(&requested, &json!({})).await?;
        let mut out = base_options(self.inspect, image, &ports);
        if !self.migration {
            isolate_clone(&mut out, self.selected);
        }
        let (display, base) = if self.migration {
            (self.name.to_string(), format!("a0-inst-{}", self.name))
        } else {
            (
                format!("{} clone", self.name).chars().take(80).collect(),
                format!("{}-clone", self.name),
            )
        };
        let slug = specs::sanitize_name(&base, "a0-inst");
        let name = format!(
            "{}-{}",
            &slug[..slug.len().min(48)],
            &uuid::Uuid::new_v4().simple().to_string()[..10]
        );
        out["name"] = name.clone().into();
        out["Labels"] = self.labels(image, &ports, &display);
        let preferences = app.store("readStoragePreferences", json!([])).await?;
        // A saved exact folder can already belong to another Instance. Only
        // an explicit empty destination can be used as the workspace itself.
        let mut storage = storage.clone();
        if !self.migration || text(&storage["hostRoot"]).trim().is_empty() {
            storage["hostPathMode"] = "per_instance".into();
        }
        let source_path = if self.migration {
            None
        } else {
            workspace::host_path(self.inspect)
        };
        let mut workspace = app
            .resolve_storage(&json!({"preferences":preferences,"override":storage,
            "instanceName":display,"containerName":name,"sourcePath":source_path}))
            .await?;
        ensure!(
            !self.migration || workspace["persistent"] == true,
            error(
                "INVALID_STORAGE_MODE",
                "Choose persistent storage to migrate this Instance."
            )
        );
        if workspace["hostPathMode"] == "exact" {
            require_empty(text(&workspace["hostPath"])).await?;
        }
        if workspace["mount"]["Type"] == "volume" {
            // Docker otherwise seeds /a0/usr from the image before we copy
            // the selected files, including anything excluded by the user.
            workspace["mount"]["VolumeOptions"]["NoCopy"] = true.into();
            if !text(&storage["volumeName"]).is_empty() {
                let existing = engine.call("listVolumes", json!([])).await?;
                ensure!(
                    !array(&existing)
                        .iter()
                        .any(|v| v["name"] == workspace["volumeName"]),
                    error(
                        "WORKSPACE_VOLUME_IN_USE",
                        "Choose a new volume for the replacement."
                    )
                );
            }
        }
        workspace::apply(&mut out, &workspace, false, engine)?;
        Ok(out)
    }

    async fn install(
        &self,
        app: &Service,
        engine: &Engine,
        opts: &Value,
        running: bool,
        op: &Operation,
    ) -> Result<()> {
        ensure!(!op.cancel.is_cancelled(), error("OP_CANCELED", "Canceled"));
        if self.migration {
            op.progress(json!({"message":"Creating persistent replacement"}));
        }
        // Create before interrupting a running source. Docker does not claim
        // its published ports until start. Capture the live mappings earlier.
        let record = engine.call("createContainer", json!([opts])).await?;
        let target = container_id(text(&record["containerId"]))
            .map_err(|_| error("CREATE_FAILED", "Failed to create container."))?;
        ensure!(
            target != self.id,
            error("CREATE_FAILED", "Unexpected container identity.")
        );
        let mut stopped = false;
        let result = async {
            ensure!(!op.cancel.is_cancelled(), error("OP_CANCELED", "Canceled"));
            if self.migration && running {
                op.progress(json!({"message":"Stopping the original Instance"}));
                // A lost response can still mean Docker stopped our source.
                stopped = true;
                if let Err(e) = engine
                    .call("stopContainer", json!([self.id,{"t":10}]))
                    .await
                {
                    if engine::status(&e) != Some(304) {
                        return Err(e);
                    }
                    stopped = false;
                }
            }
            tokio::select! {
                biased;
                _ = op.cancel.cancelled() => Err(error("OP_CANCELED", "Canceled")),
                result = self.transfer_and_start(app, engine, opts, target, op) => result,
            }
        }
        .await;
        if result.is_err() {
            // Release the replacement's ports before restoring a running source.
            let cleanup = engine
                .call("deleteContainer", json!([target,{"force":true}]))
                .await;
            if stopped
                && let Err(e) = engine.call("startContainer", json!([self.id])).await
                && engine::status(&e) != Some(304)
            {
                return Err(error(
                    "MIGRATION_RECOVERY_FAILED",
                    "Migration failed and Launcher could not restart the original Instance. Check its ports and start it manually.",
                ));
            }
            if let Err(e) = cleanup
                && engine::status(&e) != Some(404)
            {
                return Err(error(
                    "REPLACEMENT_CLEANUP_FAILED",
                    "Launcher could not remove the incomplete Instance. Review your Instances before retrying.",
                ));
            }
        }
        result
    }

    async fn transfer_and_start(
        &self,
        app: &Service,
        engine: &Engine,
        opts: &Value,
        target: &str,
        op: &Operation,
    ) -> Result<()> {
        if self.migration {
            // Snapshotting can take time. Check the host destination again
            // before copying, even when we originally created the folder.
            if let Some(path) = opts["Labels"]["a0.launcher.storage.hostPath"].as_str() {
                require_empty(path).await?;
            }
            op.progress(json!({"message":"Copying workspace data"}));
            let copy = engine
                .call(
                    "copyContainerPathToContainer",
                    json!([self.id, workspace::TARGET, target, "/a0"]),
                )
                .await?;
            if copy["copied"] == false {
                op.progress(json!({"message":"No legacy workspace files found"}));
            }
            // A tab's credentials and gateway lease belong to the old id,
            // even when the replacement inherits its exact loopback URL.
            app.close_instance("local", self.id);
            op.progress(json!({"message":"Starting persistent replacement"}));
        } else {
            if !self.selected.is_empty() {
                let message = if self.selected.len() == CATEGORIES.len() {
                    "Copying /a0/usr data".to_string()
                } else {
                    format!("Copying selected /a0/usr data ({})", self.selected.len())
                };
                op.progress(json!({"message":message}));
                clone_data::copy(engine, self.id, target, self.selected, op).await?;
            }
            op.progress(json!({"message":"Starting clone"}));
        }
        engine.call("startContainer", json!([target])).await?;
        if self.migration {
            let url = app
                .wait_with_progress(engine, target, "Waiting for replacement UI", op)
                .await?;
            ensure!(
                !url.is_empty(),
                error("UI_NOT_READY", "The replacement UI is not reachable yet.")
            );
            op.progress(json!({"workspaceMigration":{
                "sourceName":self.name,"sourceContainerName":text(&self.inspect["Name"]).trim_start_matches('/'),
                "replacementName":self.name,"replacementContainerName":opts["name"],"mountTarget":workspace::TARGET}}));
        }
        op.progress(json!({"progress":100,"message":if self.migration{"Persisted"}else{"Cloned"}}));
        Ok(())
    }
}

impl Service {
    async fn make_replacement(
        &self,
        id: &str,
        storage: &Value,
        selected: &[&str],
        migration: bool,
        op: &Operation,
    ) -> Result<()> {
        if migration {
            op.progress(json!({"message":"Preparing migration"}));
            ensure!(
                !array(&self.background_operations())
                    .iter()
                    .any(|job| job["containerId"] == id
                        && matches!(text(&job["status"]), "queued" | "running")),
                error(
                    "OP_IN_PROGRESS",
                    "Wait for this Instance to finish its current operation before migrating."
                )
            );
        } else {
            op.progress(json!({"message":"Preparing clone"}));
        }
        let (engine, row) = self.local_target(id).await?;
        let inspect = engine.call("inspectContainer", json!([id])).await?;
        ensure!(
            !migration || workspace::from_inspect(&inspect)["persistent"] != true,
            error(
                "WORKSPACE_ALREADY_PERSISTENT",
                "This Instance already has persistent workspace storage."
            )
        );
        let name = source_name(&inspect, text(&row["containerName"]));
        let source = Source {
            inspect: &inspect,
            id,
            name: &name,
            selected,
            migration,
        };
        let running = inspect["State"]["Running"]
            .as_bool()
            .unwrap_or_else(|| text(&row["state"]).eq_ignore_ascii_case("running"));
        if migration {
            ensure!(
                inspect["HostConfig"]["AutoRemove"] != true,
                error(
                    "WORKSPACE_AUTO_REMOVE",
                    "Stopping this Instance would delete it. Back up its workspace instead."
                )
            );
            ensure!(
                inspect["State"]["Paused"] != true && inspect["State"]["Restarting"] != true,
                error(
                    "INSTANCE_BUSY",
                    "Resume the Instance or wait for it to finish restarting before migrating."
                )
            );
        }
        let snapshot = migration.then(|| {
            format!(
                "a0-launcher-clone:clone-{}-{}",
                &uuid::Uuid::new_v4().simple().to_string()[..12],
                &id[..id.len().min(12)]
            )
        });
        let image = match &snapshot {
            Some(image) => image.as_str(),
            None => source_image(&inspect)?,
        };
        let opts = source.options(self, &engine, image, storage).await?;
        if migration {
            op.progress(json!({"headline":format!("Persisting {name}"),"message":"Snapshotting legacy Instance"}));
            engine.call("commitContainer", json!([id,image,{"pause":true,
                "comment":"Agent Zero Launcher workspace migration","author":"Agent Zero Launcher"}])).await?;
        } else {
            op.progress(json!({"headline":format!("Cloning {name}"),"message":"Creating clone on open ports"}));
        }
        let result = source.install(self, &engine, &opts, running, op).await;
        if result.is_err()
            && let Some(image) = snapshot
        {
            let _ = engine
                .call("removeLocalImage", json!([image,{"force":false}]))
                .await;
        }
        result
    }

    pub(super) fn clone_action(&self, action: &str, body: &Value) -> Result<Value> {
        let id = container_id(text(&body["containerId"]))?;
        let source = id.to_owned();
        let migration = action == "migrateLocalInstanceStorage";
        let selected = if migration {
            CATEGORIES.to_vec()
        } else {
            selection(&body["workspaceCategories"])
        };
        let storage = if migration {
            workspace::storage_override(
                &json!({"storageMode":text(&body["storageMode"]),"hostRoot":text(&body["hostRoot"]),
                "hostPathMode":text(&body["hostPathMode"]),"volumeName":text(&body["volumeName"])}),
            )
        } else {
            Value::Null
        };
        ensure!(
            storage["mode"] != "ephemeral",
            error(
                "INVALID_STORAGE_MODE",
                "Persisting /a0/usr data requires persistent storage."
            )
        );
        self.operation(
            if migration {
                "migrate_workspace"
            } else {
                "clone_instance"
            },
            if migration { id } else { "" },
            "",
            move |app, op| async move {
                app.make_replacement(&source, &storage, &selected, migration, &op)
                    .await
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::{
        code,
        engine::tests::{fixture, reply},
    };

    #[tokio::test]
    async fn empty_clone_never_inherits_image_files_or_an_unrelated_cleanup_label() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let app = Service::fixture(temp.path());
        let (engine, _server) = fixture().await;
        let inspect = json!({"Config":{"Image":"a0-launcher-clone:clone-test",
            "Labels":{"a0.launcher.cloneImageRef":"a0-launcher-clone:stale"}}});
        let source = Source {
            inspect: &inspect,
            id: "aa",
            name: "test",
            selected: &[],
            migration: false,
        };
        let image = source_image(&inspect)?;
        let opts = source
            .options(&app, &engine, image, &json!({"mode":"named_volume"}))
            .await?;
        assert_eq!(
            opts["HostConfig"]["Mounts"][0]["VolumeOptions"]["NoCopy"],
            true
        );
        assert_eq!(opts["Labels"]["a0.launcher.cloneImageRef"], image);
        let labels = source.labels("repo:latest", &Value::Null, "test");
        assert!(labels.get("a0.launcher.cloneImageRef").is_none());
        Ok(())
    }

    #[tokio::test]
    async fn clone_categories_cover_environment_and_never_share_nested_workspace_mounts()
    -> Result<()> {
        let temp = tempfile::tempdir()?;
        let app = Service::fixture(temp.path());
        let (engine, _server) = fixture().await;
        let inspect = json!({
            "Config":{"Env":["PATH=/bin","CUSTOM_TOKEN=keep","AUTH_LOGIN=user","AUTH_PASSWORD=x=y",
                "ROOT_PASSWORD=root","RFC_PASSWORD=rfc","API_KEY_OPENROUTER=key",
                "A0_SET__model_config__chat_model__provider=openrouter","A0_SET__model_config__chat_model__name=demo"]},
            "HostConfig":{
                "Binds":["/source:/a0/usr/chats:rw",r"D:\files:/a0/usr/uploads","/other:/a0/usr2:ro"],
                "Mounts":[{"Type":"volume","Source":"data","Target":"/a0/usr/plugins/_oauth"},
                    {"Type":"bind","Source":"/cache","Destination":"/a0/usr/workdir/"},
                    {"Type":"bind","Source":"/unrelated","Target":"/data"}]
            }
        });
        let mut source = Source {
            inspect: &inspect,
            id: "aa",
            name: "test",
            selected: &["providers"],
            migration: false,
        };
        let storage = json!({"mode":"named_volume"});
        let opts = source
            .options(&app, &engine, "test:latest", &storage)
            .await?;
        assert_eq!(
            opts["Env"],
            json!([
                "PATH=/bin",
                "CUSTOM_TOKEN=keep",
                "AUTH_LOGIN",
                "AUTH_PASSWORD",
                "ROOT_PASSWORD",
                "RFC_PASSWORD",
                "API_KEY_OPENROUTER",
                "A0_SET__model_config__chat_model__provider=openrouter",
                "A0_SET__model_config__chat_model__name=demo"
            ])
        );
        assert_eq!(opts["HostConfig"]["Binds"], json!(["/other:/a0/usr2:ro"]));
        let mounts = array(&opts["HostConfig"]["Mounts"]);
        assert_eq!(mounts.len(), 2);
        assert_eq!(mounts[0]["Target"], "/data");
        assert_eq!(mounts[1]["Target"], workspace::TARGET);
        source.selected = &["auth", "secrets"];
        let opts = source
            .options(&app, &engine, "test:latest", &storage)
            .await?;
        assert_eq!(
            opts["Env"],
            json!([
                "PATH=/bin",
                "CUSTOM_TOKEN=keep",
                "AUTH_LOGIN=user",
                "AUTH_PASSWORD=x=y",
                "ROOT_PASSWORD=root",
                "RFC_PASSWORD=rfc",
                "API_KEY_OPENROUTER=key",
                "A0_SET__model_config__chat_model__provider",
                "A0_SET__model_config__chat_model__name"
            ])
        );
        source.selected = CATEGORIES;
        let full = source
            .options(&app, &engine, "test:latest", &storage)
            .await?;
        assert_eq!(full["Env"], inspect["Config"]["Env"]);
        assert_eq!(full["HostConfig"]["Binds"], opts["HostConfig"]["Binds"]);
        source.migration = true;
        let migration = source
            .options(&app, &engine, "test:latest", &storage)
            .await?;
        assert_eq!(migration["Env"], inspect["Config"]["Env"]);
        assert_eq!(
            migration["HostConfig"]["Binds"],
            inspect["HostConfig"]["Binds"]
        );
        Ok(())
    }

    #[tokio::test]
    async fn migration_keeps_ports_and_skips_occupied_exact_workspaces() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let app = Service::fixture(temp.path());
        let (engine, _server) = fixture().await;
        let root = temp.path().join("workspace");
        tokio::fs::create_dir(&root).await?;
        tokio::fs::write(root.join("settings.json"), b"original").await?;
        let exact = json!({"mode":"host_directory","hostRoot":root,"hostPathMode":"exact"});
        app.store("writeStoragePreferences", json!([exact])).await?;
        let inspect = json!({"HostConfig":{"PortBindings":{"80/tcp":[{"HostPort":""}]}},
            "NetworkSettings":{"Ports":{"80/tcp":[{"HostIp":"127.0.0.1","HostPort":"32769"}]}}});
        let source = Source {
            inspect: &inspect,
            id: "aa",
            name: "test",
            selected: CATEGORIES,
            migration: true,
        };
        let image = "a0-launcher-clone:clone-test";
        let opts = source.options(&app, &engine, image, &Value::Null).await?;
        assert_eq!(
            opts["HostConfig"]["PortBindings"]["80/tcp"][0]["HostPort"],
            "32769"
        );
        assert_eq!(opts["Labels"]["a0.launcher.port.ui"], "32769");
        let path = std::path::Path::new(text(&opts["HostConfig"]["Mounts"][0]["Source"]));
        assert_eq!(path, root.join("test").join("usr"));
        assert!(path.is_dir());
        let err = source
            .options(&app, &engine, image, &exact)
            .await
            .unwrap_err();
        assert_eq!(code(&err), "WORKSPACE_FOLDER_UNAVAILABLE");
        assert_eq!(
            tokio::fs::read(root.join("settings.json")).await?,
            b"original"
        );
        Ok(())
    }

    #[tokio::test]
    async fn migration_hands_off_ports_and_restores_running_state_on_failure() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let app = Service::fixture(temp.path());
        let source = Source {
            inspect: &Value::Null,
            id: "aa",
            name: "test",
            selected: CATEGORIES,
            migration: true,
        };
        let opts = json!({"name":"persistent"});
        for (running, ready) in [(true, false), (false, false), (true, true)] {
            let (engine, server) = fixture().await;
            let op = Operation::fixture(&app);
            let serve = async {
                reply(
                    &server,
                    "POST /containers/create?name=persistent",
                    201,
                    br#"{"Id":"bb"}"#,
                )
                .await;
                if running {
                    reply(&server, "POST /containers/aa/stop?t=10", 204, b"").await;
                }
                reply(
                    &server,
                    "GET /containers/aa/archive?path=%2Fa0%2Fusr",
                    404,
                    b"",
                )
                .await;
                reply(&server, "POST /containers/bb/start", 204, b"").await;
                if ready {
                    let port = server.local_addr().unwrap().port();
                    let inspect =
                        json!({"NetworkSettings":{"Ports":{"80/tcp":[{"HostPort":port}]}}});
                    reply(
                        &server,
                        "GET /containers/bb/json",
                        200,
                        inspect.to_string().as_bytes(),
                    )
                    .await;
                    reply(&server, "GET /", 200, b"").await;
                } else {
                    reply(&server, "GET /containers/bb/json", 200, b"{}").await;
                    reply(&server, "DELETE /containers/bb?force=true", 204, b"").await;
                    if running {
                        reply(&server, "POST /containers/aa/start", 204, b"").await;
                    }
                }
            };
            let install = source.install(&app, &engine, &opts, running, &op);
            let (_, result) = tokio::join!(serve, install);
            if ready {
                result?;
                assert_eq!(
                    op.snapshot()["workspaceMigration"]["replacementContainerName"],
                    "persistent"
                );
            } else {
                assert_eq!(code(&result.unwrap_err()), "UI_NOT_READY");
            }
        }
        Ok(())
    }

    #[test]
    fn selection_respects_empty_and_preserves_category_order() {
        assert_eq!(selection(&Value::Null), CATEGORIES);
        assert!(selection(&json!({})).is_empty());
        assert_eq!(
            selection(&json!(["memory", "auth", "bogus", "memory"])),
            ["auth", "memory"]
        );
        assert_eq!(
            selection(&json!({"workspaceCategories":{"memory":1,"auth":"true","agents":false}})),
            ["auth", "memory"]
        );
    }
    #[test]
    fn repo_mount_retains_git_configuration_and_never_injects_twice() {
        let config = json!({"Env":["GIT_CONFIG_COUNT=1","GIT_CONFIG_KEY_0=name","GIT_CONFIG_VALUE_0=value"]});
        let host = json!({"Binds":["/code:/a0:ro"]});
        let env = clone_env(&config, &host);
        assert!(array(&env).contains(&json!("GIT_CONFIG_KEY_1=safe.directory")));
        assert_eq!(clone_env(&json!({"Env":env}), &host), env);
        assert_eq!(
            clone_env(&config, &json!({"Mounts":[{"Target":"/a0/usr"}]})),
            config["Env"]
        );
    }
    #[test]
    fn clone_reuses_image_but_never_source_ports_or_workspace() {
        let inspect = json!({"Image":"sha256:source","Config":{"Image":"repo/tag:local","StopTimeout":12,"Tty":true},
            "HostConfig":{"NetworkMode":"container:other","Mounts":[{"Type":"bind","Source":"/unrelated","Target":"/data"},
                {"Type":"volume","Source":"preserve","Target":"/a0/usr"}],"PortBindings":{"80/tcp":[{"HostIp":"0.0.0.0","HostPort":"8880"}]}}});
        let ports = fresh_ports(&inspect["HostConfig"]);
        let options = base_options(&inspect, source_image(&inspect).unwrap(), &ports);
        assert_eq!(options["Image"], "repo/tag:local");
        assert_eq!(options["Tty"], true);
        assert_eq!(
            options["HostConfig"]["PortBindings"]["80/tcp"][0]["HostPort"],
            "0"
        );
        assert!(options["HostConfig"]["NetworkMode"].is_null());
        assert_eq!(array(&options["HostConfig"]["Mounts"]).len(), 1);
        assert_eq!(options["HostConfig"]["Mounts"][0]["Target"], "/data");
    }
}
