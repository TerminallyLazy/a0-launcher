use super::*;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    task::LocalSet,
    time::{sleep, timeout},
};

#[test]
fn credential_and_local_egress_guards_apply_before_a_probe() {
    let forbidden =
        json!({"url":"https://user:synthetic@127.0.0.1:1","allowUntrustedCertificate":true});
    assert!(target("remote:abc", &forbidden).is_none());
    assert!(target("local:abc", &json!({"uiUrl":"https://agent.example.com"})).is_none());
    let local = target(
        "local:abc",
        &json!({"uiUrl":"https://127.0.0.1:3000","allowUntrustedCertificate":true}),
    )
    .unwrap();
    assert!(!local.opted_in);
    let remote=target("remote:abc",&json!({"url":"https://agent.example.com/a%20b///?secret=x#token","allowUntrustedCertificate":true})).unwrap();
    assert_eq!(
        remote.address.as_str(),
        "https://agent.example.com/a%20b/api/health"
    );
    assert!(remote.opted_in);
}

#[test]
fn stopped_instances_keep_valid_identity_without_persisting_health_or_error_details() {
    let dir = tempfile::tempdir().unwrap();
    let app = Service::fixture(dir.path());
    let target = target("local:abc", &json!({"uiUrl":"http://127.0.0.1:3210"})).unwrap();
    let source = identity::normalize(&json!({"branch":"ready","tag":"v1.2","token":"private"}));
    assert!(app.health.complete(&target, Ok(source)));
    app.health.complete(&target, Err("Probe failed".into()));
    let cache = app.health.snapshot();
    assert!(!cache.to_string().contains("private"));
    assert!(!cache.to_string().contains("Probe failed"));
    assert!(cache["entries"]["local:abc"].get("status").is_none());
    let restored = Service::fixture(dir.path());
    restored.health.restore(&cache);
    let mut local = json!([{"containerId":"abc","state":"exited","runtimeBranch":"fallback"}]);
    restored.enrich_health(&mut local, "local", false);
    assert_eq!(local[0]["runtimeTag"], "v1.2");
    assert_eq!(local[0]["runtimeBranch"], "ready");
    assert!(local[0].get("health").is_none());
}

async fn accept(listener: &TcpListener) -> anyhow::Result<TcpStream> {
    read_request(listener, b"GET /api/health HTTP/").await
}

pub(super) async fn read_request(
    listener: &TcpListener,
    prefix: &[u8],
) -> anyhow::Result<TcpStream> {
    let (mut stream, _) = timeout(TIMEOUT, listener.accept()).await??;
    let mut request = Vec::new();
    while !request.ends_with(b"\r\n\r\n") && request.len() < 4096 {
        if timeout(TIMEOUT, stream.read_buf(&mut request)).await?? == 0 {
            break;
        }
    }
    assert!(request.starts_with(prefix));
    Ok(stream)
}
async fn answer(stream: &mut TcpStream, body: &str) -> anyhow::Result<()> {
    let header = format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(header.as_bytes()).await?;
    stream.write_all(body.as_bytes()).await?;
    stream.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn oversized_metadata_and_redirects_do_not_start_a_second_request() -> anyhow::Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let request = target("remote:abc", &json!({"url":format!("http://{addr}/")})).unwrap();
    for redirect in [false, true] {
        let server = async {
            let mut socket = accept(&listener).await?;
            if redirect {
                let header = format!(
                    "HTTP/1.1 302 Found\r\nLocation: http://{addr}/redirect\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
                socket.write_all(header.as_bytes()).await?;
            } else {
                let body = json!({"gitinfo":{"branch":"injected"},"message":"x".repeat(LIMIT)})
                    .to_string();
                answer(&mut socket, &body).await?;
            }
            Ok::<_, anyhow::Error>(())
        };
        let (answer, served) = tokio::join!(probe(&request), server);
        served?;
        assert_eq!(answer, Ok(None));
    }
    Ok(())
}

#[tokio::test]
async fn old_results_cannot_repopulate_a_changed_address_or_its_disk_cache() -> anyhow::Result<()> {
    LocalSet::new()
        .run_until(async {
            let dir = tempfile::tempdir()?;
            let app = Service::fixture(dir.path());
            let old = TcpListener::bind("127.0.0.1:0").await?;
            let new = TcpListener::bind("127.0.0.1:0").await?;
            let mut remote = app
                .store(
                    "writeRemoteInstance",
                    json!([{"name":"Test","url":format!("http://{}/",old.local_addr()?)}]),
                )
                .await?;
            let key = format!("remote:{}", text(&remote["id"]));
            app.load_health().await;
            let mut rows = json!([remote]);
            app.enrich_health(&mut rows, "remote", false);
            app.enrich_health(&mut rows, "remote", true);
            assert_eq!(app.health.pending.borrow().len(), 1);
            let mut before = accept(&old).await?;
            remote["url"] = format!("http://{}/", new.local_addr()?).into();
            let saved = app.store("writeRemoteInstance", json!([remote])).await?;
            app.invalidate_health(&key);
            let mut rows = json!([saved]);
            app.enrich_health(&mut rows, "remote", false);
            let mut after = accept(&new).await?;
            answer(
                &mut after,
                r#"{"gitinfo":{"branch":"current","short_tag":"v2.3"}}"#,
            )
            .await?;
            timeout(TIMEOUT, async {
                while !app.health.pending.borrow().is_empty() {
                    sleep(Duration::from_millis(2)).await;
                }
            })
            .await?;
            // The original untrusted socket has been dropped, so even an
            // answer sent after the new result cannot populate the cache.
            let mut byte = [0u8; 1];
            assert!(matches!(
                timeout(TIMEOUT, before.read(&mut byte)).await?,
                Ok(0) | Err(_)
            ));
            timeout(TIMEOUT, async {
                loop {
                    let cache = app
                        .store("readRuntimeIdentityCache", json!([]))
                        .await
                        .unwrap();
                    if cache["entries"][&key].is_object() {
                        break;
                    }
                    sleep(Duration::from_millis(2)).await;
                }
            })
            .await?;
            app.enrich_health(&mut rows, "remote", false);
            assert!(app.health.pending.borrow().is_empty());
            assert_eq!(rows[0]["runtimeBranch"], "current");
            assert_eq!(rows[0]["health"]["status"], "online");
            let reloaded = Service::fixture(dir.path());
            reloaded.load_health().await;
            assert_eq!(
                reloaded.health.snapshot()["entries"][&key]["runtimeSource"]["branch"],
                "current"
            );
            Ok(())
        })
        .await
}
