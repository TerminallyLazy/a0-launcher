use super::*;
use std::{
    fs,
    os::unix::fs::{FileTypeExt, PermissionsExt},
    process::Stdio,
};

fn executable(file: &Path, body: &str) {
    fs::write(file, format!("#!/bin/bash\nset -eu\n{body}\n")).unwrap();
    fs::set_permissions(file, fs::Permissions::from_mode(0o700)).unwrap();
}

async fn simulate(script: &Path, shell: &Path, expected: &Connection) -> std::process::Output {
    // No real terminal, network, Docker, CLI, profile or credential access.
    let mut child = tokio::process::Command::new("/bin/bash")
        .arg(script)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("SHELL", shell)
        .env("EXPECT_HOST", &expected.host)
        .env("EXPECT_CWD", &expected.directory)
        .env("A0_USERNAME", "ambient")
        .env("A0_PASSWORD", "ambient")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"keyboard\n")
        .await
        .unwrap();
    child.wait_with_output().await.unwrap()
}

#[tokio::test]
async fn cli_receives_one_private_login_and_untouched_terminal_input() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("space's $(echo injected) and 中文");
    fs::create_dir(&dir).unwrap();
    let host = "https://saved.invalid/a'b?value=$(echo+unexpected)&x=0";
    let conn = Connection {
        host: host.to_owned(),
        directory: dir.clone(),
        direct: true,
    };
    let cli = dir.join("a0's-cli");
    let shell = dir.join("shell-test");
    let fifo = dir.join("login");
    let file = dir.join("wrapper");
    executable(
        &cli,
        r#"[[ "$#" = 4 && "$1" = --host && "$2" = "$EXPECT_HOST" ]]
[[ "$3" = --no-docker-discovery && "$4" = --connect ]]
[[ "$AGENT_ZERO_HOST" = "$EXPECT_HOST" && "$PWD" -ef "$EXPECT_CWD" ]]
[[ "$A0_USERNAME" = "synthetic user" && "$A0_PASSWORD" = $' test\\$a\n\047 ' ]]
IFS= read -r line
[[ "$line" = keyboard ]]
echo accepted"#,
    );
    executable(
        &shell,
        r#"[[ "$1" = -l && -z "${A0_PASSWORD+x}" && -z "${A0_USERNAME+x}" ]]
echo clean"#,
    );
    make_fifo(&fifo).unwrap();
    let meta = fs::metadata(&fifo).unwrap();
    assert!(meta.file_type().is_fifo());
    assert_eq!(meta.permissions().mode() & 0o077, 0);
    let login = Login {
        username: "synthetic user".into(),
        password: " test\\$a\n' ".into(),
    };
    let body = script(launch_path(&cli).unwrap(), Some(&conn), Some(&fifo)).unwrap();
    assert!(!body.contains(&login.username));
    assert!(!body.contains(&login.password));
    fs::write(&file, body).unwrap();
    let (result, output) = timeout(Duration::from_secs(5), async {
        tokio::join!(send_login(&fifo, login), simulate(&file, &shell, &conn))
    })
    .await
    .unwrap();
    result.unwrap();
    assert!(!fifo.exists());
    assert!(output.status.success());
    assert_eq!(output.stdout, b"accepted\n\nclean\n");
    assert!(output.stderr.is_empty());

    // The same script cannot re-use the sign-in.
    let output = simulate(&file, &shell, &conn).await;
    assert!(!output.stdout.starts_with(b"accepted"));
    assert!(String::from_utf8_lossy(&output.stderr).contains("sign-in expired"));
}

#[tokio::test]
async fn legacy_cli_and_docker_login_receive_only_fixed_arguments() {
    let tmp = tempfile::tempdir().unwrap();
    let program = tmp.path().join("not a real cli");
    let shell = tmp.path().join("not a real login shell");
    let file = tmp.path().join("wrapper");
    let conn = Connection {
        host: "http://127.0.0.1:32081/".into(),
        directory: tmp.path().to_owned(),
        direct: false,
    };
    executable(&shell, "exit 0");
    executable(
        &program,
        r#"[[ -z "${A0_PASSWORD+x}" && -z "${A0_USERNAME+x}" ]]
if [[ "$1" = login ]]; then [[ "$#" = 1 ]]; exit 7; fi
[[ "$#" = 2 && "$1" = --host && "$2" = "$EXPECT_HOST" ]]
echo legacy"#,
    );
    fs::write(
        &file,
        script(launch_path(&program).unwrap(), Some(&conn), None).unwrap(),
    )
    .unwrap();
    let result = simulate(&file, &shell, &conn).await;
    assert_eq!(result.stdout, b"legacy\n\n");
    fs::write(
        &file,
        script(launch_path(&program).unwrap(), None, None).unwrap(),
    )
    .unwrap();
    let result = simulate(&file, &shell, &conn).await;
    assert_eq!(result.status.code(), Some(7));
    assert!(String::from_utf8_lossy(&result.stdout).contains("Docker login exited with code 7."));
}
