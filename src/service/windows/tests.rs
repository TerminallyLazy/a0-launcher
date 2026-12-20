use super::*;

#[test]
fn reboot_resume_without_admin_uses_wsl_list_evidence() {
    for listing in [
        "Default Version: 2\nError code: Wsl/WSL_E_DEFAULT_DISTRO_NOT_FOUND",
        "Windows Subsystem for Linux has no installed distributions.",
        "Il sottosistema Windows per Linux non ha distribuzioni installate.",
        "  NAME   STATE    VERSION\r\n* docker-desktop Stopped 2\r\n",
    ] {
        let raw = listing
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>();
        let setup = client_setup(features_visible(&decode(&raw)));
        assert_eq!(setup["mode"], "wsl_distribution");
        assert!(setup["requiresAdmin"].is_null());
    }
    let disabled = client_setup(features_visible(
        "WSL_E_WSL_OPTIONAL_COMPONENT_REQUIRED\nNAME STATE VERSION",
    ));
    assert_eq!(disabled["mode"], "wsl_feature");
    assert_eq!(disabled["requiresAdmin"], true);
    assert_eq!(disabled["requiresRestart"], true);
}

#[test]
fn server_guidance_never_proposes_a_desktop_install() {
    for (listing, enabled) in [
        (None, false),
        (Some(""), false),
        (Some("no installed distributions"), true),
        (Some("Ubuntu Running 2"), true),
    ] {
        let result = server_assessment(listing, enabled);
        assert_eq!(result["state"], "manual_install");
        assert!(result["mode"].is_null());
        assert_eq!(result["manualUrl"], SERVER_GUIDE);
        if listing == Some("") {
            assert_eq!(result["manualCommand"], INSTALL_FEATURES);
        }
        if listing == Some("no installed distributions") {
            assert!(text(&result["detail"]).contains("nested virtualization"));
        }
    }
}

#[tokio::test]
async fn finds_the_exact_per_user_desktop_executable() {
    let dir = tempfile::tempdir().unwrap();
    let local = dir.path().join("O'Brien");
    let file = local.join("Programs/DockerDesktop/Docker Desktop.exe");
    let roots = [Some(dir.path().to_owned()), None, Some(local)];
    assert!(find_desktop(roots.clone()).await.is_none());
    tokio::fs::create_dir_all(file.parent().unwrap())
        .await
        .unwrap();
    tokio::fs::write(&file, b"").await.unwrap();
    assert_eq!(find_desktop(roots).await, Some(file));
    let setup = desktop_stopped();
    assert_eq!(setup["mode"], "docker_desktop");
    assert_eq!(setup["state"], "engine_stopped");
    assert!(setup["manualUrl"].is_null());
}

#[test]
fn commands_never_fall_back_to_default_or_desktop_distributions() {
    for value in [
        "",
        "--help",
        " Ubuntu",
        "docker-desktop",
        "DOCKER-DESKTOP-DATA",
        "a\nb",
    ] {
        assert!(wsl_cmd(value, true, "true").is_err());
    }
    let cmd = wsl_cmd("Ubuntu Test", true, "true").unwrap();
    let args = cmd.as_std().get_args().collect::<Vec<_>>();
    assert_eq!(
        args,
        [
            "-d",
            "Ubuntu Test",
            "-u",
            "root",
            "--exec",
            "sh",
            "-lc",
            "true"
        ]
    );
}
