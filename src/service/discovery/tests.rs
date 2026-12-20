use super::*;

fn hosts(registry: &Registry) -> Vec<&str> {
    registry
        .entries
        .iter()
        .map(|c| text(&c.host["raw"]))
        .collect()
}

#[test]
fn ordered_contexts_and_sockets_never_leak_an_invalid_docker_host() {
    let contexts = [
        json!({"Name":"colima","Endpoints":{"docker":{"Host":"unix:///tmp/c.sock"}}}),
        json!({"Name":"orbstack","Current":true,"Endpoints":{"docker":{"Host":"unix:///tmp/active.sock"}}}),
        json!({"Name":"alias","dockerHost":"/tmp/active.sock"}),
        json!({"Name":"ssh","dockerHost":"ssh://private@example.invalid"}),
    ];
    let mut registry = Registry::new(
        &Value::Null,
        "http://user:secret@example.invalid",
        &contexts,
    );
    assert_eq!(
        hosts(&registry),
        ["unix:///tmp/active.sock", "unix:///tmp/c.sock"]
    );
    assert_eq!(registry.entries[0].source, "active_context");
    assert_eq!(registry.entries[0].label, "orbstack (current)");
    assert_eq!(registry.entries[0].provider, "orbstack");
    registry.platform("linux", "/home/user", "/run/user/11");
    assert!(hosts(&registry).contains(&"unix:///run/user/11/docker.sock"));
    assert!(hosts(&registry).contains(&"unix:///run/user/11/podman/podman.sock"));
    assert!(
        !environment(&registry.entries)
            .to_string()
            .contains("secret")
    );
}

#[test]
fn fallback_keeps_preference_and_aliases_until_the_daemon_recovers() {
    let preference = json!({"id":"preferred","dockerHost":"unix:///tmp/selected.sock"});
    let mut registry = Registry::new(&preference, "unix:///tmp/fallback.sock", &[]);
    registry.platform("darwin", "/Users/user", "");
    let entries = &mut registry.entries;
    for (item, id) in
        entries[1..]
            .iter_mut()
            .zip([Some("first"), Some("first"), Some("second"), None])
    {
        item.available = true;
        item.daemon_id = id.map(str::to_string);
    }
    let env = environment(entries);
    let candidates = env["runtimeCandidates"].as_array().unwrap();
    assert_eq!(env["dockerHost"]["raw"], "unix:///tmp/fallback.sock");
    assert_eq!(candidates[0]["source"], "preference");
    assert_eq!(candidates[0]["available"], false);
    assert_eq!(candidates[1]["isSelected"], true);
    assert_eq!(candidates[1]["daemonId"], candidates[2]["daemonId"]);
    assert_eq!(candidates[3]["daemonId"], "second");
    assert!(candidates[4]["daemonId"].is_null());
    entries[0].available = true;
    let recovered = environment(entries);
    assert_eq!(recovered["selectedRuntimeEndpointId"], "preferred");
    assert_eq!(recovered["runtimeCandidates"][1]["isSelected"], false);
}

#[test]
fn desktop_and_wsl_are_distinct_and_only_the_loopback_bridge_is_special() {
    let mut registry = Registry::new(&Value::Null, "tcp://192.0.2.10:23750", &[]);
    registry.platform("win32", "", "");
    let entries = &registry.entries;
    assert!(!entries[0].wsl());
    assert_eq!(entries[1].host["socketPath"], "//./pipe/docker_engine");
    assert_eq!(entries[1].provider, "docker_desktop");
    assert_eq!(entries[2].provider, "wsl_engine");
    assert!(entries[2].wsl());
}

#[test]
fn runtime_actions_preserve_permission_repair_and_manual_guidance() {
    let state = normalize_assessment(
        &json!({
            "state":"unsupported","detail":"User not in the docker group",
            "manualPackages":["docker",false],"requiresRestart":true,
        }),
        &Value::Null,
    );
    assert_eq!(state["state"], "needs_group_membership");
    assert_eq!(state["action"], "install");
    assert_eq!(state["canProvision"], true);
    assert_eq!(state["requiresRestart"], true);
    assert_eq!(state["manualPackages"], json!(["docker"]));
}

#[tokio::test]
async fn discovery_checks_the_engine_api_and_bounds_identity() {
    use tokio::{
        io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
        net::TcpListener,
    };
    let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let host = format!("tcp://{}", server.local_addr().unwrap());
    let task = tokio::spawn(async move {
        for _ in 0..4 {
            let (socket, _) = server.accept().await.unwrap();
            let mut socket = BufReader::new(socket);
            let mut request = String::new();
            while !request.ends_with("\r\n\r\n") {
                assert!(socket.read_line(&mut request).await.unwrap() > 0);
            }
            let data = match request.split_whitespace().nth(1) {
                Some("/_ping") => "OK",
                Some("/version") => r#"{"Version":"27.2.0"}"#,
                Some("/info") => r#"{"ID":"unexpected identifier"}"#,
                _ => panic!("Unexpected endpoint"),
            };
            let reply = format!(
                "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{data}",
                data.len()
            );
            socket.write_all(reply.as_bytes()).await.unwrap();
        }
    });
    assert!(probe(&host, PROBE_TIMEOUT).await);
    let mut registry = Registry::new(&Value::Null, &host, &[]);
    registry.entries[0].check(PROBE_TIMEOUT).await;
    task.await.unwrap();
    let env = environment(&registry.entries);
    assert_eq!(env["dockerAvailable"], true);
    assert_eq!(env["daemonVersion"], "27.2.0");
    assert!(env["runtimeCandidates"][0]["daemonId"].is_null());
}
