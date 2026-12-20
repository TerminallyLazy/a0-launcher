//! Shape only the Docker fields consumed by the manager. Keep inspection
//! (which can include environment secrets) private to the service.

use super::{Engine, image_parts, now, text, transport::json_response};
use anyhow::Result;
use reqwest::Method;
use serde_json::{Value, json};

fn array(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

fn bounded(value: &Value, limit: usize) -> Option<String> {
    let s = text(value);
    (!s.is_empty()).then(|| s.chars().take(limit).collect())
}

fn list(value: &Value, count: usize, limit: usize) -> Vec<String> {
    array(value)
        .iter()
        .filter_map(|s| bounded(s, limit))
        .take(count)
        .collect()
}

fn first<'a>(value: &'a Value, fallback: &'a Value) -> &'a Value {
    if text(value).is_empty() {
        fallback
    } else {
        value
    }
}

fn created_at(item: &Value) -> Option<i64> {
    item["Created"].as_i64()?.checked_mul(1000)
}

fn ui_port(ports: &[Value]) -> Option<u64> {
    const UI: [u64; 8] = [80, 7860, 3000, 8080, 5000, 9000, 9001, 9002];
    let valid = |n: &Value| n.as_u64().filter(|p| (1..=65535).contains(p));
    ports
        .iter()
        .filter_map(|p| Some((valid(&p["PrivatePort"])?, valid(&p["PublicPort"])?)))
        .min_by_key(|(private, public)| {
            if let Some(index) = UI.iter().position(|candidate| private == candidate) {
                (index, 0)
            } else {
                (UI.len() + usize::from(*private == 22), *public)
            }
        })
        .map(|(_, p)| p)
}

fn unresolved(reference: &str) -> bool {
    reference == "<none>" || image_parts(reference).1 == "<none>"
}

fn needs_inspection(summary: &Value) -> bool {
    let reference = text(&summary["Image"]);
    let id = reference.strip_prefix("sha256:").unwrap_or(reference);
    unresolved(reference)
        || ((12..=64).contains(&id.len()) && id.bytes().all(|byte| byte.is_ascii_hexdigit()))
        || text(&summary["Command"]).contains("/exe/initialize.sh")
}

fn container(summary: &Value, inspect: &Value, repo: &str) -> Option<Value> {
    let original = text(&summary["Image"]);
    let configured = text(&inspect["Config"]["Image"]);
    let image =
        if image_parts(configured).0 == repo || (unresolved(original) && !configured.is_empty()) {
            configured
        } else {
            original
        };
    let mut labels = inspect["Config"]["Labels"]
        .as_object()
        .cloned()
        .unwrap_or_default();
    if let Some(more) = summary["Labels"].as_object() {
        labels.extend(more.clone());
    }
    let labels = Value::Object(labels);
    let managed = labels["a0.launcher.managed"] == "true" || labels["ai.agent0.managed"] == "true";
    let (image_repo, tag) = image_parts(image);
    let backend = image_repo == repo;
    if !backend && !managed && inspect["Path"] != "/exe/initialize.sh" {
        return None;
    }

    let labeled = text(&labels["a0.launcher.versionTag"]);
    let tag = if !backend && !labeled.is_empty() {
        labeled
    } else if tag.is_empty() {
        image
    } else {
        tag
    };
    let ports = array(&summary["Ports"]);
    let url = ui_port(ports).map(|port| format!("http://127.0.0.1:{port}/"));
    let mapped: Vec<_> = ports
        .iter()
        .map(|p| {
            json!({
                "privatePort":p["PrivatePort"].as_u64(),"publicPort":p["PublicPort"].as_u64(),
                "type":p["Type"].as_str(),"ip":p["IP"].as_str()
            })
        })
        .collect();
    let name = summary["Names"][0]
        .as_str()
        .map(|s| s.trim_start_matches('/'));
    Some(json!({
        "containerId":summary["Id"].as_str(),"containerName":name,
        "instanceName":labels["a0.launcher.instanceName"].as_str(),
        "imageRef":image,"imageSummaryRef":original,"isBackendImage":backend,
        "imageId":first(&summary["ImageID"], &inspect["Image"]).as_str(),
        "tag":tag,"versionTag":tag,"state":summary["State"],"status":summary["Status"],
        "createdAt":created_at(summary),"labels":labels,"ports":mapped,"uiUrl":url
    }))
}

impl Engine {
    async fn summaries(&self) -> Result<Value> {
        let request = self
            .request(Method::GET, &["containers", "json"])?
            .query(&[("all", true)]);
        let items = json_response(request).await?;
        anyhow::ensure!(items.is_array(), "Missing Docker container summaries");
        Ok(items)
    }

    /// Check for shared storage before destructive cleanup. A container
    /// outside this Launcher repository can still hold the same mount.
    pub(in crate::service) async fn all_mounts(&self) -> Result<Value> {
        let mut summaries = self.summaries().await?;
        for row in summaries.as_array_mut().expect("array checked above") {
            anyhow::ensure!(
                row.get("Mounts")
                    .is_some_and(|v| v.is_array() || v.is_null()),
                "Missing Docker mount list"
            );
            let mounts = row["Mounts"].take();
            *row = json!({"Mounts":mounts});
        }
        Ok(summaries)
    }

    pub(super) async fn containers(&self, repo: &str) -> Result<Value> {
        let summaries = self.summaries().await?;
        let mut results = Vec::new();
        for summary in array(&summaries) {
            // A removed/reassigned image tag can make the summary a dangling
            // image ID. Also verify the entrypoint for Compose-built images.
            let inspect = if needs_inspection(summary) {
                self.inspect(text(&summary["Id"])).await.unwrap_or_default()
            } else {
                Value::Null
            };
            if let Some(item) = container(summary, &inspect, repo) {
                results.push(item);
            }
        }
        Ok(Value::Array(results))
    }

    pub(super) async fn images(&self, filter: &str) -> Result<Value> {
        let request = self
            .request(Method::GET, &["images", "json"])?
            .query(&[("all", true)]);
        let images = json_response(request).await?;
        let mut results = Vec::new();
        for item in array(&images) {
            for reference in array(&item["RepoTags"]).iter().filter_map(Value::as_str) {
                let (repo, tag) = image_parts(reference);
                if filter.is_empty() || repo == filter {
                    results.push(json!({"imageRef":reference,"imageRepo":repo,"tag":tag,
                        "imageId":item["Id"].as_str(),"sizeBytes":item["Size"].as_u64(),
                        "createdAt":created_at(item),"repoDigests":array(&item["RepoDigests"])}));
                }
            }
        }
        Ok(Value::Array(results))
    }

    pub(super) async fn volumes(&self) -> Result<Value> {
        let result = self.get(&["volumes"]).await?;
        Ok(Value::Array(array(&result["Volumes"]).iter().map(|v|json!({
            "name":text(&v["Name"]),"driver":text(&v["Driver"]),
            "mountpoint":text(&v["Mountpoint"]),"scope":text(&v["Scope"]),
            "createdAt":v["CreatedAt"].as_str(),"labels":v["Labels"].as_object().cloned().unwrap_or_default()
        })).collect()))
    }

    pub(super) async fn diagnostics(&self) -> Result<Value> {
        let (v, i) = tokio::try_join!(self.get(&["version"]), self.get(&["info"]))?;
        let security = list(&i["SecurityOptions"], 16, 180);
        let drivers: Vec<_> = array(&i["DriverStatus"])
            .iter()
            .filter_map(|pair| {
                let label = bounded(&pair[0], 80)?;
                let detail = bounded(&pair[1], 180)?;
                Some(json!({"label":label,"detail":detail}))
            })
            .take(8)
            .collect();
        Ok(json!({
            "checkedAt":now(), "reachable":true,
            "dockerHost":bounded(&self.env["dockerHost"]["raw"],500),
            "dockerHostKind":bounded(&self.env["dockerHost"]["kind"],40),
            "dockerFlavor":bounded(&self.env["dockerFlavor"],80),
            "serverVersion":bounded(first(&v["Version"],&i["ServerVersion"]),120),
            "apiVersion":bounded(&v["ApiVersion"],80), "minApiVersion":bounded(&v["MinAPIVersion"],80),
            "gitCommit":bounded(&v["GitCommit"],80), "goVersion":bounded(&v["GoVersion"],120),
            "os":bounded(first(&v["Os"],&i["OSType"]),80),
            "arch":bounded(first(&v["Arch"],&i["Architecture"]),80),
            "operatingSystem":bounded(&i["OperatingSystem"],180),
            "kernelVersion":bounded(&i["KernelVersion"],180),
            "dockerRootDir":bounded(&i["DockerRootDir"],500),
            "storageDriver":bounded(&i["Driver"],120), "loggingDriver":bounded(&i["LoggingDriver"],120),
            "cgroupDriver":bounded(&i["CgroupDriver"],120), "cgroupVersion":bounded(&i["CgroupVersion"],80),
            "rootless":security.iter().any(|s|s.to_ascii_lowercase().contains("rootless")),
            "securityOptions":security,
            "containers":{"total":i["Containers"].as_u64(),"running":i["ContainersRunning"].as_u64(),
                "paused":i["ContainersPaused"].as_u64(),"stopped":i["ContainersStopped"].as_u64()},
            "images":i["Images"].as_u64(),"cpus":i["NCPU"].as_u64(),"memoryBytes":i["MemTotal"].as_u64(),
            "liveRestoreEnabled":i["LiveRestoreEnabled"].as_bool(),
            "swarmLocalNodeState":bounded(&i["Swarm"]["LocalNodeState"],80),
            "warnings":list(&i["Warnings"],8,220),"driverStatus":drivers
        }))
    }
}
