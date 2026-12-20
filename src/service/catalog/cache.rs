//! An install waits for a definite answer. Dashboard probes are best effort
//! and keep the last good answer across transient registry failures.
use super::super::{code, now};
use super::{Service, error, fresh, install_tag, instant, iso, text};
use anyhow::{Result, ensure};
use chrono::{SecondsFormat, Utc};
use futures_util::{StreamExt, stream};
use serde_json::{Value, json};

fn visible_channel(tag: &str) -> bool {
    super::is_channel(tag) && tag != "testing"
}

fn reusable(entry: &Value, metadata: bool, now_ms: i64) -> bool {
    match text(&entry["status"]) {
        "installable" => {
            fresh(&entry["checkedAt"], now_ms)
                && (!metadata
                    || instant(&entry["tagUpdatedAt"]).is_some()
                    || fresh(&entry["tagMetadataCheckedAt"], now_ms))
        }
        "not_yet_available" => {
            instant(&entry["recheckAfter"]).is_some_and(|d| d.timestamp_millis() > now_ms)
        }
        _ => false,
    }
}

fn scoped(mut cache: Value, repo: &str) -> Value {
    let cached = cache["imageRepo"].as_str().unwrap_or("agent0ai/agent-zero");
    if cached != repo || !cache["entries"].is_object() {
        cache = json!({"entries":{}});
    }
    cache["imageRepo"] = repo.into();
    cache
}

impl Service {
    async fn probe_release(&self, tag: &str, previous: &Value, metadata: bool) -> Result<Value> {
        let digest = self
            .registry("getRemoteDigest", json!([self.image_repo, tag]))
            .await?;
        if digest["exists"] != true {
            let retry = Utc::now() + chrono::Duration::minutes(15);
            return Ok(json!({
                "status":"not_yet_available","checkedAt":now(),
                "recheckAfter":retry.to_rfc3339_opts(SecondsFormat::Millis,true),
                "digest":null,"contentType":null
            }));
        }
        let mut updated = iso(&previous["tagUpdatedAt"]);
        let mut checked = None;
        if metadata && visible_channel(tag) {
            match self
                .registry("getRemoteTagMetadata", json!([self.image_repo, tag]))
                .await
            {
                Ok(data) if data["exists"] == true => {
                    updated = iso(&data["updatedAt"])
                        .or_else(|| iso(&data["pushedAt"]))
                        .or(updated);
                    checked = Some(now());
                }
                Err(_) => checked = Some(now()),
                _ => {}
            }
        }
        Ok(json!({
            "status":"installable","checkedAt":now(),"recheckAfter":null,
            "digest":digest["digest"],"contentType":digest["contentType"],
            "tagUpdatedAt":updated,"tagMetadataCheckedAt":checked
        }))
    }

    async fn read_installability(&self) -> Result<Value> {
        let cache = self.store("readInstallabilityCache", json!([])).await?;
        Ok(scoped(cache, &self.image_repo))
    }

    // An install and a refresh can overlap. Merge changed tags under a
    // short async lock instead of holding a lock during registry requests.
    async fn merge_installability(&self, changes: Vec<(&str, Value)>) -> Result<Value> {
        let _guard = self.catalog.writes.lock().await;
        let mut cache = self.read_installability().await?;
        for (tag, entry) in changes {
            if instant(&entry["checkedAt"]) >= instant(&cache["entries"][tag]["checkedAt"]) {
                cache["entries"][tag] = entry;
            }
        }
        cache["updatedAt"] = now().into();
        self.store("writeInstallabilityCache", json!([cache]))
            .await?;
        Ok(cache["entries"].take())
    }

    pub(super) async fn availability(
        &self,
        tags: &[&str],
        offline: bool,
        force: bool,
    ) -> Result<Value> {
        let entries = self.read_installability().await?["entries"].take();
        if offline && !force {
            return Ok(entries);
        }
        let now_ms = Utc::now().timestamp_millis();
        let mut changes = Vec::new();
        {
            let stale = tags
                .iter()
                .copied()
                .filter(|tag| force || !reusable(&entries[*tag], visible_channel(tag), now_ms));
            // Bound requests while preserving probe order and the stable
            // digest tie-break order in existing installability files.
            let probes = stream::iter(stale)
                .map(|tag| {
                    let previous = &entries[tag];
                    async move { (tag, self.probe_release(tag, previous, true).await) }
                })
                .buffered(4);
            tokio::pin!(probes);

            while let Some((tag, result)) = probes.next().await {
                match result {
                    Ok(entry) => changes.push((tag, entry)),
                    Err(err) if code(&err) == "REGISTRY_RATE_LIMIT" => break,
                    Err(_) => {}
                }
            }
        }
        if changes.is_empty() {
            return Ok(entries);
        }
        self.merge_installability(changes).await
    }

    pub(in super::super) async fn check_installability(&self, tag: &str) -> Result<()> {
        let tag = install_tag(tag)?;
        let cache = self.read_installability().await?;
        let current = &cache["entries"][tag];
        let available = if reusable(current, false, Utc::now().timestamp_millis()) {
            current["status"] == "installable"
        } else {
            let entry = self.probe_release(tag, current, false).await?;
            let available = entry["status"] == "installable";
            self.merge_installability(vec![(tag, entry)]).await?;
            available
        };
        ensure!(available, error("NOT_YET_AVAILABLE", "Not yet available"));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::code;

    #[test]
    fn missing_channel_dates_are_retried_once_per_day_and_negative_ttl_is_shorter() {
        let now = Utc::now();
        let ms = now.timestamp_millis();
        let mut record = json!({"status":"installable","checkedAt":now});
        assert!(reusable(&record, false, ms));
        assert!(!reusable(&record, true, ms));
        record["tagMetadataCheckedAt"] = json!(now);
        assert!(reusable(&record, true, ms));
        assert!(!reusable(&record, true, ms + 86_400_000));
        let unavailable =
            json!({"status":"not_yet_available","recheckAfter":now+chrono::Duration::minutes(15)});
        assert!(reusable(&unavailable, false, ms + 899_999));
        assert!(!reusable(&unavailable, false, ms + 900_000));
        let legacy = json!({"entries":{"ready":record}});
        assert!(scoped(legacy.clone(), "agent0ai/agent-zero")["entries"]["ready"].is_object());
        assert_eq!(scoped(legacy, "other/image")["entries"], json!({}));
    }

    #[tokio::test]
    async fn concurrent_cache_writes_retain_newer_and_unrelated_records() {
        let dir = tempfile::tempdir().unwrap();
        let service = Service::fixture(dir.path());
        let installed = json!({"status":"installable","checkedAt":now()});
        let old = json!({"status":"not_yet_available","checkedAt":"2000-01-01T00:00:00Z"});
        let unavailable = json!({"status":"not_yet_available","checkedAt":now(),"recheckAfter":Utc::now()+chrono::Duration::minutes(15)});
        let (a, b) = tokio::join!(
            service.merge_installability(vec![("ready", installed.clone())]),
            service.merge_installability(vec![("ready", old), ("v3", unavailable)])
        );
        a.unwrap();
        b.unwrap();
        let entries = service.availability(&[], true, false).await.unwrap();
        assert_eq!(entries["ready"], installed);
        assert_eq!(entries["v3"]["status"], "not_yet_available");
        assert!(service.check_installability("ready").await.is_ok());
        assert_eq!(
            code(&service.check_installability("v3").await.unwrap_err()),
            "NOT_YET_AVAILABLE"
        );
    }
}
