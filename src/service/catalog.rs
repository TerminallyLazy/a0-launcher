//! Version discovery is independent of the local Docker daemon. GitHub
//! supplies the published release list, Hub supplies availability and the
//! scoped local inventory supplies actual installed and active image IDs.
mod cache;
mod github;
mod rows;
#[cfg(test)]
mod tests;

use super::{Service, code, dashboard::array, error, inventory::active_name, releases, text};
use anyhow::{Result, ensure};
use chrono::{DateTime, SecondsFormat, Utc};
use semver::Version;
use serde_json::{Value, json};
use std::{
    cell::Cell,
    collections::{HashMap, HashSet},
    time::{Duration, Instant},
};
use tokio::sync::Mutex;

const CHANNELS: [&str; 4] = ["latest", "ready", "v3", "testing"];
const LOCAL: [&str; 3] = ["local", "development", "main"];
const DAY: i64 = 86_400_000;

#[derive(Default)]
pub(super) struct Catalog {
    releases: Mutex<()>,
    writes: Mutex<()>,
    last_warmup: Cell<Option<Instant>>,
    warming: Cell<bool>,
}

fn release_version(tag: &str) -> Option<Version> {
    let tag = tag.trim();
    if !tag.starts_with('v') {
        return None;
    }
    let v = releases::version(tag).ok()?;
    // Existing catalogs used npm semver's safe integer bounds.
    (v.major.max(v.minor).max(v.patch) <= 9_007_199_254_740_991).then_some(v)
}
pub(super) fn is_release(tag: &str) -> bool {
    release_version(tag).is_some()
}
pub(super) fn is_channel(tag: &str) -> bool {
    CHANNELS.contains(&tag.trim())
}

pub(super) fn activate_tag(tag: &str) -> Result<&str> {
    let t = tag.trim();
    ensure!(
        t.len() <= 128
            && t.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
            && t.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)),
        error("INVALID_TAG", "Invalid tag")
    );
    Ok(t)
}

pub(super) fn install_tag(tag: &str) -> Result<&str> {
    let t = activate_tag(tag)?;
    ensure!(
        is_release(t) || is_channel(t) || LOCAL.contains(&t),
        error("TAG_NOT_ALLOWED", "Tag not allowed for install")
    );
    Ok(t)
}

fn instant(v: &Value) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(text(v))
        .ok()
        .map(|d| d.to_utc())
}
fn iso(v: &Value) -> Option<String> {
    instant(v).map(|d| d.to_rfc3339_opts(SecondsFormat::Millis, true))
}
fn fresh(v: &Value, now: i64) -> bool {
    instant(v).is_some_and(|d| now.saturating_sub(d.timestamp_millis()) < DAY)
}

fn visible_releases(data: &Value) -> Vec<&Value> {
    let available: HashSet<_> = array(&data["tags"])
        .iter()
        .filter_map(Value::as_str)
        .collect();
    let mut visible = Vec::new();
    let mut misses = 0;
    for release in array(&data["releases"]) {
        let tag = text(&release["tag"]);
        if !is_release(tag) {
            continue;
        }
        // Keep the catalog intact when tag discovery itself failed. In
        // otherwise valid results a single missing image can be a gap.
        if available.is_empty() || available.contains(tag) {
            visible.push(release);
            misses = 0;
        } else {
            misses += 1;
            if misses >= 2 {
                break;
            }
        }
    }
    visible
}

struct Inventory<'a> {
    releases: Vec<&'a Value>,
    local: HashMap<&'a str, &'a Value>,
    local_order: Vec<&'a str>,
    active_tag: String,
    active_state: Value,
}

impl<'a> Inventory<'a> {
    fn new(data: &'a Value, images: &'a Value, containers: &Value, repo: &str) -> Self {
        let name = active_name(repo);
        let active = array(containers)
            .iter()
            .find(|c| c["containerName"] == name)
            .unwrap_or(&Value::Null);
        let mut local = HashMap::new();
        let mut local_order = Vec::new();
        for img in array(images) {
            let tag = text(&img["tag"]).trim();
            if !tag.is_empty()
                && let std::collections::hash_map::Entry::Vacant(entry) = local.entry(tag)
            {
                entry.insert(img);
                local_order.push(tag);
            }
        }
        Self {
            releases: visible_releases(data),
            local,
            local_order,
            active_tag: text(&active["tag"]).to_owned(),
            active_state: json!(active["state"].as_str()),
        }
    }

    fn latest(&self) -> &str {
        self.releases.first().map_or("", |r| text(&r["tag"]))
    }

    fn probe_tags<'b>(&'b self, retained: &'b Value) -> Vec<&'b str> {
        let mut seen = HashSet::new();
        CHANNELS
            .into_iter()
            .chain([self.latest(), self.active_tag.as_str()])
            .chain(array(retained).iter().map(|v| text(&v["versionTag"])))
            .chain(self.local_order.iter().copied())
            .filter(|tag| is_channel(tag) || is_release(tag))
            .chain(LOCAL.into_iter().filter(|tag| self.local.contains_key(tag)))
            .filter(|tag| seen.insert(*tag))
            .collect()
    }
}

impl Service {
    pub(super) async fn catalog_data(&self, force: bool) -> Value {
        let (mut data, tags) = tokio::join!(
            self.official_releases(force),
            self.registry("listRemoteTags", json!([self.image_repo]))
        );
        data["tags"] = tags.unwrap_or(Value::Null);
        data
    }

    pub(super) async fn build_catalog(
        &self,
        data: &Value,
        images: &Value,
        containers: &mut Value,
        retained: &Value,
        force: bool,
    ) -> Result<Value> {
        let inventory = Inventory::new(data, images, containers, &self.image_repo);
        let offline = data["offline"] == true;
        let tags = inventory.probe_tags(retained);
        let entries = self.availability(&tags, offline, force).await?;
        let versions = inventory.versions(&entries, containers, &self.current_operation());
        if !offline && !inventory.releases.is_empty() {
            self.warm_sizes(&inventory.releases);
        }
        let latest = inventory.latest();
        Ok(json!({
            "versions":versions,"latestReleaseTag":(!latest.is_empty()).then_some(latest),
            "lastSyncedAt":data["lastSyncedAt"],"offline":offline
        }))
    }

    fn warm_sizes(&self, releases: &[&Value]) {
        if self.catalog.warming.get()
            || self
                .catalog
                .last_warmup
                .get()
                .is_some_and(|t| t.elapsed() < Duration::from_secs(600))
        {
            return;
        }
        self.catalog.warming.set(true);
        self.catalog.last_warmup.set(Some(Instant::now()));
        let mut seen = HashSet::new();
        let tags: Vec<_> = CHANNELS
            .into_iter()
            .chain(releases.iter().map(|r| text(&r["tag"])))
            .filter(|tag| seen.insert(*tag))
            .take(25)
            .map(str::to_owned)
            .collect();
        let app = self.clone();
        self.spawn(async move {
            for tag in tags {
                if app.current_operation()["status"] == "running" {
                    break;
                }
                let result = app
                    .registry(
                        "getRemoteLayerSizes",
                        json!([app.image_repo,tag,{"os":"linux"}]),
                    )
                    .await;
                if result.is_err_and(|e| code(&e) == "REGISTRY_RATE_LIMIT") {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(150)).await;
            }
            app.catalog.warming.set(false);
        });
    }
}
