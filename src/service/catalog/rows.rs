//! Release identity belongs to the image that created an Instance. A fresh
//! pull can move a channel while an older stopped Instance is still present.
use super::{
    CHANNELS, Inventory, LOCAL, array, is_channel, is_release, iso, release_version, text,
};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

fn image_tag(container: &Value) -> &str {
    for value in [
        &container["versionTag"],
        &container["labels"]["a0.launcher.versionTag"],
        &container["tag"],
    ] {
        let tag = text(value).trim();
        if !tag.is_empty() {
            return tag;
        }
    }
    text(&container["imageRef"])
        .rsplit_once(':')
        .filter(|(_, tag)| !tag.contains('/'))
        .map_or("", |(_, tag)| tag.trim())
}

fn local_digest(image: &Value) -> &str {
    array(&image["repoDigests"])
        .iter()
        .find_map(|value| {
            let (_, raw) = text(value).split_once('@')?;
            let digest = raw.trim();
            (digest.starts_with("sha256:") && digest.len() > 15).then_some(digest)
        })
        .unwrap_or("")
}
fn shorten(digest: &str) -> String {
    let raw = digest.trim();
    let raw = if raw.len() > 15 {
        raw.strip_prefix("sha256:").unwrap_or(raw)
    } else {
        raw
    };
    raw.chars().take(12).collect()
}
fn label(tag: &str) -> &str {
    tag.strip_prefix('v').unwrap_or(tag)
}

#[derive(Default)]
struct Digests<'a> {
    first: HashMap<&'a str, &'a str>,
    release: HashMap<&'a str, &'a str>,
}
impl<'a> Digests<'a> {
    fn from_cache(entries: &'a Value) -> Self {
        let mut index = Self::default();
        if let Some(map) = entries.as_object() {
            for (tag, item) in map {
                let digest = text(&item["digest"]);
                if digest.is_empty() || item["status"] != "installable" {
                    continue;
                }
                index.first.entry(digest).or_insert(tag);
                if is_release(tag) {
                    index.release.entry(digest).or_insert(tag);
                }
            }
        }
        index
    }

    fn local_hint(&self, digest: &str, latest: &str) -> Option<String> {
        match *self.first.get(digest)? {
            tag if is_release(tag) => Some(format!("Matches published version {}", label(tag))),
            "latest" if !latest.is_empty() => {
                Some(format!("Matches latest release {}", label(latest)))
            }
            "testing" => Some("Matches published preview".into()),
            _ => None,
        }
    }
}

impl Inventory<'_> {
    fn local_image(&self, tag: &str) -> &Value {
        self.local.get(tag).copied().unwrap_or(&Value::Null)
    }

    fn channel_matches<'a>(&'a self, digests: &Digests<'a>) -> HashMap<&'static str, &'a str> {
        let latest = self.latest();
        CHANNELS
            .into_iter()
            .filter_map(|tag| {
                let image = self.local_image(tag);
                let digest = local_digest(image);
                if let Some(&matched) = digests.release.get(digest) {
                    return Some((tag, matched));
                }
                // Never guess the version when the local digest is known but
                // cannot be connected to a published release.
                (tag == "latest"
                    && !latest.is_empty()
                    && digest.is_empty()
                    && (!image.is_null() || self.local.contains_key(latest)))
                .then_some((tag, latest))
            })
            .collect()
    }

    fn match_containers(&self, containers: &mut Value, matches: &HashMap<&str, &str>) {
        let Some(items) = containers.as_array_mut() else {
            return;
        };
        let mut by_image = HashMap::new();
        for &tag in &self.local_order {
            let image = self.local_image(tag);
            let id = text(&image["imageId"]).trim();
            if !id.is_empty()
                && let Some(version) = release_version(tag)
            {
                let current = by_image.entry(id).or_insert_with(|| (version.clone(), tag));
                if version > current.0 {
                    *current = (version, tag);
                }
            }
        }
        for container in items {
            let tag = image_tag(container);
            if !is_channel(tag) {
                continue;
            }
            let id = text(&container["imageId"]).trim();
            let current_id = text(&self.local_image(tag)["imageId"]).trim();
            let matched = if let Some((_, exact)) = by_image.get(id) {
                Some(*exact)
            } else if id.is_empty() || current_id.is_empty() || id == current_id {
                matches.get(tag).copied()
            } else {
                None
            };
            if let Some(tag) = matched {
                container["matchedReleaseTag"] = tag.into();
            }
        }
    }

    fn local_builds(&self) -> Vec<&str> {
        let official: HashSet<_> = self.releases.iter().map(|r| text(&r["tag"])).collect();
        let mut tags: Vec<_> = self
            .local
            .keys()
            .copied()
            .filter(|tag| !is_channel(tag) && !official.contains(tag))
            .collect();
        tags.sort_by_cached_key(|tag| {
            (
                LOCAL
                    .iter()
                    .position(|value| tag == value)
                    .unwrap_or(LOCAL.len()),
                // Match the existing order for Docker's ASCII alphabet.
                // Underscores sort before hyphens and periods, then digits.
                tag.to_ascii_lowercase().replace('_', ","),
                std::cmp::Reverse(*tag),
            )
        });
        tags
    }

    fn base_row(&self, tag: &str, entry: &Value, operation: &Value, local: bool) -> Value {
        let image = self.local_image(tag);
        let active = tag == self.active_tag;
        let channel = is_channel(tag);
        let display = if local {
            tag
        } else if tag == "testing" {
            "Testing"
        } else if channel {
            tag
        } else {
            label(tag)
        };
        let availability = if operation["status"] == "running" && operation["targetTag"] == tag {
            "installing"
        } else if !local && !channel && active && tag != self.latest() {
            "update_available"
        } else if image.is_null() {
            "available"
        } else {
            "installed"
        };
        let status = match text(&entry["status"]) {
            value @ ("installable" | "not_yet_available") => value,
            _ => "unknown",
        };
        let installable = !local || LOCAL.contains(&tag);
        let digest = local_digest(image);
        let published = text(&entry["digest"]);
        let comparable = !digest.is_empty() && !published.is_empty();
        let compared = !local || (installable && status == "installable" && comparable);
        let differs = comparable && digest != published && compared;
        let hint = if differs && channel {
            let name = if tag == "testing" { "preview" } else { tag };
            Some(format!("Differs from published {name}"))
        } else if differs {
            Some("Differs from published version".into())
        } else if local && compared {
            Some("Matches published version".into())
        } else {
            None
        };
        json!({
            "id":tag,"displayVersion":display,
            "category":if local{"local_build"}else{"official_release"},
            "availability":availability,"installability":installable.then_some(status),
            "matchHint":hint,
            "digestHint":differs.then(||format!("Published: {} / Local: {}",shorten(published),shorten(digest))),
            "differsFromPublished":compared.then_some(differs),"isActive":active,
            "activeState":active.then_some(&self.active_state),"publishedAt":null,"updatedAt":null,
            "sizeBytes":image["sizeBytes"].as_u64().filter(|n|*n>0)
        })
    }

    pub(super) fn versions(
        &self,
        entries: &Value,
        containers: &mut Value,
        operation: &Value,
    ) -> Vec<Value> {
        let digests = Digests::from_cache(entries);
        let matched = self.channel_matches(&digests);
        self.match_containers(containers, &matched);
        let mut versions = Vec::new();
        let latest = self.latest();
        for tag in CHANNELS {
            let info = &entries[tag];
            let mut row = self.base_row(tag, info, operation, false);
            let published = text(&info["digest"]);
            let resolved = matched.get(tag).copied().unwrap_or("");
            let published_tag = digests.release.get(published).copied().unwrap_or(
                if tag == "latest" && !published.is_empty() {
                    latest
                } else {
                    ""
                },
            );
            row["matchedReleaseTag"] = resolved.into();
            row["publishedReleaseTag"] = published_tag.into();
            row["updatedAt"] = json!(iso(&info["tagUpdatedAt"]));
            if tag == "testing" {
                row["channelBadges"] = json!(["testing"]);
            }
            if row["matchHint"].is_null() {
                if !resolved.is_empty() && !local_digest(self.local_image(tag)).is_empty() {
                    let description = if tag == "latest" {
                        "latest release"
                    } else {
                        "published version"
                    };
                    row["matchHint"] = format!("Matches {description} {}", label(resolved)).into();
                } else if tag == "latest" && !latest.is_empty() {
                    row["matchHint"] = format!("Tracks latest release {}", label(latest)).into();
                }
            }
            versions.push(row);
        }
        for release in &self.releases {
            let tag = text(&release["tag"]);
            let mut row = self.base_row(tag, &entries[tag], operation, false);
            if latest == tag {
                row["channelBadges"] = json!(["latest"]);
            }
            row["publishedAt"] = release["publishedAt"].clone();
            versions.push(row);
        }
        for tag in self.local_builds() {
            let mut row = self.base_row(tag, &entries[tag], operation, true);
            if row["matchHint"].is_null() {
                row["matchHint"] =
                    json!(digests.local_hint(local_digest(self.local_image(tag)), latest));
            }
            versions.push(row);
        }
        versions
    }
}
