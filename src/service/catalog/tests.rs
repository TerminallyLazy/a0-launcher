use super::*;

#[test]
fn official_install_allowlist_and_installed_activation_are_distinct() {
    for tag in [
        "v0.9.8",
        "v1.20",
        "v1.20.1",
        "v3",
        "latest",
        "ready",
        "testing",
        "local",
        "development",
        "main",
    ] {
        assert_eq!(install_tag(tag).unwrap(), tag);
    }
    for tag in ["1.20", "v1", "v4", "v1.02", "v1.20.0-beta", "my-build"] {
        assert!(!is_release(tag));
        assert_eq!(code(&install_tag(tag).unwrap_err()), "TAG_NOT_ALLOWED");
        assert_eq!(activate_tag(tag).unwrap(), tag);
    }
    for tag in [
        "v1.20/evil",
        ":tag",
        "-argument",
        "../v3",
        "á",
        "v1.20 x",
        &"x".repeat(129),
    ] {
        assert_eq!(code(&activate_tag(tag).unwrap_err()), "INVALID_TAG");
    }
}

#[test]
fn a_single_registry_gap_is_tolerated_and_two_end_the_catalog() {
    let mut data = json!({
        "releases":[{"tag":"v1.6"},{"tag":"v1.5"},{"tag":"v1.4"},{"tag":"v1.3"},{"tag":"v1.2"},{"tag":"v1.1"}],
        "tags":["v1.6","v1.4","v1.1"]
    });
    let tags: Vec<_> = visible_releases(&data)
        .into_iter()
        .map(|r| text(&r["tag"]))
        .collect();
    assert_eq!(tags, ["v1.6", "v1.4"]);
    data["tags"] = Value::Null;
    assert_eq!(visible_releases(&data).len(), 6);
}

#[test]
fn channel_identity_stays_with_the_actual_image_after_a_repull() {
    let releases = json!({"releases":[{"tag":"v2.0"},{"tag":"v1.10"}]});
    let images = json!([
        {"tag":"ready","imageId":"new","repoDigests":["org/image@sha256:1234567890abcdef"]},
        {"tag":"latest","imageId":"another","repoDigests":["org/image@sha256:ffffffffffffffff"]},
        {"tag":"v1.9","imageId":"old"},{"tag":"v1.10","imageId":"old"}
    ]);
    let entries = json!({
        "ready":{"status":"installable","digest":"sha256:1234567890abcdef","tagUpdatedAt":"2026-06-24T12:00:00Z"},
        "v2.0":{"status":"installable","digest":"sha256:1234567890abcdef"},
        "latest":{"status":"installable","digest":"sha256:1234567890abcdef"}
    });
    let mut containers = json!([
        {"imageId":"old","labels":{"a0.launcher.versionTag":"ready"}},
        {"imageId":"absent","tag":"ready"},
        {"imageId":"new","imageRef":"registry:5000/org/image:ready"},
        {"imageId":"another","versionTag":"latest"}
    ]);
    let inventory = Inventory::new(&releases, &images, &containers, "org/image");
    let rows = inventory.versions(&entries, &mut containers, &Value::Null);
    assert_eq!(containers[0]["matchedReleaseTag"], "v1.10");
    assert!(containers[1]["matchedReleaseTag"].is_null());
    assert_eq!(containers[2]["matchedReleaseTag"], "v2.0");
    assert!(containers[3]["matchedReleaseTag"].is_null());
    assert_eq!(rows[0]["matchedReleaseTag"], "");
    assert_eq!(rows[0]["publishedReleaseTag"], "v2.0");
    assert_eq!(
        rows[0]["digestHint"],
        "Published: 1234567890ab / Local: ffffffffffff"
    );
    assert_eq!(rows[1]["updatedAt"], "2026-06-24T12:00:00.000Z");
    assert_eq!(rows[1]["matchHint"], "Matches published version 2.0");
}

#[test]
fn offline_versions_use_local_evidence_and_keep_custom_builds_separate() {
    let data = json!({"releases":[{"tag":"v1.21"},{"tag":"v1.20"}]});
    let images = json!([{"tag":"build-1"},{"tag":"build.1"},{"tag":"build_1"},{"tag":"zeta"},{"tag":"main"},{"tag":"local"},{"tag":"v1.21"},{"tag":"development"}]);
    let mut containers =
        json!([{"tag":"v1.20","state":"running","containerName":active_name("test/image")}]);
    let inventory = Inventory::new(&data, &images, &containers, "test/image");
    let op = json!({"status":"running","targetTag":"testing"});
    let rows = inventory.versions(&json!({}), &mut containers, &op);
    assert_eq!(rows[0]["matchedReleaseTag"], "v1.21");
    assert_eq!(rows[1]["matchedReleaseTag"], "");
    assert_eq!(rows[3]["availability"], "installing");
    assert_eq!(rows[4]["channelBadges"], json!(["latest"]));
    assert_eq!(rows[5]["activeState"], "running");
    assert_eq!(rows[5]["availability"], "update_available");
    let locals: Vec<_> = rows
        .iter()
        .filter(|r| r["category"] == "local_build")
        .map(|r| text(&r["id"]))
        .collect();
    assert_eq!(
        locals,
        [
            "local",
            "development",
            "main",
            "build_1",
            "build-1",
            "build.1",
            "zeta"
        ]
    );
    assert_eq!(rows[6]["installability"], "unknown");
    assert!(rows[9]["installability"].is_null());
    assert_eq!(
        inventory.probe_tags(&json!([{"versionTag":"v1.19"}])),
        [
            "latest",
            "ready",
            "v3",
            "testing",
            "v1.21",
            "v1.20",
            "v1.19",
            "local",
            "development",
            "main"
        ]
    );
}

#[tokio::test]
async fn first_offline_launch_keeps_channels_without_inventing_a_release() {
    let dir = tempfile::tempdir().unwrap();
    let service = Service::fixture(dir.path());
    let data = json!({"offline":true,"releases":[],"lastSyncedAt":null});
    let empty = json!([]);
    let result = service
        .build_catalog(&data, &empty, &mut json!([]), &empty, false)
        .await
        .unwrap();
    assert_eq!(result["offline"], true);
    assert!(result["latestReleaseTag"].is_null());
    assert_eq!(array(&result["versions"]).len(), 4);
    assert_eq!(result["versions"][2]["id"], "v3");
}
