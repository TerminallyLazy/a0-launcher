//! Docker Engine HTTP API over the selected socket, pipe or network endpoint.
//! No proxy, redirect or ambient DOCKER_HOST can replace that selection.

use super::{Engine, error, invalid, text};
use anyhow::Result;
use percent_encoding::percent_decode_str;
use reqwest::{Client, Method, RequestBuilder, Response, Url};
use serde_json::{Value, json};
use std::{error::Error as _, fmt, io, time::Duration};

pub fn parse_host(raw: &str) -> Value {
    let raw = raw.trim();
    let invalid = || json!({"raw":"","kind":"invalid","error":"Invalid Docker endpoint"});
    if raw.is_empty() {
        return json!({"raw":"","kind":"default"});
    }
    if raw.len() > 4096 || raw.contains(['\0', '\r', '\n']) {
        return invalid();
    }
    if raw.starts_with('/') {
        return json!({"raw":raw,"kind":"unix","socketPath":raw});
    }
    let Ok(url) = Url::parse(raw) else {
        return invalid();
    };
    if !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return invalid();
    }
    match url.scheme() {
        "unix" => {
            let Ok(path) = percent_decode_str(url.path()).decode_utf8() else {
                return invalid();
            };
            if url.host_str().is_some()
                || !path.starts_with('/')
                || path.len() == 1
                || path.contains(['\0', '\r', '\n'])
            {
                return invalid();
            }
            json!({"raw":raw, "kind":"unix", "socketPath":path})
        }
        "npipe" => {
            // URL normalization removes "." path segments, so take the local pipe
            // name from the original URI after checking its exact local prefix.
            let address = &raw["npipe:".len()..];
            let Some(pipe) = address
                .strip_prefix("////./")
                .or_else(|| address.strip_prefix("//./"))
            else {
                return invalid();
            };
            let Ok(path) = percent_decode_str(pipe).decode_utf8() else {
                return invalid();
            };
            if !path.starts_with("pipe/")
                || path.contains(['\0', '\r', '\n', '\\'])
                || path.split('/').any(|s| matches!(s, "" | "." | ".."))
            {
                return invalid();
            }
            json!({"raw":raw, "kind":"npipe","socketPath":format!("//./{path}")})
        }
        scheme @ ("tcp" | "http" | "https") => {
            let Some(host) = url.host_str() else {
                return invalid();
            };
            if !matches!(url.path(), "" | "/") || url.port() == Some(0) {
                return invalid();
            }
            let protocol = if scheme == "tcp" { "http" } else { scheme };
            // URL removes an explicit :80/:443. Only an omitted port
            // should select Docker's 2375 default.
            let authority = raw
                .split_once("://")
                .map_or("", |(_, s)| s.trim_end_matches('/'));
            let port = match (scheme, url.port()) {
                (_, Some(port)) => port,
                ("http", None) if authority.ends_with(":80") => 80,
                ("https", None) if authority.ends_with(":443") => 443,
                _ => 2375,
            };
            json!({"raw":raw, "kind":scheme, "host":host, "port":port,"protocol":protocol})
        }
        _ => invalid(),
    }
}

impl Engine {
    pub fn new(env: &Value) -> Result<Self> {
        let candidate = env.get("dockerHost").unwrap_or(env);
        let mut host = match candidate.as_str() {
            Some(raw) => parse_host(raw),
            None => candidate.clone(),
        };
        if host["kind"] == "default" {
            host = parse_host(if cfg!(windows) {
                "npipe:////./pipe/docker_engine"
            } else {
                "unix:///var/run/docker.sock"
            });
        }
        let invalid_host = || error("INVALID_DOCKER_HOST", "Invalid Docker endpoint.");
        let builder = Client::builder()
            .http1_only()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .no_gzip()
            .connect_timeout(Duration::from_secs(12))
            .pool_max_idle_per_host(8);
        let (builder, base) = match text(&host["kind"]) {
            #[cfg(unix)]
            "unix" => {
                let socket = text(&host["socketPath"]);
                if !socket.starts_with('/') || socket.contains('\0') {
                    return Err(invalid_host());
                }
                (builder.unix_socket(socket), "http://localhost/".to_owned())
            }
            #[cfg(windows)]
            "npipe" => {
                let path = text(&host["socketPath"]).replace('\\', "/");
                if !path.starts_with("//./pipe/") || path.contains('\0') {
                    return Err(invalid_host());
                }
                (
                    builder.windows_named_pipe(path.replace('/', "\\")),
                    "http://localhost/".to_owned(),
                )
            }
            scheme @ ("tcp" | "http" | "https") => {
                let protocol = if scheme == "https" { "https" } else { "http" };
                let name = text(&host["host"]);
                let port = host["port"]
                    .as_u64()
                    .filter(|port| (1..=65535).contains(port))
                    .ok_or_else(invalid_host)?;
                if name.is_empty()
                    || name.contains(['/', '@', '\\', '?', '#'])
                    || name.chars().any(char::is_whitespace)
                {
                    return Err(invalid_host());
                }
                (builder, format!("{protocol}://{name}:{port}/"))
            }
            _ => return Err(invalid_host()),
        };
        let base = Url::parse(&base).map_err(|_| invalid_host())?;
        let mut environment = if env.get("dockerHost").is_some() {
            env.clone()
        } else {
            json!({})
        };
        environment["dockerHost"] = host;
        Ok(Self {
            client: builder.build().map_err(transport_error)?,
            base,
            env: std::sync::Arc::new(environment),
            pulls: Default::default(),
        })
    }

    pub(super) fn request(&self, method: Method, path: &[&str]) -> Result<RequestBuilder> {
        if path.iter().any(|part| {
            matches!(*part, "" | "." | "..") || part.contains(['\0', '\n', '\r', '/', '\\'])
        }) {
            return Err(invalid("Invalid Docker resource name."));
        }
        let mut url = self.base.clone();
        url.path_segments_mut()
            .expect("HTTP endpoint")
            .clear()
            .extend(path);
        let request = self.client.request(method, url);
        // Never give a long-running pull, workspace transfer or following
        // log a fixed total deadline. Ordinary control calls must still end
        // when a socket accepts the connection but stops answering.
        Ok(match path {
            ["images", "create"] | ["containers", _, "archive" | "logs"] => request,
            ["containers", _, "wait"] | ["commit"] => request.timeout(Duration::from_secs(1800)),
            _ => request.timeout(Duration::from_secs(90)),
        })
    }

    pub(super) async fn get(&self, path: &[&str]) -> Result<Value> {
        json_response(self.request(Method::GET, path)?).await
    }
}

// Retain status for recovery policy (e.g. optional paths or in-use images).
// Never pass daemon response bodies, URLs, headers or command lines to the UI.
#[derive(Debug)]
struct HttpStatus(u16, String);
impl fmt::Display for HttpStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.1)
    }
}

pub fn status(error: &anyhow::Error) -> Option<u16> {
    error.downcast_ref::<HttpStatus>().map(|s| s.0)
}

pub(super) fn api_error(status: u16, body: &str) -> anyhow::Error {
    let body = body.to_ascii_lowercase();
    let (code, message) = match status {
        _ if status == 429 || body.contains("rate limit") || body.contains("too many requests") => {
            (
                "DOCKER_PULL_RATE_LIMIT",
                "Docker Hub pull limit reached. Sign in to Docker or try again later.",
            )
        }
        _ if body.contains("port is already allocated")
            || body.contains("address already in use") =>
        {
            (
                "CONFLICT",
                "That port is already in use. Choose different ports and try again.",
            )
        }
        401 | 403 => ("PERMISSION_DENIED", "Permission denied accessing Docker."),
        404 => ("NOT_FOUND", "Docker resource not found."),
        409 => ("CONFLICT", "Docker operation conflict."),
        _ if body.contains("unauthorized") || body.contains("pull access denied") => (
            "REGISTRY_AUTH_FAILED",
            "Image access denied. Check your registry sign-in.",
        ),
        _ if body.contains("no space left on device") => {
            ("DOCKER_ERROR", "Docker has run out of disk space.")
        }
        _ => ("DOCKER_ERROR", "Docker operation failed."),
    };
    error(code, message).context(HttpStatus(status, message.to_owned()))
}

pub(super) fn transport_error(err: reqwest::Error) -> anyhow::Error {
    let mut cause = err.source();
    while let Some(source) = cause {
        if let Some(io) = source.downcast_ref::<io::Error>() {
            match io.kind() {
                io::ErrorKind::PermissionDenied => {
                    return error("PERMISSION_DENIED", "Permission denied accessing Docker.");
                }
                io::ErrorKind::NotFound => {
                    return error(
                        "DOCKER_NOT_FOUND",
                        "Docker is not installed or not available.",
                    );
                }
                _ => {}
            }
        }
        cause = source.source();
    }
    if err.is_timeout() || err.is_connect() {
        error("DAEMON_UNAVAILABLE", "Docker daemon is not reachable.")
    } else {
        error("DOCKER_ERROR", "Docker communication failed.")
    }
}

pub(super) async fn send(request: RequestBuilder) -> Result<Response> {
    let mut response = request.send().await.map_err(transport_error)?;
    if response.status().is_success() {
        return Ok(response);
    }
    let status = response.status().as_u16();
    let mut message = Vec::new();
    while let Ok(Some(chunk)) = response.chunk().await {
        if message.len() + chunk.len() > 64 * 1024 {
            break;
        }
        message.extend_from_slice(&chunk);
    }
    Err(api_error(status, &String::from_utf8_lossy(&message)))
}

pub(super) async fn bytes(mut response: Response, limit: usize) -> Result<Vec<u8>> {
    let mut output = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(transport_error)? {
        if output.len().saturating_add(chunk.len()) > limit {
            return Err(error(
                "OUTPUT_TOO_LARGE",
                "Docker response exceeded the read limit.",
            ));
        }
        output.extend_from_slice(&chunk);
    }
    Ok(output)
}

pub(super) async fn json_response(request: RequestBuilder) -> Result<Value> {
    let response = send(request).await?;
    let body = bytes(response, 64 << 20).await?;
    if body.iter().all(u8::is_ascii_whitespace) {
        return Ok(Value::Null);
    }
    serde_json::from_slice(&body)
        .map_err(|_| error("DOCKER_ERROR", "Docker returned invalid data."))
}
