//! A label is a display hint. Opening a path or erasing data always requires
//! the corresponding live bind or named volume in the inspected mount table.
use super::*;
use futures_util::{StreamExt, stream};
use std::path::Component;

fn legacy() -> Value {
    json!({"mode":"legacy_ephemeral","target":TARGET,"persistent":false,"legacy":true,"migrationAvailable":true})
}

fn from_labels(labels: &Value) -> Value {
    let persistent = labels[PERSISTENT] == "true";
    if !persistent && labels[LEGACY] == "true" {
        return legacy();
    }
    let mode = match text(&labels[MODE]) {
        m @ (HOST | VOLUME | EPHEMERAL) => m,
        _ if persistent => CUSTOM,
        _ => return Value::Null,
    };
    json!({"mode":mode,"target":TARGET,"persistent":persistent,"legacy":false,
        "hostPath":if mode==HOST{text(&labels[HOST_PATH])}else{""},
        "volumeName":if mode==VOLUME{text(&labels[VOLUME_NAME])}else{""},
        "migrationAvailable":!persistent})
}

fn destination(mount: &Value) -> &str {
    text(&mount["Destination"]).trim().trim_end_matches('/')
}

fn actual<'a>(inspect: &'a Value, target: &str) -> Option<&'a Value> {
    array(&inspect["Mounts"])
        .iter()
        .find(|m| destination(m) == target)
}

// Docker Desktop and WSL may report the Linux VM's view of the actual bind.
// Accept the native path only when it produces that precise inspected source.
fn same_source(source: &str, native: &str) -> bool {
    if source == native {
        return true;
    }
    if let Some(wsl) = wsl_source(native) {
        let drive_path = wsl.trim_start_matches("/mnt/");
        return ["/mnt/", "/run/desktop/mnt/host/", "/host_mnt/"]
            .iter()
            .any(|base| source.strip_prefix(base) == Some(drive_path));
    }
    native.starts_with('/') && source.strip_prefix("/host_mnt") == Some(native)
}

fn native_source<'a>(labels: &'a Value, mount: &'a Value) -> &'a str {
    let source = text(&mount["Source"]);
    if let Some(host) = nonempty(&labels[HOST_PATH])
        && same_source(source, host)
    {
        return host;
    }
    source
}

fn bind_path(inspect: &Value) -> Option<PathBuf> {
    if let Some(mount) = actual(inspect, TARGET) {
        if !text(&mount["Type"]).eq_ignore_ascii_case("bind") {
            return None;
        }
        let source = native_source(&inspect["Config"]["Labels"], mount);
        return (!source.is_empty()).then(|| PathBuf::from(source));
    }
    let runtime = actual(inspect, "/a0")?;
    if !text(&runtime["Type"]).eq_ignore_ascii_case("bind") {
        return None;
    }
    Some(Path::new(nonempty(&runtime["Source"])?).join("usr"))
}

pub(in crate::service) fn host_path(inspect: &Value) -> Option<PathBuf> {
    bind_path(inspect)
        .filter(|path| path.is_absolute() && path.components().all(|c| c != Component::ParentDir))
}

pub(in crate::service) fn from_inspect(inspect: &Value) -> Value {
    let labels = &inspect["Config"]["Labels"];
    let direct = actual(inspect, TARGET);
    let mounted = direct.or_else(|| {
        actual(inspect, "/a0").filter(|m| text(&m["Type"]).eq_ignore_ascii_case("bind"))
    });
    if let Some(mount) = mounted {
        let ty = text(&mount["Type"]);
        let volume = ty.eq_ignore_ascii_case("volume");
        let mode = if direct.is_none() || labels[MODE] == CUSTOM || mount["RW"] == false {
            CUSTOM
        } else if volume {
            VOLUME
        } else if ty.eq_ignore_ascii_case("bind") {
            HOST
        } else {
            CUSTOM
        };
        let host = bind_path(inspect);
        let name = if volume { text(&mount["Name"]) } else { "" };
        return json!({"mode":mode,"target":TARGET,"persistent":true,"legacy":false,
            "hostPath":host.as_ref().and_then(|path|path.to_str()).unwrap_or(""),
            "volumeName":name,"migrationAvailable":false});
    }
    let labeled = from_labels(labels);
    if labeled["persistent"] == true || labeled["mode"] == EPHEMERAL {
        labeled
    } else {
        legacy()
    }
}

#[derive(Debug, PartialEq)]
enum Removal<'a> {
    Bind(&'a str),
    Volume(&'a str),
}

fn removal(inspect: &Value) -> Result<Removal<'_>> {
    let labels = &inspect["Config"]["Labels"];
    let mut matches = array(&inspect["Mounts"])
        .iter()
        .filter(|m| destination(m) == TARGET);
    let mount = matches.next().ok_or_else(unavailable)?;
    ensure!(
        matches.next().is_none() && mount["RW"] != false,
        unavailable()
    );
    ensure!(
        nonempty(&labels[MOUNT_TARGET]).is_none_or(|t| t == TARGET)
            && nonempty(&labels[PERSISTENT]).is_none_or(|p| p == "true"),
        unavailable()
    );
    let mode = nonempty(&labels[MODE]);
    if text(&mount["Type"]).eq_ignore_ascii_case("volume") {
        // Never turn a mountpoint, path or sanitized approximation into a volume id.
        let name = text(&mount["Name"]);
        ensure!(
            mode.is_none_or(|m| m == VOLUME)
                && nonempty(&labels[VOLUME_NAME]).is_none_or(|v| v == name)
                && name
                    .as_bytes()
                    .first()
                    .is_some_and(u8::is_ascii_alphanumeric)
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b)),
            unavailable()
        );
        return Ok(Removal::Volume(name));
    }
    ensure!(
        text(&mount["Type"]).eq_ignore_ascii_case("bind") && mode.is_none_or(|m| m == HOST),
        unavailable()
    );
    let source = text(&mount["Source"]);
    let native = native_source(labels, mount);
    ensure!(
        !source.is_empty()
            && source.trim() == source
            && !source.contains(['\0', '\r', '\n'])
            && nonempty(&labels[HOST_PATH]).is_none_or(|label| label == native),
        unavailable()
    );
    Ok(Removal::Bind(native))
}

fn validate_folder(path: &Path, protected: &[PathBuf]) -> Result<()> {
    ensure!(
        path.is_absolute()
            && path.parent().is_some()
            && !path.components().any(|c| matches!(c, Component::ParentDir)),
        unavailable()
    );
    for part in path.ancestors() {
        let metadata = std::fs::symlink_metadata(part)?;
        #[cfg(target_os = "macos")]
        if part != path && (part == Path::new("/var") || part == Path::new("/tmp")) {
            // macOS ships these as symlinks to /private.
            if part.canonicalize()? == Path::new("/private").join(part.strip_prefix("/")?) {
                continue;
            }
        }
        ensure!(metadata.is_dir() && !metadata.is_symlink(), unavailable());
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            // Reject directory junctions as well as ordinary symlinks.
            ensure!(metadata.file_attributes() & 0x400 == 0, unavailable());
        }
    }
    let real = path.canonicalize()?;
    ensure!(
        real.parent().is_some()
            && !protected.iter().any(|root| root.starts_with(path)
                || root.canonicalize().is_ok_and(|r| r.starts_with(&real))),
        unavailable()
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let parent = real.parent().ok_or_else(unavailable)?;
        ensure!(
            parent.metadata()?.dev() == real.metadata()?.dev(),
            unavailable()
        );
    }
    Ok(())
}

// Obtain fresh mount summaries *after* deleting the selected container. A
// second bind of the same folder, a parent, or a child makes cleanup unsafe.
// The summary request includes stopped and non-Launcher containers.
fn other_mounts(summaries: &Value) -> impl Iterator<Item = &Value> {
    array(summaries)
        .iter()
        .flat_map(|row| array(&row["Mounts"]))
}

fn local_source(source: &str) -> PathBuf {
    #[cfg(windows)]
    for base in ["/mnt/", "/run/desktop/mnt/host/", "/host_mnt/"] {
        if let Some(rest) = source.strip_prefix(base) {
            let (drive, tail) = rest.split_once('/').unwrap_or((rest, ""));
            if drive.len() == 1 && drive.as_bytes()[0].is_ascii_alphabetic() {
                return PathBuf::from(format!("{drive}:/{}", tail.replace('/', "\\")));
            }
        }
    }
    #[cfg(target_os = "macos")]
    if let Some(path) = source.strip_prefix("/host_mnt/") {
        return Path::new("/").join(path);
    }
    PathBuf::from(source)
}

fn unshared_folder(summaries: &Value, path: &Path) -> Result<()> {
    let workspace = path.canonicalize()?;
    for mount in other_mounts(summaries) {
        let kind = nonempty(&mount["Type"]).ok_or_else(unavailable)?;
        if !kind.eq_ignore_ascii_case("bind") {
            continue;
        }
        let source = nonempty(&mount["Source"]).ok_or_else(unavailable)?;
        let other = local_source(source);
        ensure!(other.is_absolute(), unavailable());
        let other = other.canonicalize()?;
        ensure!(
            !other.starts_with(&workspace) && !workspace.starts_with(&other),
            unavailable()
        );
    }
    Ok(())
}

fn unshared_volume(summaries: &Value, name: &str) -> Result<()> {
    for mount in other_mounts(summaries) {
        let kind = nonempty(&mount["Type"]).ok_or_else(unavailable)?;
        if kind.eq_ignore_ascii_case("volume") {
            let other = nonempty(&mount["Name"]).ok_or_else(unavailable)?;
            ensure!(name != other, unavailable());
        }
    }
    Ok(())
}

impl Service {
    pub(in crate::service) async fn remove_storage(
        &self,
        engine: &Engine,
        inspect: &Value,
    ) -> Result<()> {
        let plan = removal(inspect)?;
        let summaries = engine.all_mounts().await?;
        match plan {
            Removal::Volume(name) => {
                unshared_volume(&summaries, name)?;
                engine.call("removeVolume", json!([name])).await?;
            }
            Removal::Bind(host) => {
                let endpoint = &engine.environment()["dockerHost"];
                // A remote daemon's /home or /tmp is unrelated to the Launcher's.
                ensure!(
                    matches!(text(&endpoint["kind"]), "unix" | "npipe")
                        || matches!(
                            text(&endpoint["host"]),
                            "127.0.0.1" | "::1" | "[::1]" | "localhost"
                        ),
                    unavailable()
                );
                let path = PathBuf::from(host);
                let mut protected = vec![
                    self.data.clone(),
                    self.root.clone(),
                    self.executable.clone(),
                ];
                protected.extend(dirs::home_dir());
                let dir = path.clone();
                tokio::task::spawn_blocking(move || {
                    validate_folder(&dir, &protected)?;
                    unshared_folder(&summaries, &dir)
                })
                .await??;
                let source = if wsl(engine) {
                    wsl_source(host).unwrap_or_else(|| host.to_owned())
                } else {
                    host.to_owned()
                };
                let image = nonempty(&inspect["Image"])
                    .or_else(|| nonempty(&inspect["Config"]["Image"]))
                    .ok_or_else(unavailable)?;
                engine
                    .call("removeBindMountContents", json!([image, source]))
                    .await?;
                // Only remove the empty directory. Never recurse from the host if
                // the mount changed or files appeared during the cleanup.
                fs::remove_dir(path).await?;
            }
        }
        Ok(())
    }

    pub(in crate::service) async fn enrich_storage(&self, engine: &Engine, containers: &mut Value) {
        let Some(rows) = containers.as_array_mut() else {
            return;
        };
        stream::iter(rows.iter_mut())
            .for_each_concurrent(4, |row| async move {
                let Some(id) = nonempty(&row["containerId"]) else {
                    return;
                };
                row["workspaceStorage"] = match engine.call("inspectContainer", json!([id])).await {
                    Ok(inspect) => from_inspect(&inspect),
                    Err(_) => from_labels(&row["labels"]),
                };
            })
            .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn labels_alone_can_never_authorize_deletion_or_opening() {
        let mut inspection =
            json!({"Config":{"Labels":{(MODE):HOST,(HOST_PATH):"/data",(PERSISTENT):"true"}}});
        assert!(removal(&inspection).is_err());
        assert!(host_path(&inspection).is_none());
        for invalid in [
            json!({"Type":"bind","Source":"/other","Destination":TARGET}),
            json!({"Type":"bind","Source":"/data","Destination":"/a0"}),
            json!({"Type":"volume","Name":"abc","Destination":TARGET}),
            json!({"Type":"bind","Source":"/data","RW":false,"Destination":TARGET}),
        ] {
            inspection["Mounts"] = json!([invalid]);
            assert!(removal(&inspection).is_err());
        }
        inspection["Mounts"] = json!([{"Type":"bind","Source":"/data","Destination":TARGET}]);
        assert_eq!(removal(&inspection).unwrap(), Removal::Bind("/data"));
        inspection["Config"]["Labels"][MODE] = CUSTOM.into();
        assert!(removal(&inspection).is_err());
        inspection["Config"]["Labels"] = json!({});
        inspection["Mounts"] = json!([{"Type":"volume","Name":"a0-data","Destination":TARGET}]);
        assert_eq!(removal(&inspection).unwrap(), Removal::Volume("a0-data"));
        for invalid in [
            "",
            "name with spaces",
            "/var/lib/docker/volumes/other",
            "..",
        ] {
            inspection["Mounts"][0]["Name"] = invalid.into();
            assert!(removal(&inspection).is_err());
        }
    }

    #[test]
    fn cleanup_refuses_overlaps_and_incomplete_mount_reports() {
        let parent = tempdir().unwrap();
        let target = parent.path().join("workspace");
        let child = target.join("child");
        let sibling = parent.path().join("separate");
        std::fs::create_dir_all(&child).unwrap();
        std::fs::create_dir(&sibling).unwrap();
        let bind = |path: &Path| json!([{"Mounts":[{"Type":"bind","Source":path}]}]);
        for path in [parent.path(), target.as_path(), child.as_path()] {
            assert!(unshared_folder(&bind(path), &target).is_err());
        }
        assert!(unshared_folder(&bind(&sibling), &target).is_ok());
        assert!(unshared_folder(&json!([{"Mounts":[{"Type":"bind"}]}]), &target).is_err());
        let volumes = json!([{"Mounts":[{"Type":"volume","Name":"shared"}]}]);
        assert!(unshared_volume(&volumes, "shared").is_err());
        assert!(unshared_volume(&volumes, "separate").is_ok());
    }

    #[test]
    fn cleanup_rejects_protected_paths_traversal_and_symlinks() {
        let dir = tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let protected = base.join("home");
        let workspace = base.join("instance");
        std::fs::create_dir(&protected).unwrap();
        std::fs::create_dir(&workspace).unwrap();
        let protected_dirs = [protected.clone()];
        assert!(validate_folder(&workspace, &protected_dirs).is_ok());
        for path in [
            base.as_path(),
            protected.as_path(),
            base.ancestors().last().unwrap(),
            Path::new("relative"),
        ] {
            assert!(validate_folder(path, &protected_dirs).is_err());
        }
        // Joining a verbatim Windows path can normalize away the traversal
        // before the validator sees it. Supply the original path as entered.
        let mut traversal = protected.into_os_string();
        traversal.push(std::path::MAIN_SEPARATOR_STR);
        traversal.push("..");
        traversal.push(std::path::MAIN_SEPARATOR_STR);
        traversal.push("instance");
        assert!(validate_folder(Path::new(&traversal), &protected_dirs).is_err());
        #[cfg(unix)]
        {
            let link = base.join("link");
            std::os::unix::fs::symlink(&workspace, &link).unwrap();
            std::fs::create_dir(workspace.join("usr")).unwrap();
            assert!(validate_folder(&link, &protected_dirs).is_err());
            assert!(validate_folder(&link.join("usr"), &protected_dirs).is_err());
        }
    }
}
