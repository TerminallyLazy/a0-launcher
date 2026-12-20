use super::super::code;
use super::*;
use std::fs;
use tempfile::tempdir;

#[tokio::test]
async fn onboarding_only_advances_and_unreadable_profiles_are_not_reset() -> Result<()> {
    let root = tempdir()?;
    let s = Service::fixture(root.path());
    let path = root.path().join("docker_manager/state.json");
    assert_eq!(s.store("readOnboarding", json!([])).await?, "new");
    let first = s
        .store("writeRuntimeSetupResume", json!([{"reason":"reboot"}]))
        .await?;
    assert_eq!(s.store("readOnboarding", json!([])).await?, "local");
    let second = s
        .store("writeRuntimeSetupResume", json!([{"reason":"continue"}]))
        .await?;
    assert_eq!(first["createdAt"], second["createdAt"]);
    assert_eq!(s.store("clearRuntimeSetupResume", json!([])).await?, true);
    s.store("writeOnboarding", json!(["local"])).await?;
    let stale = s.store("readJson", json!([path, null])).await?;
    let evidence = json!([{"containers":[{"containerName":"previous"}]}]);
    assert_eq!(s.store("readOnboarding", evidence).await?, "complete");
    let (write, local) = tokio::join!(
        s.store("writeJson", json!([path, stale])),
        s.store("writeOnboarding", json!(["local"]))
    );
    write?;
    assert_eq!(local?, "complete");
    assert_eq!(
        Service::fixture(root.path())
            .store("readOnboarding", json!([]))
            .await?,
        "complete"
    );
    fs::write(&path, b"{broken")?;
    assert!(s.store("readOnboarding", json!([])).await.is_err());
    assert!(
        s.store("writeRetentionPolicy", json!([{"keepCount":5}]))
            .await
            .is_err()
    );
    assert_eq!(fs::read(&path)?, b"{broken");
    Ok(())
}

#[tokio::test]
async fn history_and_existing_instances_signal_completed_onboarding() -> Result<()> {
    let root = tempdir()?;
    let s = Service::fixture(root.path());
    let path = root.path().join("docker_manager/state.json");
    fs::create_dir_all(path.parent().unwrap())?;
    for previous in [
        json!({"remoteInstances":[{"id":"r","url":"https://example.test"}]}),
        json!({"localInstanceNames":{"fedcba":"Test"}}),
        json!({"hostAccess":{"instances":{"local:old":{"configured":true}}}}),
    ] {
        fs::write(&path, serde_json::to_vec(&previous)?)?;
        assert_eq!(s.store("readOnboarding", json!([])).await?, "complete");
    }
    fs::write(&path, br#"{"hostAccess":{"onboardingComplete":true}}"#)?;
    assert_eq!(s.store("readOnboarding", json!([])).await?, "new");
    s.store(
        "writeRuntimeIdentityCache",
        json!([{"entries":{"local:old":{"runtimeSource":{"branch":"ready"}}}}]),
    )
    .await?;
    assert_eq!(s.store("readOnboarding", json!([])).await?, "complete");
    Ok(())
}

#[tokio::test]
async fn settings_partial_saves_preserve_installation_identity_and_individual_choices() -> Result<()>
{
    let root = tempdir()?;
    let s = Service::fixture(root.path());
    let first = s.store("readProfile", json!([])).await?;
    assert_eq!(first["portPreferences"], json!({"ui":8880,"ssh":55022}));
    assert_eq!(first["storagePreferences"]["hostRoot"], "~/agent-zero");
    assert_eq!(
        first["instanceDefaults"]["models"]["Embedding"]["provider"],
        "huggingface"
    );
    assert_eq!(first["a0Tag"]["enabled"], false);
    let id = text(&first["hostAccess"]["installationId"]);
    assert!(!id.is_empty());
    let target = json!(["remote","vps",{"configured":true,"folder":"/work","scopes":{"computer_use":false}}]);
    s.store("writeInstanceHostAccess", target).await?;
    s.store(
        "writeInstanceHostAccess",
        json!(["local","abc",{"configured":false}]),
    )
    .await?;
    s.store(
        "writeSettings",
        json!([{"portPreferences":{"ui":7777},
        "hostAccess":{"defaults":{"masterEnabled":false}},
        "a0Tag":{"enabled":true,"instanceKey":"remote:vps","defaultProfile":"editor"}}]),
    )
    .await?;
    let saved = s
        .store(
            "writeSettings",
            json!([{
                "portPreferences":{"ui":7000,"ssh":7000},
                "a0Tag":{"enabled":true,"instanceKey":"remote:vps","defaultProfile":""},
                "instanceDefaults":{"models":{"Main":{"model":"test"}}},
                "storagePreferences":{"mode":"named_volume","volumePrefix":"custom v1"},
                "hostAccess":{"installationId":"untrusted","instances":{},"defaults":{"folder":"/local"}}
            }]),
        )
        .await?;
    assert_eq!(
        saved["saved"],
        json!({"portPreferences":false,"storagePreferences":true,
        "a0Tag":false,"instanceDefaults":true,"hostAccess":true})
    );
    assert_eq!(
        saved["hostAccess"]["instances"]["local:abc"]["folder"],
        "/local"
    );
    let reloaded = Service::fixture(root.path())
        .store("readProfile", json!([]))
        .await?;
    assert_eq!(reloaded["hostAccess"]["installationId"], id);
    assert_eq!(
        reloaded["hostAccess"]["instances"]["remote:vps"]["folder"],
        "/work"
    );
    assert_eq!(reloaded["hostAccess"]["defaults"]["masterEnabled"], false);
    assert_eq!(reloaded["portPreferences"]["ui"], 7777);
    assert_eq!(reloaded["storagePreferences"]["volumePrefix"], "custom-v1");
    assert_eq!(
        reloaded["instanceDefaults"]["models"]["Main"]["model"],
        "test"
    );
    assert_eq!(reloaded["a0Tag"]["defaultProfile"], "editor");
    Ok(())
}

#[tokio::test]
async fn urls_appearance_and_health_trust_survive_partial_edits() -> Result<()> {
    let root = tempdir()?;
    let s = Service::fixture(root.path());
    let first = s
        .store(
            "writeRemoteInstance",
            json!([{"url":"EXAMPLE.test:8080","allowUntrustedCertificate":true}]),
        )
        .await?;
    let id = text(&first["id"]);
    assert_eq!(first["url"], "http://example.test:8080/");
    let edited = s
        .store(
            "writeRemoteInstance",
            json!([{"url":first["url"],"name":"Server"}]),
        )
        .await?;
    assert_eq!(edited["id"], id);
    assert_eq!(edited["allowUntrustedCertificate"], true);
    s.store("writeRemoteInstance", json!([{"url":"other.test"}]))
        .await?;
    let duplicate = s
        .store("writeRemoteInstance", json!([{"id":id,"url":"other.test"}]))
        .await
        .unwrap_err();
    assert_eq!(code(&duplicate), "INVALID_REMOTE_INSTANCE");
    for url in [
        "https://user:password@example.test/",
        "ftp://example.test/",
        "",
    ] {
        assert!(
            s.store("writeRemoteInstance", json!([{"url":url}]))
                .await
                .is_err()
        );
    }
    for icon in ["language", "data:image/png;base64,iVBORw0KGgo=", ""] {
        let edited=s.store("writeRemoteInstance",json!([{"id":id,"url":first["url"],"allowUntrustedCertificate":"true","color":"#ABC123","icon":icon}])).await?;
        assert!(edited.get("allowUntrustedCertificate").is_none());
        assert_eq!(edited["name"], "Server");
        s.store(
            "writeLocalInstanceAppearance",
            json!(["abcdef",{"color":"#ABC123","icon":icon}]),
        )
        .await?;
        let state = s.store("readProfile", json!([])).await?;
        assert_eq!(state["localInstanceColors"]["abcdef"], "#abc123");
        assert_eq!(text(&state["localInstanceIcons"]["abcdef"]), icon);
        assert_eq!(state["remoteInstances"][0]["color"], "#abc123");
        assert_eq!(text(&state["remoteInstances"][0]["icon"]), icon);
    }
    assert_eq!(normalize_instance_color("var(--red)"), "");
    assert_eq!(normalize_instance_favicon("data:text/html;base64,YQ=="), "");
    assert_eq!(
        normalize_instance_icon(&format!("data:image/png;base64,{}", "A".repeat(90 * 1024))),
        ""
    );
    Ok(())
}

#[tokio::test]
async fn credentials_follow_the_origin_and_never_leak_into_profile_or_metadata() -> Result<()> {
    let root = tempdir()?;
    let s = Service::fixture(root.path());
    let first = s
        .store(
            "writeRemoteInstance",
            json!([{"url":"https://server.test/a0"}]),
        )
        .await?;
    let id = text(&first["id"]);
    let initial = json!({"username":"  synthetic  user ","password":"  test   secret  "});
    let (local, remote, rename, prefs) = tokio::join!(
        s.store("writeLocalInstanceCredentials", json!(["abcdef", initial])),
        s.store("writeRemoteInstanceCredentials", json!([id, initial])),
        s.store("writeLocalInstanceName", json!(["abcdef", "test"])),
        s.store("writeRetentionPolicy", json!([{"keepCount":7}]))
    );
    local?;
    let metadata = remote?;
    rename?;
    prefs?;
    assert_eq!(s.secrets.borrow().len(), 2);
    assert_eq!(metadata["username"], "synthetic user");
    assert!(!metadata.to_string().contains("secret"));
    assert!(!metadata.to_string().contains("credentialId"));
    let profile = s.store("readProfile", json!([])).await?;
    assert_eq!(profile["remoteInstanceCredentials"][id], metadata);
    assert_eq!(profile["retentionPolicy"]["keepCount"], 7);
    assert_eq!(profile["localInstanceNames"]["abcdef"], "test");
    assert_eq!(
        s.store("readLocalInstanceCredentials", json!(["abcdef"]))
            .await?["password"],
        initial["password"]
    );
    let path = root.path().join("docker_manager/state.json");
    let raw = fs::read_to_string(&path)?;
    assert!(!raw.contains("secret"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(fs::metadata(&path)?.permissions().mode() & 0o077, 0);
    }
    for path in ["https://server.test:8443/", "https://server.test/moved"] {
        s.store("writeRemoteInstance", json!([{"id":id,"url":path}]))
            .await?;
        let current = s
            .store("readRemoteInstanceCredentialsMetadata", json!([]))
            .await?;
        let login = s.store("readRemoteInstanceCredentials", json!([id])).await;
        if path.ends_with("moved") {
            assert_eq!(current[id], metadata);
            assert_eq!(login?["password"], initial["password"]);
        } else {
            assert_eq!(current[id]["needsReentry"], true);
            assert!(current[id].get("username").is_none());
            assert_eq!(code(&login.unwrap_err()), "CREDENTIALS_UNREADABLE");
        }
    }
    s.store(
        "writeRemoteInstanceCredentials",
        json!([id,{"username":"test","password":"replacement"}]),
    )
    .await?;
    assert_eq!(s.secrets.borrow().len(), 2);
    s.store("deleteRemoteInstance", json!([id])).await?;
    s.store("deleteLocalInstanceCredentials", json!(["abcdef"]))
        .await?;
    assert!(s.secrets.borrow().is_empty());
    assert!(
        s.store("readRemoteInstanceCredentials", json!([id]))
            .await?
            .is_null()
    );
    Ok(())
}

#[tokio::test]
async fn legacy_blobs_survive_unrelated_edits_and_failed_new_saves() -> Result<()> {
    let root = tempdir()?;
    let s = Service::fixture(root.path());
    let path = root.path().join("docker_manager/state.json");
    let record = json!({"version":1,"username":"original","encryptedPassword":"dGVzdA=="});
    s.store(
        "writeJson",
        json!([path,{
            "localInstanceCredentials":{"abc":record,"def":record},
            "remoteInstances":[{"id":"test","url":"https://example.test/"}],
            "remoteInstanceCredentials":{"test":record}
        }]),
    )
    .await?;
    s.store(
        "writeRemoteInstance",
        json!([{"id":"test","url":"https://example.test/","name":"Renamed"}]),
    )
    .await?;
    let snapshot = s.store("readProfile", json!([])).await?;
    assert_eq!(
        snapshot["localInstanceCredentials"]["abc"],
        json!({"containerId":"abc","saved":true,"updatedAt":"","needsReentry":true})
    );
    assert_eq!(
        snapshot["remoteInstanceCredentials"]["test"],
        json!({"instanceId":"test","saved":true,"updatedAt":"","needsReentry":true})
    );
    let old = s
        .store("readLocalInstanceCredentials", json!(["abc"]))
        .await
        .unwrap_err();
    assert_eq!(code(&old), "CREDENTIALS_UNREADABLE");
    let saved = fs::read(&path)?;
    let update = json!(["abc",{"username":"new","password":"example"}]);
    fs::write(&path, b"invalid")?;
    assert!(
        s.store("writeLocalInstanceCredentials", update.clone())
            .await
            .is_err()
    );
    assert!(s.secrets.borrow().is_empty());
    fs::write(&path, &saved)?;
    s.store("writeLocalInstanceCredentials", update).await?;
    let profile = s.store("readJson", json!([path, null])).await?;
    assert_eq!(profile["localInstanceCredentials"]["abc"]["version"], 2);
    assert_eq!(profile["localInstanceCredentials"]["def"], record);
    assert_eq!(profile["remoteInstanceCredentials"]["test"], record);
    Ok(())
}

#[tokio::test]
async fn invalid_workspace_does_not_discard_other_edits() -> Result<()> {
    let root = tempdir()?;
    let s = Service::fixture(root.path());
    let before = s
        .settings_action(
            "setStoragePreferences",
            &json!({"hostRoot":"~/プロジェクト"}),
        )
        .await?;
    let invalid = json!({"mode":"named_volume","hostRoot":"x".repeat(513)});
    let settings = s
        .settings_action(
            "setSettings",
            &json!({
                "instanceDefaults":{"models":{"Main":{"model":"custom"}}},
                "storagePreferences":invalid
            }),
        )
        .await?;
    assert_eq!(settings["saved"]["storagePreferences"], false);
    assert_eq!(settings["storagePreferences"], before);
    let saved = Service::fixture(root.path())
        .store("readProfile", json!([]))
        .await?;
    assert_eq!(
        saved["instanceDefaults"]["models"]["Main"]["model"],
        "custom"
    );
    assert_eq!(saved["storagePreferences"], before);
    assert_eq!(
        code(
            &s.settings_action("setStoragePreferences", &invalid)
                .await
                .unwrap_err()
        ),
        "INVALID_STORAGE_PREFERENCES"
    );
    Ok(())
}

#[tokio::test]
async fn remote_grants_follow_origins_and_removed_ids_cannot_be_edited() -> Result<()> {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempdir()?;
            let s = Service::fixture(root.path());
            let first = s
                .settings_action(
                    "addRemoteInstance",
                    &json!({"url":"https://old.test/a","allowUntrustedCertificate":true}),
                )
                .await?;
            let id = text(&first["id"]);
            let key = format!("remote:{id}");
            let other_tag = json!({"version":1,"enabled":true,"instanceKey":"local:ab","defaultProfile":"test"});
            s.store("writeSettings", json!([{"a0Tag":other_tag}])).await?;
            s.store("writeInstanceHostAccess", json!(["remote", id, {
        "configured":true,"masterEnabled":true,"folder":"/fixture","scopes":{"files":true}
    }])).await?;
            let profile = s.store("readProfile", json!([])).await?;
            *s.cached.borrow_mut() = profile;
            for (url, enabled) in [
                ("https://old.test:443/b", true),
                ("https://old.test:8443/b", false),
            ] {
                s.settings_action("updateRemoteInstance", &json!({"id":id,"url":url}))
                    .await?;
                let saved = Service::fixture(root.path())
                    .store("readProfile", json!([]))
                    .await?;
                assert_eq!(
                    saved["remoteInstances"][0]["allowUntrustedCertificate"] == true,
                    enabled
                );
                let host = &saved["hostAccess"]["instances"][&key];
                assert_eq!(host["configured"], enabled);
                assert_eq!(host["masterEnabled"], enabled);
                assert_eq!(host["folder"], "/fixture");
                assert_eq!(s.cached.borrow()["hostAccess"]["instances"][&key], *host);
            }
            s.settings_action("clearRemoteInstanceCredentials", &json!({"id":id}))
                .await?;
            let saved = s.store("readProfile", json!([])).await?;
            assert_eq!(saved["hostAccess"]["instances"][&key]["folder"], "/fixture");
            s.settings_action("deleteRemoteInstance", &json!({"id":id}))
                .await?;
            let saved = s.store("readProfile", json!([])).await?;
            for state in [&saved, &*s.cached.borrow()] {
                assert!(state["hostAccess"]["instances"].get(&key).is_none());
                assert_eq!(state["a0Tag"], other_tag);
                assert_eq!(state["remoteInstances"], json!([]));
            }
            // A form that was already open must not resurrect the deleted key.
            // Another saved target can remain selected while its Engine is offline.
            let stale = json!({"enabled":true,"instanceKey":key,"defaultProfile":"test"});
            for (tag, accepted) in [(stale, false), (other_tag.clone(), true)] {
                let reply = s.settings_action("setSettings", &json!({
                    "a0Tag":tag,
                    "portPreferences":{"ui":39001,"ssh":39002}
                })).await?;
                assert_eq!(reply["saved"]["a0Tag"], accepted);
                assert_eq!(reply["saved"]["portPreferences"], true);
                assert_eq!(s.store("readA0TagSettings", json!([])).await?, other_tag);
                assert_eq!(s.cached.borrow()["a0Tag"], other_tag);
            }
            for action in ["updateRemoteInstance", "clearRemoteInstanceCredentials"] {
                assert_eq!(
                    code(
                        &s.settings_action(action, &json!({"id":id}))
                            .await
                            .unwrap_err()
                    ),
                    "INSTANCE_NOT_FOUND"
                );
            }
            Ok(())
        })
        .await
}
