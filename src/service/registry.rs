//! Docker Hub metadata does not depend on a running Docker daemon. Repository
//! credentials and manifest size hints are private inputs to Engine pulls.
mod credentials;
mod manifests;
#[cfg(test)]
mod tests;

use super::{Service, command, error, read_bounded, text};
use anyhow::{Result, ensure};
use credentials::HUB;
use manifests::{LayerKey, Platform};
use reqwest::{
    Client, Method, Response, Url,
    header::{self, HeaderMap, HeaderValue},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    cell::{OnceCell, RefCell},
    collections::{BTreeSet, HashMap, HashSet},
    path::PathBuf,
    time::{Duration, Instant},
};
use tokio::sync::Mutex;

const MAX_METADATA: usize = 4 * 1024 * 1024;

struct Cached<T> {
    expires: Instant,
    value: T,
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct Scope {
    repo: String,
    // Distinguish a changed Docker account without persisting credentials.
    login: Option<[u8; 32]>,
}

struct Access {
    scope: Scope,
    basic: Option<HeaderValue>,
}

impl Access {
    fn new(repo: String, auth: &Value) -> Self {
        let basic = credentials::basic(auth);
        let login = basic
            .as_ref()
            .map(|header| Sha256::digest(header.as_bytes()).into());
        Self {
            scope: Scope { repo, login },
            basic,
        }
    }
}

pub(super) struct Registry {
    config: Option<PathBuf>,
    registry: String,
    token_url: String,
    hub: String,
    client: OnceCell<Client>,
    tokens: Mutex<HashMap<Scope, Cached<HeaderValue>>>,
    layers: RefCell<HashMap<LayerKey, Cached<Value>>>,
}

impl Default for Registry {
    fn default() -> Self {
        Self {
            config: credentials::config_dir(),
            registry: "https://registry-1.docker.io".into(),
            token_url: "https://auth.docker.io/token".into(),
            hub: "https://hub.docker.com/v2/repositories".into(),
            client: OnceCell::new(),
            tokens: Mutex::default(),
            layers: RefCell::default(),
        }
    }
}

fn failure() -> anyhow::Error {
    error(
        "REGISTRY_ERROR",
        "Update checks are unavailable right now. Please try again later.",
    )
}
fn auth_failed() -> anyhow::Error {
    error(
        "REGISTRY_AUTH_FAILED",
        "Docker Hub authentication failed. Check your Docker sign-in.",
    )
}
fn pagination() -> anyhow::Error {
    error(
        "REGISTRY_PAGINATION_ERROR",
        "Docker Hub returned an invalid page link.",
    )
}
fn invalid() -> anyhow::Error {
    error("INVALID_INPUT", "Invalid Docker image reference.")
}
fn status(response: &Response, auth: bool, allow_missing: bool) -> Result<()> {
    match response.status().as_u16() {
        200..=299 => Ok(()),
        404 if allow_missing => Ok(()),
        429 => Err(error(
            "REGISTRY_RATE_LIMIT",
            "Docker Hub rate limit reached. Try again later.",
        )),
        _ if auth => Err(auth_failed()),
        _ => Err(failure()),
    }
}
fn value(headers: &HeaderMap, key: &str) -> Value {
    headers
        .get(key)
        .and_then(|v| v.to_str().ok())
        .filter(|s| !s.is_empty() && s.len() <= 1024)
        .map_or(Value::Null, Value::from)
}
fn rate_limit(headers: &HeaderMap) -> Value {
    let fields = json!({
        "limit":value(headers,"ratelimit-limit"),
        "remaining":value(headers,"ratelimit-remaining"),
        "reset":value(headers,"ratelimit-reset"),
        "retryAfter":value(headers,"retry-after")
    });
    if fields
        .as_object()
        .is_some_and(|m| m.values().any(|v| !v.is_null()))
    {
        fields
    } else {
        Value::Null
    }
}

fn unsigned(input: &Value) -> Option<u64> {
    input.as_u64().or_else(|| input.as_str()?.parse().ok())
}

async fn body(response: Response, limit: usize) -> Result<Value> {
    let bytes = read_bounded(response, limit).await.map_err(|_| failure())?;
    serde_json::from_slice(&bytes).map_err(|_| failure())
}

/// Parse the registry before selecting a credential. An image tag on an
/// unqualified image (alpine:latest) is not a registry port.
fn split_repo(repo: &str) -> Result<(String, String)> {
    let repo = repo.trim();
    ensure!(!repo.is_empty() && repo.len() <= 255, invalid());
    let (server, path) = match repo.split_once('/') {
        Some((host, rest)) if host.contains(['.', ':']) || host == "localhost" => {
            (host.to_ascii_lowercase(), rest)
        }
        _ => (HUB.to_owned(), repo),
    };
    let server = match server.as_str() {
        "index.docker.io" | "registry-1.docker.io" => HUB.to_owned(),
        _ => server,
    };
    ensure!(
        !matches!(server.as_str(), "" | "." | "..")
            && server
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-:[]".contains(&b)),
        invalid()
    );
    ensure!(
        path.split('/').all(|part| !matches!(part, "" | "." | "..")
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))),
        invalid()
    );
    let repo = if server == HUB && !path.contains('/') {
        format!("library/{path}")
    } else {
        path.into()
    };
    Ok((server, repo))
}
fn valid_reference(reference: &str) -> bool {
    !matches!(reference, "" | "." | "..")
        && reference.len() <= 256
        && reference
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-:".contains(&b))
}

/// Docker Hub sends both absolute and relative links. Only page through
/// the exact repository URL. A bearer token must never follow another host.
fn next_page(current: &Url, headers: &HeaderMap) -> Result<Option<Url>> {
    for raw in headers.get_all(header::LINK) {
        let link = raw.to_str().map_err(|_| pagination())?;
        for segment in link.split(',') {
            let Some((uri, params)) = segment
                .trim()
                .strip_prefix('<')
                .and_then(|s| s.split_once('>'))
            else {
                continue;
            };
            let next = params.split(';').any(|p| {
                p.split_once('=').is_some_and(|(name, val)| {
                    name.trim().eq_ignore_ascii_case("rel")
                        && val.trim().trim_matches('"').eq_ignore_ascii_case("next")
                })
            });
            if next {
                let url = current.join(uri).map_err(|_| pagination())?;
                ensure!(
                    url.origin() == current.origin()
                        && url.path() == current.path()
                        && url.username().is_empty()
                        && url.password().is_none()
                        && url.fragment().is_none(),
                    pagination()
                );
                return Ok(Some(url));
            }
        }
    }
    Ok(None)
}

impl Registry {
    fn client(&self) -> Result<&Client> {
        if let Some(client) = self.client.get() {
            return Ok(client);
        }
        let client = Client::builder()
            .timeout(Duration::from_secs(15))
            .redirect(reqwest::redirect::Policy::none())
            .user_agent("A0-Launcher")
            .build()
            .map_err(|_| failure())?;
        Ok(self.client.get_or_init(|| client))
    }

    async fn token(&self, access: &Access, refresh: bool) -> Result<HeaderValue> {
        // Share a single exchange when a fresh catalog checks multiple tags.
        let mut tokens = self.tokens.lock().await;
        let now = Instant::now();
        if !refresh
            && let Some(cached) = tokens.get(&access.scope)
            && cached.expires > now + Duration::from_secs(10)
        {
            return Ok(cached.value.clone());
        }
        let scope = format!("repository:{}:pull", access.scope.repo);
        let mut request = self
            .client()?
            .get(&self.token_url)
            .query(&[("service", "registry.docker.io"), ("scope", &scope)])
            .header(header::ACCEPT, "application/json");
        if let Some(basic) = &access.basic {
            request = request.header(header::AUTHORIZATION, basic);
        }
        let response = request.send().await.map_err(|_| auth_failed())?;
        status(&response, true, false)?;
        let reply = body(response, 1024 * 1024)
            .await
            .map_err(|_| auth_failed())?;
        let token = ["token", "access_token"]
            .iter()
            .map(|key| text(&reply[*key]))
            .find(|s| !s.is_empty() && s.len() <= 64 * 1024)
            .ok_or_else(auth_failed)?;
        let mut value =
            HeaderValue::from_str(&format!("Bearer {token}")).map_err(|_| auth_failed())?;
        value.set_sensitive(true);
        let ttl = unsigned(&reply["expires_in"])
            .filter(|n| *n != 0)
            .unwrap_or(60)
            .min(86400);
        tokens.retain(|_, entry| entry.expires > now);
        if tokens.len() >= 64 {
            tokens.clear();
        }
        tokens.insert(
            access.scope.clone(),
            Cached {
                expires: now + Duration::from_secs(ttl),
                value: value.clone(),
            },
        );
        Ok(value)
    }

    async fn request(
        &self,
        access: &Access,
        method: Method,
        url: &Url,
        accept: &str,
    ) -> Result<(Response, Value)> {
        let mut limits = Value::Null;
        for refresh in [false, true] {
            let token = self.token(access, refresh).await?;
            let response = self
                .client()?
                .request(method.clone(), url.clone())
                .header(header::ACCEPT, accept)
                .header(header::AUTHORIZATION, token)
                .send()
                .await
                .map_err(|_| failure())?;
            let rate = rate_limit(response.headers());
            if !rate.is_null() {
                limits = rate;
            }
            if response.status() != 401 || refresh {
                status(&response, false, true)?;
                return Ok((response, limits));
            }
        }
        Err(failure())
    }

    async fn tags(&self, access: &Access) -> Result<Value> {
        let mut url = Url::parse(&format!(
            "{}/v2/{}/tags/list?n=100",
            self.registry, access.scope.repo
        ))?;
        let mut seen = HashSet::new();
        let mut tags = BTreeSet::new();
        let mut limits = Value::Null;
        loop {
            ensure!(seen.len() < 2000 && seen.insert(url.clone()), pagination());
            let (response, rate) = self
                .request(access, Method::GET, &url, "application/json")
                .await?;
            status(&response, false, false)?;
            if !rate.is_null() {
                limits = rate;
            }
            let next = next_page(&url, response.headers())?;
            let reply = body(response, MAX_METADATA).await?;
            if let Some(values) = reply["tags"].as_array() {
                for tag in values
                    .iter()
                    .filter_map(Value::as_str)
                    .filter(|s| valid_reference(s))
                {
                    tags.insert(tag.to_owned());
                }
            }
            ensure!(tags.len() <= 200_000, pagination());
            if let Some(page) = next {
                url = page;
            } else {
                break;
            }
        }
        Ok(json!({"tags":tags,"rateLimit":limits}))
    }

    async fn lookup(&self, action: &str, args: Value) -> Result<Value> {
        let (server, repo) = split_repo(text(&args[0]))?;
        // This metadata adapter addresses Hub only. Never send a private
        // registry name or its login to Docker Hub.
        ensure!(server == HUB, invalid());
        let tag = text(&args[1]).trim();
        ensure!(
            action == "listRemoteTags" || valid_reference(tag),
            invalid()
        );
        if action == "getRemoteTagMetadata" {
            return self.metadata(&repo, tag).await;
        }
        let auth = credentials::lookup(self.config.as_deref(), HUB).await;
        let access = Access::new(repo, &auth);
        match action {
            "listRemoteTags" => Ok(self.tags(&access).await?["tags"].take()),
            "getRemoteDigest" => self.digest(&access, tag).await,
            "getRemoteLayerSizes" => {
                self.layers(&access, tag, Platform::from_value(&args[2]))
                    .await
            }
            _ => Err(invalid()),
        }
    }

    async fn pull_options(&self, image: &str) -> Result<Value> {
        let image = image.trim();
        let (name, tag) = if let Some((raw, digest)) = image.split_once('@') {
            let name = raw
                .rsplit_once(':')
                .filter(|(_, s)| !s.contains('/'))
                .map_or(raw, |(r, _)| r);
            (name, digest)
        } else {
            image
                .rsplit_once(':')
                .filter(|(_, s)| !s.contains('/'))
                .unwrap_or((image, "latest"))
        };
        ensure!(valid_reference(tag), invalid());
        let (server, repo) = split_repo(name)?;
        let auth = credentials::lookup(self.config.as_deref(), &server).await;
        let manifest = if server == HUB {
            let access = Access::new(repo, &auth);
            // Size estimates must not block a pull on an unavailable Hub.
            tokio::time::timeout(
                Duration::from_secs(8),
                self.layers(&access, tag, Platform::from_value(&Value::Null)),
            )
            .await
            .ok()
            .and_then(Result::ok)
            .filter(|v| v["exists"] == true && v["totalBytes"].as_u64().unwrap_or(0) > 0)
            .unwrap_or(Value::Null)
        } else {
            Value::Null
        };
        Ok(json!({"authconfig":auth,"manifest":manifest}))
    }
}

impl Service {
    pub(super) async fn registry(&self, action: &str, mut args: Value) -> Result<Value> {
        ensure!(!self.smoke, invalid());
        let values = args.as_array_mut().ok_or_else(invalid)?;
        if values.is_empty() {
            values.push(json!(self.image_repo));
        } else if values[0].is_null() || values[0] == "" {
            values[0] = json!(self.image_repo);
        }
        self.registry.lookup(action, args).await
    }
    pub(super) async fn pull_options(&self, image: &str) -> Result<Value> {
        ensure!(!self.smoke, invalid());
        self.registry.pull_options(image).await
    }
}
