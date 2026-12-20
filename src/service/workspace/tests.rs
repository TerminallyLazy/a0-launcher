use super::*;
use tempfile::tempdir;

fn engine(flavor: &str) -> Engine {
    // Building the API client does not make any requests.
    Engine::new(&json!({"dockerHost":"tcp://127.0.0.1:2375","dockerFlavor":flavor})).unwrap()
}

#[tokio::test]
async fn creation_is_isolated_even_when_names_collide_or_exact_is_the_saved_default() {
    let dir = tempdir().unwrap();
    let svc = Service::fixture(dir.path());
    let input = json!({"preferences":{"hostRoot":dir.path(),"hostPathMode":"exact"},
        "override":{"hostPathMode":"per_instance"},"instanceName":"Ada Lovelace","containerName":"a0-app"});
    let (first, second) = tokio::join!(svc.resolve_storage(&input), svc.resolve_storage(&input));
    let mut paths = [first, second].map(|r| r.unwrap()["hostPath"].as_str().unwrap().to_string());
    paths.sort();
    let mut expected = ["Ada-Lovelace", "Ada-Lovelace-2"].map(|name| {
        dir.path()
            .join(name)
            .join("usr")
            .to_str()
            .unwrap()
            .to_owned()
    });
    expected.sort();
    assert_eq!(paths, expected);
    assert!(paths.iter().all(|path| Path::new(path).is_dir()));
    let exact = dir.path().join("Données");
    let storage = svc
        .resolve_storage(
            &json!({"preferences":{},"override":{"storageMode":"host_directory",
        "hostPathMode":"exact","hostRoot":exact}}),
        )
        .await
        .unwrap();
    assert_eq!(
        storage["mount"],
        json!({"Type":"bind","Source":exact,"Target":TARGET})
    );
    assert!(exact.is_dir());
    let cloned = svc
        .resolve_storage(
            &json!({"preferences":{"hostRoot":exact,"hostPathMode":"exact"},
        "sourcePath":exact,"override":{"hostPathMode":"per_instance"},"instanceName":"copy"}),
        )
        .await
        .unwrap();
    assert_eq!(
        cloned["hostPath"],
        json!(dir.path().join("copy").join("usr"))
    );
    assert_eq!(std::fs::read_dir(&exact).unwrap().count(), 0);

    assert_eq!(folder_name("..", "fallback"), "fallback");
    for invalid in ["a\nb".to_owned(), "a".repeat(513)] {
        let override_value = storage_override(&json!({"hostRoot":invalid}));
        assert!(expand_root(text(&override_value["hostRoot"])).is_err());
    }
}

#[tokio::test]
async fn replace_only_workspace_and_drop_obsolete_storage_labels() {
    let dir = tempdir().unwrap();
    let svc = Service::fixture(dir.path());
    let engine = engine("docker_engine");
    let mut create = json!({"HostConfig":{"Mounts":[{"Target":TARGET},{"Target":"/cache"}],
        "Binds":["/root:/a0","/old:/a0/usr:rw","D:\\old:/a0/usr","/app:/app:ro"]},
        "Labels":{(HOST_PATH):"/old","keep":"value"}});
    let storage = svc
        .resolve_storage(
            &json!({"preferences":{"mode":"named_volume","volumePrefix":"test"},
        "containerName":"a0-1"}),
        )
        .await
        .unwrap();
    apply(&mut create, &storage, false, &engine).unwrap();
    assert_eq!(
        create["HostConfig"]["Mounts"],
        json!([{"Target":"/cache"},{"Type":"volume","Source":"test-a0-1-usr","Target":TARGET}])
    );
    assert_eq!(
        create["HostConfig"]["Binds"],
        json!(["/root:/a0", "/app:/app:ro"])
    );
    let labels = &create["Labels"];
    assert_eq!(labels["keep"], "value");
    assert_eq!(labels[VOLUME_NAME], "test-a0-1-usr");
    assert!(labels.get(HOST_PATH).is_none());
    let storage = svc
        .resolve_storage(
            &json!({"preferences":{"mode":"named_volume"},"override":{"storageMode":"ephemeral"}}),
        )
        .await
        .unwrap();
    apply(&mut create, &storage, false, &engine).unwrap();
    assert_eq!(create["HostConfig"]["Mounts"], json!([{"Target":"/cache"}]));
    assert!(create["Labels"].get(VOLUME_NAME).is_none());
    let selected = from_inspect(&json!({"Config":{"Labels":create["Labels"]}}));
    assert_eq!(selected["mode"], EPHEMERAL);
    assert_eq!(selected["migrationAvailable"], true);
    assert_eq!(selected["legacy"], false);
    assert_eq!(from_inspect(&json!({}))["mode"], "legacy_ephemeral");
}

#[test]
fn wsl_uses_mapped_mount_without_overwriting_native_folder() {
    let windows = r"C:\Users\Ada Lovelace\agent-zero\usr";
    let mapped = "/mnt/c/Users/Ada Lovelace/agent-zero/usr";
    let storage = json!({"hostPath":windows,"mode":HOST,"persistent":true,
        "mount":{"Type":"bind","Source":windows,"Target":TARGET}});
    for (flavor, source) in [("wsl_engine", mapped), ("docker_desktop", windows)] {
        let mut create = json!({});
        apply(&mut create, &storage, false, &engine(flavor)).unwrap();
        assert_eq!(create["HostConfig"]["Mounts"][0]["Source"], source);
        assert_eq!(create["Labels"][HOST_PATH], windows);
        let view = from_inspect(&json!({"Config":{"Labels":create["Labels"]},
            "Mounts":[{"Type":"bind","Source":source,"Destination":TARGET}]}));
        assert_eq!(view["hostPath"], windows);
    }
}

#[test]
fn repository_mount_yields_to_specific_mount_and_custom_bind_survives() {
    let dir = tempdir().unwrap();
    let mut inspect = json!({"Mounts":[{"Type":"bind","Source":dir.path(),"Destination":"/a0/"}]});
    assert_eq!(host_path(&inspect), Some(dir.path().join("usr")));
    assert_eq!(from_inspect(&inspect)["mode"], CUSTOM);
    inspect["Mounts"]
        .as_array_mut()
        .unwrap()
        .push(json!({"Type":"volume","Name":"test-volume",
        "Source":"/var/lib/docker/volumes/test-volume/_data","Destination":TARGET}));
    assert_eq!(host_path(&inspect), None);
    assert_eq!(from_inspect(&inspect)["volumeName"], "test-volume");
    let mut custom = json!({"HostConfig":{"Binds":["/custom:/a0/usr:rw"]}});
    apply(&mut custom, &Value::Null, true, &engine("docker_engine")).unwrap();
    assert_eq!(custom["Labels"][MODE], CUSTOM);
    assert_eq!(custom["HostConfig"]["Binds"][0], "/custom:/a0/usr:rw");
}

#[tokio::test]
async fn an_empty_repository_can_be_cloned_without_creating_its_usr_folder() {
    let dir = tempdir().unwrap();
    let source = dir.path().join("usr");
    let target = dir.path().join("new");
    assert_eq!(clone_root(target.clone(), &source).await.unwrap(), target);
    assert_eq!(
        clone_root(source.join("clone"), &source).await.unwrap(),
        dir.path()
    );
    assert!(!source.exists());
    assert!(
        clone_root(target.clone(), &dir.path().join("absent/usr"))
            .await
            .is_err()
    );
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("dangling", &source).unwrap();
        assert!(clone_root(target, &source).await.is_err());
    }
}
