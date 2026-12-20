use super::{
    cli::{Action, Request},
    *,
};
use crate::service::code;
use std::{fs, path::Path};

fn load(root: &Path) -> (Project, Value) {
    files::load(root, false, CancellationToken::new()).unwrap()
}

#[tokio::test]
async fn only_main_can_save_to_the_current_project_and_new_files_cannot_clobber() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    fs::write(root.join("Dockerfile.dev"), "FROM scratch").unwrap();
    fs::write(root.join(".env"), "private").unwrap();
    fs::write(root.join("compose.yml"), "services: {}").unwrap();
    fs::create_dir(root.join("nested")).unwrap();
    fs::write(root.join("nested/other.yaml"), "ignored").unwrap();
    let (project, reply) = load(root);
    assert_eq!(reply["files"].as_array().unwrap().len(), 2);
    assert_eq!(reply["files"][0]["name"], "compose.yml");
    assert_eq!(reply["files"][1]["kind"], "dockerfile");
    assert!(reply.get("root").is_none());

    let service = Service::fixture(root);
    let mut body = json!({"projectToken":project.token, "fileName":"compose.yml",
        "content":"services:\n  app:\n    image: busybox\n","projectRoot":"/ignored"});
    service.projects.replace(Some(project));
    let save = "saveDeveloperProjectFile";
    let e = service
        .project_action("header", save, &body)
        .await
        .unwrap_err();
    assert_eq!(code(&e), "INVALID_INPUT");
    service.project_action("main", save, &body).await.unwrap();
    assert_eq!(
        fs::read_to_string(root.join("compose.yml")).unwrap(),
        body["content"]
    );
    for bad in [
        ".env",
        "../bad.yaml",
        r"..\bad.yaml",
        "file:secret.yml",
        "Dockerfile..name",
    ] {
        body["fileName"] = bad.into();
        let e = service
            .project_action("main", save, &body)
            .await
            .unwrap_err();
        assert_eq!(code(&e), "UNSUPPORTED_FILE");
    }
    body["fileName"] = "new.yml".into();
    fs::write(root.join("new.yml"), "external changes").unwrap();
    let e = service
        .project_action("main", save, &body)
        .await
        .unwrap_err();
    assert_eq!(code(&e), "FILE_EXISTS");
    assert_eq!(
        fs::read_to_string(root.join("new.yml")).unwrap(),
        "external changes"
    );
    body["fileName"] = ".dockerignore".into();
    body["content"] = ".git\n".into();
    assert!(service.projects.target(&body, false).is_err());
    service.project_action("main", save, &body).await.unwrap();
    let saved = service.projects.target(&body, false).unwrap();
    assert!(Request::new(saved.clone(), Action::Build, "example:latest").is_err());
    service.close_projects();
    assert!(saved.cancel.is_cancelled());
    let e = service
        .project_action("main", save, &body)
        .await
        .unwrap_err();
    assert_eq!(code(&e), "PROJECT_EXPIRED");
}

#[test]
fn chooser_respects_file_limits_warnings_and_export_destination() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    fs::write(root.join("bad.yml"), [255]).unwrap();
    fs::write(root.join("large.yaml"), vec![b'x'; 1_048_577]).unwrap();
    fs::write(root.join("nul.yaml"), b"a\0b").unwrap();
    fs::write(root.join("Containerfile-test"), "\u{feff}FROM scratch").unwrap();
    let (_, reply) = load(root);
    assert_eq!(reply["warnings"].as_array().unwrap().len(), 3);
    assert_eq!(reply["files"][0]["content"], "FROM scratch");
    for (name, expected) in [
        ("bad.yml", "INVALID_ENCODING"),
        ("large.yaml", "FILE_TOO_LARGE"),
        ("nul.yaml", "INVALID_INPUT"),
        (".env", "UNSUPPORTED_FILE"),
    ] {
        let e = files::load(&root.join(name), true, CancellationToken::new())
            .err()
            .unwrap();
        assert_eq!(code(&e), expected);
    }
    for n in 0..40 {
        fs::write(root.join(format!("a{n}.yml")), "services: {}").unwrap();
    }
    let name = "Containerfile-test";
    let (_, selected) = files::load(&root.join(name), true, CancellationToken::new()).unwrap();
    assert_eq!(selected["files"].as_array().unwrap().len(), 32);
    assert_eq!(selected["files"][0]["name"], name);
    assert_eq!(selected["selectedFile"], name);

    let token = CancellationToken::new();
    let target = root.join(".env.example");
    files::export(&target, "EXAMPLE=", &token).unwrap();
    assert!(files::export(&root.join(".env"), "ignored", &token).is_err());
    token.cancel();
    assert!(files::export(&target, "ignored", &token).is_err());
    assert_eq!(fs::read_to_string(target).unwrap(), "EXAMPLE=");
}

#[cfg(unix)]
#[tokio::test]
async fn symlinks_and_replaced_project_roots_do_not_grant_access() {
    use std::os::unix::fs::symlink;
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path().join("project");
    let other = folder.path().join("other");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&other).unwrap();
    fs::write(other.join("compose.yaml"), "external").unwrap();
    symlink(other.join("compose.yaml"), root.join("link.yaml")).unwrap();
    fs::write(root.join("compose.yaml"), "services: {}").unwrap();
    let (project, reply) = load(&root);
    assert_eq!(reply["files"].as_array().unwrap().len(), 1);
    assert!(files::load(&root.join("link.yaml"), true, CancellationToken::new()).is_err());
    let target = project.target("compose.yaml", false).unwrap();
    fs::rename(&root, folder.path().join("moved")).unwrap();
    symlink(&other, &root).unwrap();
    assert!(target.check().await.is_err());
    assert!(target.save("replaced".into()).is_err());
    assert_eq!(
        fs::read_to_string(other.join("compose.yaml")).unwrap(),
        "external"
    );
}

#[test]
fn fixed_commands_keep_paths_separate_tags_intact_and_volumes_safe() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("project with spaces");
    fs::create_dir(&path).unwrap();
    fs::write(path.join("compose.yaml"), "services: {}").unwrap();
    fs::write(path.join("Dockerfile"), "FROM scratch").unwrap();
    let (project, _) = load(&path);
    let docker = Path::new("docker");
    let compose = project.target("compose.yaml", false).unwrap();
    let root = compose.root.to_str().unwrap();
    let file = compose.root.join("compose.yaml");
    let host = "unix:///fixture.sock";
    for (action, args) in [
        (Action::Validate, &["config", "--quiet"][..]),
        (Action::Logs, &["logs", "--no-color", "--tail", "200"][..]),
        (Action::Build, &["build"][..]),
        (Action::Up, &["up", "--detach"][..]),
        (Action::Stop, &["stop"][..]),
        (Action::Down, &["down"][..]),
    ] {
        let request = Request::new(compose.clone(), action, "--ignored").unwrap();
        let cmd = request.build_command(docker, host, false);
        let raw = cmd.as_std();
        assert_eq!(raw.get_current_dir(), Some(compose.root.as_path()));
        assert!(
            raw.get_envs()
                .any(|(k, v)| k == "DOCKER_HOST" && v.and_then(|v| v.to_str()) == Some(host))
        );
        let mut expected = vec![
            "compose",
            "--ansi",
            "never",
            "--project-directory",
            root,
            "--file",
            file.to_str().unwrap(),
        ];
        expected.extend(args);
        assert!(raw.get_args().eq(expected));
    }
    assert!(Action::parse("validate", false).is_err());
    assert!(Action::parse("build", true).is_err());
    assert!(Action::parse("exec", false).is_err());

    let target = project.target("Dockerfile", false).unwrap();
    assert!(Request::new(target.clone(), Action::Up, "").is_err());
    assert!(Request::new(target.clone(), Action::Build, "--help").is_err());
    for (input, tag) in [
        ("example/app:dev", "example/app:dev"),
        ("localhost:5000/example", "localhost:5000/example:latest"),
    ] {
        let request = Request::new(target.clone(), Action::Build, input).unwrap();
        let cmd = request.build_command(docker, host, false);
        let file = compose.root.join("Dockerfile");
        assert!(cmd.as_std().get_args().eq([
            "build",
            "--file",
            file.to_str().unwrap(),
            "--tag",
            tag,
            root
        ]));
    }
}

#[cfg(unix)]
#[tokio::test]
async fn simulated_cli_receives_selected_host_and_explicit_tag_and_streams_bounded_output() {
    use std::os::unix::fs::PermissionsExt;
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    fs::write(root.join("Dockerfile"), "FROM scratch").unwrap();
    let cli = root.join("fake docker");
    fs::write(
        &cli,
        r#"#!/bin/sh
if [ "$2" = --help ]; then echo '  --check   Verify'; exit 0; fi
if [ "$2" = --check ]; then echo checked; exit 0; fi
[ "$4" = --tag ] || exit 9
printf '%15000s' 'x'
printf '\033[32m%s %s\033[0m\r\n' "$5" "$DOCKER_HOST"
"#,
    )
    .unwrap();
    fs::set_permissions(&cli, fs::Permissions::from_mode(0o700)).unwrap();
    let (project, _) = load(root);
    let target = project.target("Dockerfile", false).unwrap();
    let host = "unix:///fixture.sock";
    let validate = Request::new(target.clone(), Action::Validate, "").unwrap();
    let app = Service::fixture(root);
    let runtime = || std::future::ready(Ok((cli.clone(), host.to_owned())));
    assert_eq!(
        validate.run(runtime(), None, &app.closing).await.unwrap(),
        "checked"
    );

    let request = Request::new(target, Action::Build, "test/app:dev").unwrap();
    let op = Operation::fixture(&app);
    let output = request
        .run(runtime(), Some(&op), &app.closing)
        .await
        .unwrap();
    assert!(output.ends_with("test/app:dev unix:///fixture.sock"));
    let snapshot = op.snapshot();
    let tail = text(&snapshot["developerOutput"]);
    assert!(tail.len() <= 12_000 && !tail.contains(['\x1b', '\r']));
    assert_eq!(tail.trim(), output);
}

#[test]
fn output_filters_split_escape_sequences_and_utf8_without_broken_tail() {
    let mut filter = output::Filter::default();
    let mut tail = vec![b'x'; 12_000];
    filter.append(b"\x1b[3", &mut tail);
    filter.append(b"1mred\x1b[0m \x1b]0;secret", &mut tail);
    filter.append(b"\x07ok\r\n", &mut tail);
    assert!(tail.ends_with(b"red ok\n"));
    assert_eq!(tail.len(), 12_000);
    let mut tail = String::from("é").into_bytes();
    filter.append(&vec![b'x'; 11_999], &mut tail);
    assert_eq!(std::str::from_utf8(&tail).unwrap().len(), 11_999);
}

#[cfg(unix)]
#[tokio::test]
async fn cancel_stops_the_cli_and_its_background_plugin() {
    use std::{os::unix::fs::PermissionsExt, time::Duration};
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let cli = root.join("fixture-cli");
    fs::write(root.join("Dockerfile"), "FROM scratch").unwrap();
    fs::write(&cli, "#!/bin/sh\n/bin/sleep 15 &\necho \"$$ $!\"\nwait\n").unwrap();
    fs::set_permissions(&cli, fs::Permissions::from_mode(0o700)).unwrap();
    let (project, _) = load(root);
    let request = Request::new(
        project.target("Dockerfile", false).unwrap(),
        Action::Build,
        "sample:dev",
    )
    .unwrap();
    let app = Service::fixture(root);
    let op = Operation::fixture(&app);
    let runtime = std::future::ready(Ok((cli, "unix:///fixture.sock".into())));
    let run = request.run(runtime, Some(&op), &app.closing);
    let cancel = async {
        loop {
            let state = op.snapshot();
            let ids: Vec<i32> = text(&state["developerOutput"])
                .split_whitespace()
                .filter_map(|s| s.parse().ok())
                .collect();
            if ids.len() == 2 {
                op.cancel.cancel();
                return ids;
            }
            tokio::task::yield_now().await;
        }
    };
    let check = async {
        let (result, ids) = tokio::join!(run, cancel);
        assert_eq!(code(&result.unwrap_err()), "OP_CANCELED");
        for id in ids {
            assert!(id > 0);
            // SAFETY: signal 0 checks whether a fixture pid still exists and
            // does not send it a signal.
            while unsafe { libc::kill(id, 0) } == 0 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(4), check)
        .await
        .unwrap();
}
