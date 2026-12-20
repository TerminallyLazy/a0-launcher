//! Remote health and last-seen runtime identity for dashboard Instances.
//! Checks never send credentials or follow redirects. In-flight work is
//! keyed by the saved target as well as the Instance ID.
mod identity;
mod readiness;
pub(super) use readiness::mapped_url;
#[cfg(test)]
mod tests;
mod tls;

use super::{Service, auth, engine::Engine, now, text};
use reqwest::{Client, redirect};
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    collections::HashMap,
    time::{Duration, Instant},
};
use tokio::sync::{Mutex, OnceCell, Semaphore};
use tokio_util::sync::CancellationToken;
use url::Url;

const TTL: Duration = Duration::from_secs(30);
const TIMEOUT: Duration = Duration::from_millis(1_500);
const LIMIT: usize = 32 * 1024;

#[derive(Default)]
struct Entry {
    url: String,
    opted_in: bool,
    checked: Option<Instant>,
    status: Value,
    source: Option<Value>,
    seen: String,
}

pub(super) struct Health {
    loaded: OnceCell<()>,
    entries: RefCell<HashMap<String, Entry>>,
    pending: RefCell<HashMap<Target, CancellationToken>>,
    requests: Semaphore,
    writes: Mutex<()>,
}

impl Default for Health {
    fn default() -> Self {
        Self {
            loaded: OnceCell::new(),
            entries: Default::default(),
            pending: Default::default(),
            requests: Semaphore::new(16),
            writes: Mutex::new(()),
        }
    }
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
struct Target {
    key: String,
    address: Url,
    opted_in: bool,
}

fn valid_key(key: &str) -> bool {
    key.split_once(':').is_some_and(|(kind, id)| {
        matches!(kind, "local" | "remote")
            && !id.is_empty()
            && id.len() <= 256
            && !id.chars().any(|c| c.is_whitespace() || c.is_control())
    })
}

fn target(key: &str, row: &Value) -> Option<Target> {
    let remote = key.starts_with("remote:");
    let mut url = auth::http(text(&row[if remote { "url" } else { "uiUrl" }]))?;
    if !remote && !auth::local(&url) {
        return None;
    }
    let path = url.path().trim_end_matches('/');
    url.set_path(&format!("{path}/api/health"));
    url.set_query(None);
    url.set_fragment(None);
    let opted_in = remote && url.scheme() == "https" && row["allowUntrustedCertificate"] == true;
    Some(Target {
        key: key.to_owned(),
        address: url,
        opted_in,
    })
}

fn request_error(failure: reqwest::Error) -> String {
    if failure.is_timeout() {
        "Health check timed out"
    } else if failure.is_connect() {
        "Connection or certificate was not accepted"
    } else {
        "Health check failed"
    }
    .into()
}

async fn probe(target: &Target) -> Result<Option<Value>, String> {
    let url = &target.address;
    if !url.username().is_empty() || url.password().is_some() {
        return Err("Credentials are not allowed in a health URL".into());
    }
    let mut client = Client::builder()
        .no_proxy()
        .redirect(redirect::Policy::none())
        .pool_max_idle_per_host(0)
        .timeout(TIMEOUT)
        .user_agent("A0-Launcher");
    if target.opted_in && target.key.starts_with("remote:") && url.scheme() == "https" {
        let config = tls::config(url.host_str().ok_or("Invalid remote health URL")?)
            .map_err(|_| "Certificate not accepted")?;
        client = client.use_preconfigured_tls(config);
    }
    let mut response = client
        .build()
        .map_err(request_error)?
        .get(url.clone())
        .header("Accept", "application/json,*/*")
        .send()
        .await
        .map_err(request_error)?;
    let status = response.status();
    if !(status.is_success() || status.is_redirection()) {
        return Err(format!("HTTP {}", status.as_u16()));
    }
    // Older versions can be reachable without sending any parsed metadata.
    if response.content_length().is_some_and(|n| n > LIMIT as u64) {
        return Ok(None);
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(request_error)? {
        if chunk.len() > LIMIT - body.len() {
            return Ok(None);
        }
        body.extend_from_slice(&chunk);
    }
    Ok(serde_json::from_slice(&body)
        .ok()
        .as_ref()
        .and_then(identity::from_response))
}

impl Health {
    fn restore(&self, cache: &Value) {
        let Some(rows) = cache["entries"].as_object() else {
            return;
        };
        let mut entries = self.entries.borrow_mut();
        for (key, item) in rows.iter().take(512) {
            if !valid_key(key) {
                continue;
            }
            let Some(source) = identity::normalize(&item["runtimeSource"]) else {
                continue;
            };
            let url = auth::http(text(&item["url"]))
                .filter(|u| u.query().is_none() && u.fragment().is_none())
                .map_or(String::new(), String::from);
            let seen = text(&item["seenAt"]);
            let seen = if chrono::DateTime::parse_from_rfc3339(seen).is_ok() {
                seen.into()
            } else {
                String::new()
            };
            entries.entry(key.clone()).or_insert_with(|| Entry {
                url,
                source: Some(source),
                seen,
                ..Entry::default()
            });
        }
    }

    fn snapshot(&self) -> Value {
        let entries = self.entries.borrow();
        let mut rows: Vec<_> = entries.iter().filter(|(_, e)| e.source.is_some()).collect();
        rows.sort_unstable_by(|(a, left), (b, right)| {
            right.seen.cmp(&left.seen).then_with(|| a.cmp(b))
        });
        let mut cache = json!({});
        for (key, entry) in rows.into_iter().take(512) {
            cache[key] = json!({"url":entry.url,"runtimeSource":entry.source,"seenAt":entry.seen});
        }
        json!({"entries":cache,"updatedAt":now()})
    }

    fn complete(&self, target: &Target, answer: Result<Option<Value>, String>) -> bool {
        let mut entries = self.entries.borrow_mut();
        let entry = entries.entry(target.key.clone()).or_default();
        let url = target.address.as_str();
        let moved = entry.url != url;
        let had_source = entry.source.is_some();
        if moved && target.key.starts_with("remote:") {
            *entry = Entry::default();
        }
        entry.url = url.to_owned();
        entry.opted_in = target.opted_in;
        entry.checked = Some(Instant::now());
        let stamp = now();
        entry.status = match &answer {
            Ok(_) => json!({"status":"online","checkedAt":stamp}),
            Err(message) => json!({"status":"offline","checkedAt":stamp,"error":message}),
        };
        if let Ok(Some(source)) = answer {
            let changed = entry.source.as_ref() != Some(&source);
            entry.seen = stamp;
            entry.source = Some(source);
            return changed || moved;
        }
        moved && had_source
    }
}

impl Service {
    pub(super) async fn load_health(&self) {
        self.health
            .loaded
            .get_or_init(|| async {
                if let Ok(cache) = self.store("readRuntimeIdentityCache", json!([])).await {
                    self.health.restore(&cache);
                }
            })
            .await;
    }

    fn save_health(&self) {
        let app = self.clone();
        self.spawn(async move {
            let _writer = app.health.writes.lock().await;
            let snapshot = app.health.snapshot();
            let _ = app
                .store("writeRuntimeIdentityCache", json!([snapshot]))
                .await;
        });
    }

    pub(super) fn invalidate_health(&self, key: &str) {
        self.health.pending.borrow_mut().retain(|target, cancel| {
            if target.key != key {
                return true;
            }
            cancel.cancel();
            false
        });
        if self
            .health
            .entries
            .borrow_mut()
            .remove(key)
            .is_some_and(|e| e.source.is_some())
        {
            self.save_health();
        }
    }

    async fn next_probe(&self, remote: &Target) -> Option<Result<Option<Value>, String>> {
        let _permit = self.health.requests.acquire().await.ok()?;
        if let Some(id) = remote.key.strip_prefix("remote:") {
            let saved = self.remote_instance(id).await.ok()?;
            if target(&remote.key, &saved).as_ref() != Some(remote) {
                return None;
            }
        }
        Some(probe(remote).await)
    }

    fn queue_probe(&self, target: Target) {
        let cancel = CancellationToken::new();
        {
            let mut jobs = self.health.pending.borrow_mut();
            if jobs.contains_key(&target) {
                return;
            }
            jobs.insert(target.clone(), cancel.clone());
        }
        let app = self.clone();
        self.spawn(async move {
            // Invalidating a saved address or changing trust cancels even
            // a pending TLS handshake. A new check may own the key already.
            let result = tokio::select! {biased;
                _=cancel.cancelled()=>return,
                reply=app.next_probe(&target)=>reply
            };
            app.health.pending.borrow_mut().remove(&target);
            let Some(answer) = result else {
                return;
            };
            if app.health.complete(&target, answer) {
                app.save_health();
            }
            app.emit_cached();
        });
    }

    pub(super) fn enrich_health(&self, instances: &mut Value, kind: &str, force: bool) {
        let Some(rows) = instances.as_array_mut() else {
            return;
        };
        let remote = kind == "remote";
        let entries = self.health.entries.borrow();
        for row in rows {
            let id = text(&row[if remote { "id" } else { "containerId" }]).trim();
            let key = format!("{kind}:{id}");
            if !valid_key(&key) {
                continue;
            }
            let desired = target(&key, row);
            let cached = entries.get(&key);
            let matching = cached.filter(|e| {
                desired
                    .as_ref()
                    .is_some_and(|t| t.address.as_str() == e.url)
            });
            let live = matching.filter(|e| {
                e.checked.is_some() && desired.as_ref().is_some_and(|t| t.opted_in == e.opted_in)
            });
            if let Some(source) =
                if remote { matching } else { cached }.and_then(|e| e.source.as_ref())
            {
                identity::apply(row, source);
            }
            if remote {
                row["health"] =
                    live.map_or_else(|| json!({"status":"checking"}), |e| e.status.clone());
            }
            let fresh =
                !force && live.is_some_and(|e| e.checked.is_some_and(|at| at.elapsed() < TTL));
            if !self.smoke
                && !fresh
                && (remote || text(&row["state"]).eq_ignore_ascii_case("running"))
                && let Some(target) = desired
            {
                self.queue_probe(target);
            }
        }
    }
}
