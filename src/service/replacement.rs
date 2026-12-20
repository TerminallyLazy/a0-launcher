//! Clone and persistence migration have different ownership rules. Ordinary
//! clones reuse the image and get fresh ports and storage. Only migration may
//! commit a legacy Instance. Neither path removes the original container.
use super::{
    Operation, Service, clone_data, container_id, dashboard::array, engine::Engine, error, now,
    specs, text, workspace,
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
        let source_path = if self.migration {
            None
        } else {
            workspace::host_path(self.inspect)
        };
        let workspace = app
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
        workspace::apply(&mut out, &workspace, false, engine)?;
        Ok(out)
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
        op.progress(json!({"message":if migration{"Preparing migration"}else{"Preparing clone"}}));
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
        let mut snapshot = None;
        let mut created = None;
        let result=async{
            let image=if migration{
                op.progress(json!({"headline":format!("Persisting {name}"),"message":"Snapshotting legacy Instance"}));
                let image=format!("a0-launcher-clone:clone-{}-{}",&uuid::Uuid::new_v4().simple().to_string()[..12],&id[..id.len().min(12)]);
                engine.call("commitContainer",json!([id,image,{"pause":true,"comment":"Agent Zero Launcher workspace migration",
                    "author":"Agent Zero Launcher"}])).await?;
                snapshot=Some(image);
                op.progress(json!({"message":"Creating persistent replacement"}));
                snapshot.as_deref().unwrap_or_default()
            }else{
                op.progress(json!({"headline":format!("Cloning {name}"),"message":"Creating clone on open ports"}));
                source_image(&inspect)?
            };
            let opts=source.options(self,&engine,image,storage).await?;
            let record=engine.call("createContainer",json!([opts])).await?;
            let target=container_id(text(&record["containerId"])).map_err(|_|error("CREATE_FAILED","Failed to create container."))?;
            ensure!(target!=id,error("CREATE_FAILED","Unexpected container identity."));
            created=Some(target.to_string());
            if migration{
                op.progress(json!({"message":"Copying workspace data"}));
                engine.call("copyContainerPathToContainer",json!([id,workspace::TARGET,target,"/a0"])).await?;
            }else if !selected.is_empty(){
                op.progress(json!({"message":if selected.len()==CATEGORIES.len(){"Copying /a0/usr data".to_string()}
                    else{format!("Copying selected /a0/usr data ({})",selected.len())}}));
                clone_data::copy(&engine,id,target,selected,op).await?;
            }
            op.progress(json!({"message":if migration{"Starting persistent replacement"}else{"Starting clone"}}));
            engine.call("startContainer",json!([target])).await?;
            if migration{
                let url=self.wait_with_progress(&engine,target,"Waiting for replacement UI",op).await?;
                ensure!(!url.is_empty(),error("UI_NOT_READY","The replacement UI is not reachable yet."));
                op.progress(json!({"workspaceMigration":{"sourceName":name,"sourceContainerName":row["containerName"],
                    "replacementName":name,"replacementContainerName":opts["name"],"mountTarget":workspace::TARGET}}));
            }
            op.progress(json!({"progress":100,"message":if migration{"Persisted"}else{"Cloned"}}));
            Ok(())
        }.await;
        if result.is_err() {
            if let Some(id) = created {
                let _ = engine
                    .call("deleteContainer", json!([id,{"force":true}]))
                    .await;
            }
            if let Some(image) = snapshot {
                let _ = engine
                    .call("removeLocalImage", json!([image,{"force":false}]))
                    .await;
            }
        }
        result
    }

    pub(super) fn clone_action(&self, action: &str, body: &Value) -> Result<Value> {
        let id = container_id(text(&body["containerId"]))?.to_owned();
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
            // Never let a saved exact host path re-use the source folder.
            json!({"hostPathMode":"per_instance"})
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
            "",
            "",
            move |app, op| async move {
                app.make_replacement(&id, &storage, &selected, migration, &op)
                    .await
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
