use super::super::code;
use super::*;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    task::JoinHandle,
};

type Reply = (u16, &'static str, &'static str);

/// The only registry reachable in these tests is a short-lived local server.
/// Record requests to check the origin and credential sent at each step.
async fn fixture(
    data: &std::path::Path,
    replies: Vec<Reply>,
) -> (Registry, JoinHandle<Vec<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let root = format!("http://{}", listener.local_addr().unwrap());
    let registry = Registry {
        token_url: format!("{root}/token"),
        hub: format!("{root}/hub"),
        registry: root,
        config: Some(data.into()),
        ..Default::default()
    };
    let task = tokio::spawn(async move {
        let mut captured = vec![];
        for (status, headers, content) in replies {
            let (mut socket, _) = tokio::time::timeout(Duration::from_secs(5), listener.accept())
                .await
                .unwrap()
                .unwrap();
            let mut bytes = Vec::new();
            while !bytes.ends_with(b"\r\n\r\n") {
                let read = socket.read_buf(&mut bytes).await.unwrap();
                assert!(read > 0 && bytes.len() <= 16384);
            }
            let request = String::from_utf8(bytes).unwrap();
            let response = format!(
                "HTTP/1.1 {status} Test\r\nConnection: close\r\n{headers}Content-Length: {}\r\n\r\n{content}",
                content.len()
            );
            socket.write_all(response.as_bytes()).await.unwrap();
            captured.push(request);
        }
        captured
    });
    (registry, task)
}

fn authorization(request: &str) -> &str {
    request
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("authorization")
                .then_some(value.trim())
        })
        .unwrap_or_default()
}

const ANON: Reply = (200, "", r#"{"token":"anon","expires_in":300}"#);
const AUTH: Reply = (
    200,
    "",
    r#"{"access_token":"logged-in","expires_in":"300"}"#,
);
const PAGE: Reply = (200, "", r#"{"tags":["v2","latest"]}"#);

#[tokio::test]
async fn pagination_reauthenticates_once_and_keeps_credentials_on_the_registry() {
    let dir = tempfile::tempdir().unwrap();
    let (registry, captured) = fixture(
        dir.path(),
        vec![
            ANON,
            (401, "", ""),
            AUTH,
            (
                200,
                "Link: </v2/test/image/tags/list?n=100&last=v1>; rel=\"next\"; more=\"ok\"\r\n",
                r#"{"tags":["latest","v1"]}"#,
            ),
            PAGE,
            (
                200,
                "Link: <https://another.example/v2/test/image/tags/list>; rel=next\r\n",
                "{}",
            ),
        ],
    )
    .await;
    let tags = registry
        .lookup("listRemoteTags", json!(["test/image"]))
        .await
        .unwrap();
    assert_eq!(tags, json!(["latest", "v1", "v2"]));
    let err = registry
        .lookup("listRemoteTags", json!(["test/image"]))
        .await
        .unwrap_err();
    assert_eq!(code(&err), "REGISTRY_PAGINATION_ERROR");
    let requests = captured.await.unwrap();
    assert!(requests[0].starts_with(
        "GET /token?service=registry.docker.io&scope=repository%3Atest%2Fimage%3Apull "
    ));
    assert_eq!(authorization(&requests[1]), "Bearer anon");
    assert_eq!(authorization(&requests[3]), "Bearer logged-in");
    assert!(requests[4].starts_with("GET /v2/test/image/tags/list?n=100&last=v1 "));
    assert_eq!(authorization(&requests[4]), "Bearer logged-in");
}

#[tokio::test]
async fn switching_accounts_never_reuses_another_bearer_or_sends_private_names_to_hub() {
    let dir = tempfile::tempdir().unwrap();
    let (registry, captured) = fixture(dir.path(), vec![ANON, PAGE, AUTH, PAGE, AUTH, PAGE]).await;
    registry
        .lookup("listRemoteTags", json!(["test/image"]))
        .await
        .unwrap();
    for user in ["alice", "bob"] {
        let config = json!({"auths":{
            "https://index.docker.io/v1/":{"auth":STANDARD.encode(format!("{user}:sample"))},
            "private.test:5050":{"username":"deployer","password":"fixture"}
        }});
        std::fs::write(dir.path().join("config.json"), config.to_string()).unwrap();
        registry
            .lookup("listRemoteTags", json!(["test/image"]))
            .await
            .unwrap();
    }
    let options = registry
        .pull_options("private.test:5050/team/private:v1")
        .await
        .unwrap();
    assert!(options["manifest"].is_null());
    assert_eq!(options["authconfig"]["username"], "deployer");
    assert!(
        registry
            .lookup("listRemoteTags", json!(["private.test:5050/team/private"]))
            .await
            .is_err()
    );
    let requests = captured.await.unwrap();
    assert_eq!(authorization(&requests[0]), "");
    assert_eq!(
        authorization(&requests[2]),
        format!("Basic {}", STANDARD.encode("alice:sample"))
    );
    assert_eq!(
        authorization(&requests[4]),
        format!("Basic {}", STANDARD.encode("bob:sample"))
    );
}

#[tokio::test]
async fn metadata_digest_and_rate_limit_follow_the_adapter_contract() {
    let dir = tempfile::tempdir().unwrap();
    let (registry,captured)=fixture(dir.path(),vec![
        (200,"",r#"{"last_updated":"2026-06-25T12:44:56.141405Z","full_size":3141377939,"digest":"sha256:abc"}"#),
        ANON,
        (200,"Docker-Content-Digest: sha256:abc\r\nContent-Type: test/manifest\r\nRateLimit-Remaining: 4;w=300\r\n",""),
        (404,"",""),
        (200,"",""),
        (429,"",""),
    ]).await;
    let args = json!(["test/image", "v1"]);
    let meta = registry
        .lookup("getRemoteTagMetadata", args.clone())
        .await
        .unwrap();
    assert_eq!(
        meta,
        json!({"digest":"sha256:abc","updatedAt":"2026-06-25T12:44:56.141Z",
        "pushedAt":"2026-06-25T12:44:56.141Z","sizeBytes":3141377939u64,"rateLimit":null,"exists":true})
    );
    let good = registry
        .lookup("getRemoteDigest", args.clone())
        .await
        .unwrap();
    assert_eq!(good["digest"], "sha256:abc");
    assert_eq!(good["rateLimit"]["remaining"], "4;w=300");
    assert_eq!(good["contentType"], "test/manifest");
    let missing = registry
        .lookup("getRemoteDigest", args.clone())
        .await
        .unwrap();
    assert_eq!(missing["exists"], false);
    for code_expected in ["REGISTRY_NO_DIGEST", "REGISTRY_RATE_LIMIT"] {
        assert_eq!(
            code(
                &registry
                    .lookup("getRemoteDigest", args.clone())
                    .await
                    .unwrap_err()
            ),
            code_expected
        );
    }
    let requests = captured.await.unwrap();
    assert!(requests[0].starts_with("GET /hub/test/image/tags/v1 "));
    assert_eq!(authorization(&requests[0]), "");
    assert!(requests[2].starts_with("HEAD /v2/test/image/manifests/v1 "));
}

#[tokio::test]
async fn platform_layers_are_cached_and_reused_for_engine_progress() {
    let dir = tempfile::tempdir().unwrap();
    let (registry, captured) = fixture(
        dir.path(),
        vec![
            ANON,
            (
                200,
                "",
                r#"{"manifests":[
            {"platform":{"os":"windows","architecture":"amd64"},"digest":"sha256:wrong"},
            {"platform":{"os":"linux","architecture":"arm64","variant":"v7"},"digest":"sha256:arm"},
            {"platform":{"os":"linux","architecture":"amd64"},"digest":"sha256:x86"}
        ]}"#,
            ),
            (
                200,
                "Docker-Content-Digest: sha256:chosen\r\n",
                r#"{"layers":[
            {"digest":"sha256:aabbccddeeff112233","size":2048},
            {"digest":"sha256:ffeeddbbccaa332211","size":1024},
            {"digest":"sha256:112233445566","size":-1}
        ]}"#,
            ),
            (404, "", ""),
        ],
    )
    .await;
    let options = registry.pull_options("alpine:latest").await.unwrap();
    let manifest = &options["manifest"];
    assert_eq!(manifest["totalBytes"], 3072);
    assert_eq!(
        manifest["layersById"],
        json!({"aabbccddeeff":2048,"ffeeddbbccaa":1024})
    );
    assert_eq!(manifest["digest"], "sha256:chosen");
    assert_eq!(
        registry
            .pull_options("docker.io/library/alpine:latest")
            .await
            .unwrap(),
        options
    );
    let missing = registry
        .lookup(
            "getRemoteLayerSizes",
            json!(["alpine","missing",{"arch":"x64"}]),
        )
        .await
        .unwrap();
    assert_eq!(missing["exists"], false);
    let requests = captured.await.unwrap();
    let desired = if cfg!(target_arch = "x86_64") {
        "x86"
    } else {
        "arm"
    };
    assert!(requests[2].starts_with(&format!(
        "GET /v2/library/alpine/manifests/sha256:{desired} "
    )));
}
