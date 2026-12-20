//! A Docker mapping selects a loopback port, never a renderer-supplied URL.
//! A 401 login page is a usable UI even though it is not a health response.
use super::{Engine, Service, Value, json};
use crate::service::{container_id, error};
use anyhow::Result;
use reqwest::{Client, redirect};
use std::time::Duration;
use tokio::time::{sleep, timeout};
use tokio_util::sync::CancellationToken;

const ATTEMPT: Duration = Duration::from_secs(2);

pub(in crate::service) fn mapped_url(inspect: &Value) -> Option<String> {
    const ORDER: [u16; 8] = [80, 7860, 3000, 8080, 5000, 9000, 9001, 9002];
    let ports = inspect["NetworkSettings"]["Ports"].as_object()?;
    let mut candidates = Vec::new();
    for (spec, mapped) in ports {
        let number = spec.strip_suffix("/tcp").unwrap_or(spec);
        let Some(port) = number.parse::<u16>().ok().filter(|n| *n > 0) else {
            continue;
        };
        for binding in mapped.as_array().into_iter().flatten() {
            // The generated origin always uses IPv4 loopback. A mapping
            // bound only to another interface cannot claim this address.
            if !matches!(
                binding["HostIp"].as_str(),
                None | Some("" | "0.0.0.0" | "127.0.0.1")
            ) {
                continue;
            }
            let field = &binding["HostPort"];
            let Some(host) = field
                .as_str()
                .and_then(|n| n.parse::<u16>().ok())
                .or_else(|| field.as_u64().and_then(|n| u16::try_from(n).ok()))
                .filter(|n| *n > 0)
            else {
                continue;
            };
            candidates.push((port, host));
        }
    }
    let preferred = ORDER
        .iter()
        .find_map(|p| candidates.iter().find(|(port, _)| port == p));
    let (_, host) =
        preferred.or_else(|| candidates.iter().min_by_key(|(port, h)| (*port == 22, *h)))?;
    Some(format!("http://127.0.0.1:{host}/"))
}

fn unavailable() -> anyhow::Error {
    error(
        "UI_NOT_READY",
        "Agent Zero started, but the UI is not reachable yet.",
    )
}

async fn check(client: &Client, url: &str) -> bool {
    client
        .get(url)
        .send()
        .await
        .is_ok_and(|response| response.status().as_u16() < 500)
}

async fn wait(client: &Client, url: &str, interval: u64) -> Result<()> {
    loop {
        if check(client, url).await {
            return Ok(());
        }
        sleep(Duration::from_millis(interval.max(1))).await;
    }
}

async fn ready(
    engine: &Engine,
    id: &str,
    limit: u64,
    interval: Option<u64>,
    cancel: &CancellationToken,
) -> Result<String> {
    let id = container_id(id)?;
    let probe = async {
        let inspect = engine
            .call("inspectContainer", json!([id]))
            .await
            .map_err(|_| unavailable())?;
        let url = mapped_url(&inspect).ok_or_else(unavailable)?;
        let client = Client::builder()
            .no_proxy()
            .redirect(redirect::Policy::none())
            .user_agent("A0-Launcher")
            .timeout(ATTEMPT)
            .build()?;
        if let Some(interval) = interval {
            wait(&client, &url, interval).await?;
        } else if !check(&client, &url).await {
            return Err(unavailable());
        }
        Ok(url)
    };
    tokio::select! {biased;
        _=cancel.cancelled()=>Err(error("OP_CANCELED","Canceled")),
        result=timeout(Duration::from_millis(limit),probe)=>result.map_err(|_|unavailable())?
    }
}

impl Service {
    pub(in crate::service) async fn container_ui_url(
        &self,
        id: &str,
        timeout_ms: u64,
        interval_ms: u64,
    ) -> Result<String> {
        let (engine, _) = self.local_target(id).await?;
        ready(&engine, id, timeout_ms, Some(interval_ms), &self.closing).await
    }

    pub(in crate::service) async fn wait_for_ui(
        &self,
        engine: &Engine,
        id: &str,
        timeout_ms: u64,
        cancel: &CancellationToken,
    ) -> Result<String> {
        ready(engine, id, timeout_ms, Some(450), cancel).await
    }

    pub(in crate::service) async fn active_ui_url(&self, engine: &Engine, id: &str) -> Value {
        ready(engine, id, 2_000, None, &self.closing)
            .await
            .map(Value::String)
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::health::tests::read_request;
    use tokio::{io::AsyncWriteExt, net::TcpListener};

    #[test]
    fn prefers_published_http_port_and_ignores_udp_and_unbound_ports() {
        let mut data = json!({"NetworkSettings":{"Ports":{
            "22/tcp":[{"HostPort":"1"}],"53/udp":[{"HostPort":"2"}],
            "8000/tcp":[{"HostPort":150}],"9000/tcp":null,"7860/tcp":[{"HostPort":"14000"}],
            "80/tcp":[{"HostPort":"65536"},{"HostIp":"0.0.0.0","HostPort":"32080"}]
        }}});
        assert_eq!(
            mapped_url(&data).as_deref(),
            Some("http://127.0.0.1:32080/")
        );
        data["NetworkSettings"]["Ports"]["80/tcp"] = Value::Null;
        assert_eq!(
            mapped_url(&data).as_deref(),
            Some("http://127.0.0.1:14000/")
        );
        data["NetworkSettings"]["Ports"]["7860/tcp"] = Value::Null;
        assert_eq!(mapped_url(&data).as_deref(), Some("http://127.0.0.1:150/"));
    }

    #[tokio::test]
    async fn waits_through_server_errors_until_login_and_cancels_blocked_inspection() -> Result<()>
    {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let origin = listener.local_addr()?;
        let server = tokio::spawn(async move {
            for status in ["503 Starting", "401 Sign In"] {
                let mut stream = read_request(&listener, b"GET / HTTP/").await.unwrap();
                let response =
                    format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                stream.write_all(response.as_bytes()).await.unwrap();
            }
            read_request(&listener, b"GET /").await.unwrap()
        });
        let client = Client::builder().no_proxy().build()?;
        timeout(ATTEMPT, wait(&client, &format!("http://{origin}/"), 1)).await??;
        let engine = Engine::new(&json!({"dockerHost":format!("tcp://{origin}")}))?;
        let token = CancellationToken::new();
        let cancel = async {
            let _stream = server.await.unwrap();
            token.cancel();
        };
        let (res, ()) = timeout(ATTEMPT, async {
            tokio::join!(ready(&engine, "ab12", 300_000, Some(450), &token), cancel)
        })
        .await?;
        assert_eq!(crate::service::code(&res.unwrap_err()), "OP_CANCELED");
        Ok(())
    }
}
