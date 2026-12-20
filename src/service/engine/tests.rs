//! A scripted, loopback-only engine. Exercises actual HTTP requests without
//! reading the user's Docker configuration or selecting an installed daemon.

use super::*;
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader},
    net::TcpListener,
    time::{Duration, timeout},
};

pub(in crate::service) async fn fixture() -> (Engine, TcpListener) {
    let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let host = format!("tcp://{}", server.local_addr().unwrap());
    let engine = Engine::new(&json!({"dockerHost":host,"dockerFlavor":"docker_engine"})).unwrap();
    (engine, server)
}

async fn exchange(
    socket: impl AsyncRead + AsyncWrite + Unpin,
    expected: &str,
    status: u16,
    body: &[u8],
) -> (String, Vec<u8>) {
    let mut socket = BufReader::new(socket);
    let mut headers = String::new();
    loop {
        assert!(socket.read_line(&mut headers).await.unwrap() > 0);
        if headers.ends_with("\r\n\r\n") {
            break;
        }
    }
    assert_eq!(
        headers.lines().next().unwrap(),
        format!("{expected} HTTP/1.1")
    );
    let mut input = Vec::new();
    let lower = headers.to_ascii_lowercase();
    if let Some(length) = lower
        .lines()
        .find_map(|l| l.strip_prefix("content-length: "))
    {
        input.resize(length.parse().unwrap(), 0);
        socket.read_exact(&mut input).await.unwrap();
    } else if lower.contains("transfer-encoding: chunked") {
        loop {
            let mut line = String::new();
            socket.read_line(&mut line).await.unwrap();
            let n = usize::from_str_radix(line.trim(), 16).unwrap();
            let start = input.len();
            input.resize(start + n, 0);
            socket.read_exact(&mut input[start..]).await.unwrap();
            let mut delimiter = [0; 2];
            socket.read_exact(&mut delimiter).await.unwrap();
            assert_eq!(&delimiter, b"\r\n");
            if n == 0 {
                break;
            }
        }
    }
    let response = format!(
        "HTTP/1.1 {status} Fixture\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    socket.write_all(response.as_bytes()).await.unwrap();
    socket.write_all(body).await.unwrap();
    (headers, input)
}

pub(in crate::service) async fn reply(
    server: &TcpListener,
    expected: &str,
    status: u16,
    body: &[u8],
) -> (String, Vec<u8>) {
    timeout(Duration::from_secs(5), async {
        let (socket, _) = server.accept().await.unwrap();
        exchange(socket, expected, status, body).await
    })
    .await
    .unwrap()
}

#[test]
fn local_and_remote_endpoints_are_explicit() {
    assert_eq!(
        parse_host("unix:///tmp/docker%20socket")["socketPath"],
        "/tmp/docker socket"
    );
    assert_eq!(
        parse_host("npipe:////./pipe/docker_engine")["socketPath"],
        "//./pipe/docker_engine"
    );
    assert_eq!(
        parse_host("npipe://./pipe/dockerDesktopLinuxEngine")["socketPath"],
        "//./pipe/dockerDesktopLinuxEngine"
    );
    assert_eq!(parse_host("tcp://127.0.0.1:23750")["port"], 23750);
    assert_eq!(parse_host("https://[::1]:2376")["protocol"], "https");
    assert_eq!(parse_host("https://host:443")["port"], 443);
    for bad in [
        "invalid",
        "ssh://host",
        "http://u:p@host",
        "npipe:////remote/pipe/public",
        "unix:///tmp/%00",
    ] {
        assert_eq!(parse_host(bad)["kind"], "invalid");
    }
}

#[cfg(unix)]
#[tokio::test]
async fn unix_socket_probe_uses_docker_http() {
    let dir = tempfile::Builder::new()
        .prefix("a0")
        .tempdir_in("/tmp")
        .unwrap();
    let path = dir.path().join("engine.sock");
    let listener = tokio::net::UnixListener::bind(&path).unwrap();
    let engine = Engine::new(&json!({"dockerHost":{"kind":"unix","socketPath":path}})).unwrap();
    let server = async {
        let (socket, _) = timeout(Duration::from_secs(5), listener.accept())
            .await
            .unwrap()
            .unwrap();
        exchange(socket, "GET /_ping", 200, b"OK\n").await;
    };
    let (result, ()) = tokio::join!(engine.call("ping", json!([])), server);
    assert_eq!(result.unwrap(), "OK");
}

#[tokio::test]
async fn inventory_recovers_dangling_and_compose_images_only_by_inspection() {
    let (engine, server) = fixture().await;
    let serve = async {
        reply(
            &server,
            "GET /containers/json?all=true",
            200,
            br#"[
            {"Id":"dangling","Image":"<none>:<none>","Names":["/one"],"Ports":[
                {"PrivatePort":22,"PublicPort":32322},{"PrivatePort":80,"PublicPort":32080}]},
            {"Id":"other","Image":"sha256:0123456789ab","Names":["/agent-zero"]},
            {"Id":"compose","Image":"custom:latest","Command":"\"/exe/initialize.sh $BRANCH\""},
            {"Id":"legacy","Image":"old:latest","Labels":{"ai.agent0.managed":"true"}}
        ]"#,
        )
        .await;
        reply(
            &server,
            "GET /containers/dangling/json",
            200,
            br#"{"Config":{"Image":"example/agent:v2","Env":["SECRET=x"]},"Image":"sha256:xyz"}"#,
        )
        .await;
        reply(
            &server,
            "GET /containers/other/json",
            200,
            br#"{"Config":{"Image":"unrelated:latest"}}"#,
        )
        .await;
        reply(
            &server,
            "GET /containers/compose/json",
            200,
            br#"{"Path":"/exe/initialize.sh"}"#,
        )
        .await;
        reply(
            &server,
            "GET /images/json?all=true",
            200,
            br#"[{"Id":"img","RepoTags":["local:test","host:5000/team/repo:dev"]}]"#,
        )
        .await;
    };
    let inspect = async {
        let rows = engine
            .call("listContainers", json!(["example/agent"]))
            .await
            .unwrap();
        assert_eq!(rows.as_array().unwrap().len(), 3);
        assert_eq!(rows[0]["containerName"], "one");
        assert_eq!(rows[0]["uiUrl"], "http://127.0.0.1:32080/");
        assert_eq!(rows[0]["tag"], "v2");
        assert_eq!(rows[1]["containerId"], "compose");
        assert_eq!(rows[2]["containerId"], "legacy");
        assert!(!rows.to_string().contains("SECRET"));
        let images = engine.call("listLocalImages", json!([])).await.unwrap();
        assert_eq!(images[1]["imageRepo"], "host:5000/team/repo");
        assert_eq!(images[1]["tag"], "dev");
    };
    tokio::join!(inspect, serve);
}

#[tokio::test]
async fn lifecycle_preserves_workspace_and_image_protection() {
    let (engine, server) = fixture().await;
    let serve = async {
        let (_, body) = reply(
            &server,
            "POST /containers/create?name=test",
            201,
            br#"{"Id":"one"}"#,
        )
        .await;
        assert_eq!(
            serde_json::from_slice::<Value>(&body).unwrap(),
            json!({"Image":"image:test"})
        );
        reply(&server, "POST /containers/one/restart?t=0", 204, b"").await;
        reply(&server, "DELETE /containers/one?force=true", 204, b"").await;
        reply(
            &server,
            "DELETE /images/org/image:test?force=false",
            409,
            br#"{"message":"secret path"}"#,
        )
        .await;
    };
    let run = async {
        let result = engine
            .call(
                "createContainer",
                json!([{"name":"test","Image":"image:test"}]),
            )
            .await
            .unwrap();
        assert_eq!(result["containerId"], "one");
        engine
            .call("restartContainer", json!(["one",{"t":0}]))
            .await
            .unwrap();
        engine
            .call("deleteContainer", json!(["one",{"force":true}]))
            .await
            .unwrap();
        let e = engine
            .call("removeLocalImage", json!(["org/image:test"]))
            .await
            .unwrap_err();
        assert_eq!(status(&e), Some(409));
        assert!(!format!("{e:#}").contains("secret path"));
    };
    tokio::join!(run, serve);
}

#[tokio::test]
async fn failed_cleanup_still_removes_networkless_helper() {
    let (engine, server) = fixture().await;
    let workspace = std::env::temp_dir().join("fixture only");
    let serve = async {
        let (_, body) = reply(
            &server,
            "POST /containers/create",
            201,
            br#"{"Id":"helper"}"#,
        )
        .await;
        let request: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(request["HostConfig"]["NetworkMode"], "none");
        assert_eq!(
            request["HostConfig"]["Mounts"][0]["BindOptions"]["NonRecursive"],
            true
        );
        assert_eq!(
            request["HostConfig"]["Mounts"][0]["Source"],
            json!(workspace)
        );
        assert_eq!(
            request["Cmd"],
            json!(["find /workspace -xdev -mindepth 1 -delete"])
        );
        reply(&server, "POST /containers/helper/start", 204, b"").await;
        reply(
            &server,
            "POST /containers/helper/wait",
            200,
            br#"{"StatusCode":7}"#,
        )
        .await;
        reply(&server, "DELETE /containers/helper?force=true", 204, b"").await;
    };
    let run = engine.call(
        "removeBindMountContents",
        json!(["sha256:local", workspace]),
    );
    let (result, ()) = tokio::join!(run, serve);
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("cleanup container failed")
    );
}

#[tokio::test]
async fn missing_paths_and_streamed_container_copy() {
    let (engine, server) = fixture().await;
    let serve = async {
        reply(
            &server,
            "GET /containers/a/archive?path=%2Fa0%2F.git%2FHEAD",
            404,
            b"",
        )
        .await;
        let archive = vec![42; 196_608];
        reply(
            &server,
            "GET /containers/a/archive?path=%2Fa0%2Fusr",
            200,
            &archive,
        )
        .await;
        let (_, uploaded) = reply(
            &server,
            "PUT /containers/b/archive?path=%2Fa0&noOverwriteDirNonDir=true",
            200,
            b"",
        )
        .await;
        assert_eq!(uploaded, archive);
    };
    let run = async {
        assert!(
            engine
                .call("readContainerTextFile", json!(["a", "/a0/.git/HEAD"]))
                .await
                .unwrap()
                .is_null()
        );
        let result = engine
            .call(
                "copyContainerPathToContainer",
                json!(["a", "/a0/usr", "b", "/a0"]),
            )
            .await
            .unwrap();
        assert_eq!(result["copied"], true);
    };
    tokio::join!(run, serve);
}

#[tokio::test]
async fn cancellation_stops_pull_and_clears_inflight_state() {
    let (engine, server) = fixture().await;
    let token = CancellationToken::new();
    let serve = async {
        let (headers,_) = reply(&server,"POST /images/create?fromImage=org%2Fimage&tag=test",200,
            b"{\"status\":\"Downloading\",\"id\":\"abcdef123456\"}\n{\"status\":\"Pull complete\"}\n").await;
        assert!(headers.to_ascii_lowercase().contains("x-registry-auth: "));
        assert!(!headers.contains("synthetic"));
    };
    let run = async {
        let mut updates = Vec::new();
        let result = engine
            .pull(
                "org/image:test",
                &json!({"authconfig":{"username":"synthetic"}}),
                token.clone(),
                |event| {
                    updates.push(event);
                    token.cancel();
                },
            )
            .await
            .unwrap();
        assert_eq!(result["status"], "aborted_client");
        assert_eq!(updates.len(), 1);
        assert_eq!(engine.call("getPulls", json!([])).await.unwrap(), json!([]));
    };
    tokio::join!(run, serve);
}

#[cfg(windows)]
#[tokio::test]
async fn desktop_named_pipe_probe_uses_docker_http() {
    use tokio::net::windows::named_pipe::ServerOptions;
    let name = format!("a0-fixture-{}", uuid::Uuid::new_v4().simple());
    let mut pipe = ServerOptions::new()
        .first_pipe_instance(true)
        .create(format!(r"\\.\pipe\{name}"))
        .unwrap();
    let engine = Engine::new(&json!(format!("npipe:////./pipe/{name}"))).unwrap();
    let serve = async {
        timeout(Duration::from_secs(5), pipe.connect())
            .await
            .unwrap()
            .unwrap();
        exchange(&mut pipe, "GET /_ping", 200, b"OK\n").await;
    };
    let (result, ()) = tokio::join!(engine.call("ping", json!([])), serve);
    assert_eq!(result.unwrap(), "OK");
}

#[tokio::test]
async fn only_a_missing_source_is_optional_when_copying_workspace_data() {
    let (engine, server) = fixture().await;
    let request = || {
        engine.call(
            "copyContainerPathToContainer",
            json!(["a", "/a0/usr", "b", "/a0"]),
        )
    };
    let serve = async {
        let source = "GET /containers/a/archive?path=%2Fa0%2Fusr";
        reply(&server, source, 404, b"").await;
        reply(&server, source, 200, b"workspace").await;
        reply(
            &server,
            "PUT /containers/b/archive?path=%2Fa0&noOverwriteDirNonDir=true",
            404,
            b"",
        )
        .await;
    };
    let run = async {
        assert_eq!(request().await.unwrap(), json!({"copied":false}));
        assert_eq!(status(&request().await.unwrap_err()), Some(404));
    };
    tokio::join!(run, serve);
}
