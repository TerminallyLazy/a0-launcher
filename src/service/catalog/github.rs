//! Stable Agent Zero releases have their own cache. Launcher executable and
//! content update metadata never enters this catalog.
use super::super::{now, read_bounded};
use super::{Service, array, error, fresh, instant, is_release, release_version, text};
use anyhow::{Result, ensure};
use chrono::Utc;
use reqwest::{Client, Url, header};
use serde_json::{Value, json};
use std::{collections::HashSet, time::Duration};

fn normalize(release: &Value) -> Option<Value> {
    let tag = text(&release["tag_name"]).trim();
    if release["draft"] == true || release["prerelease"] == true || !is_release(tag) {
        return None;
    }
    Some(json!({
        "tag":tag,"publishedAt":release["published_at"].as_str(),"isPrerelease":false,
        "releaseUrl":release["html_url"].as_str()
    }))
}

fn next_page(current: &Url, link: &str) -> Result<Option<Url>> {
    for item in link.split(',') {
        let Some((url, params)) = item.split_once('>') else {
            continue;
        };
        if !params
            .split(';')
            .any(|s| matches!(s.trim(), "rel=\"next\"" | "rel=next"))
        {
            continue;
        }
        let next = current.join(url.trim().trim_start_matches('<'))?;
        // GitHub may canonicalize /repos/name/repo to /repositories/<id>.
        let numeric = next
            .path()
            .strip_prefix("/repositories/")
            .and_then(|s| s.strip_suffix("/releases"))
            .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()));
        ensure!(
            next.origin() == current.origin()
                && next.username().is_empty()
                && next.password().is_none()
                && next.fragment().is_none()
                && (next.path() == current.path() || numeric)
        );
        return Ok(Some(next));
    }
    Ok(None)
}

async fn fetch(first: &str) -> Result<Vec<Value>> {
    let client = Client::builder()
        .user_agent("A0-Launcher")
        .timeout(Duration::from_secs(15))
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let mut page = Some(Url::parse(first)?);
    let mut seen = HashSet::new();
    let mut releases = Vec::new();
    while let Some(url) = page {
        ensure!(seen.len() < 51 && seen.insert(url.clone()));
        let response = client
            .get(url.clone())
            .header(header::ACCEPT, "application/vnd.github.v3+json")
            .send()
            .await?;
        ensure!(response.status().is_success());
        let link = response
            .headers()
            .get(header::LINK)
            .map(|v| v.to_str())
            .transpose()?
            .unwrap_or("");
        page = next_page(&url, link)?;
        let items: Vec<Value> =
            serde_json::from_slice(&read_bounded(response, 16 * 1024 * 1024).await?)?;
        ensure!(items.len() <= 100);
        releases.extend(items.iter().filter_map(normalize));
    }
    releases.sort_by_cached_key(|r| {
        std::cmp::Reverse((release_version(text(&r["tag"])), instant(&r["publishedAt"])))
    });
    Ok(releases)
}

impl Service {
    pub(super) async fn official_releases(&self, force: bool) -> Value {
        let url = format!(
            "https://api.github.com/repos/{}/releases?per_page=100&page=1",
            self.github_repo
        );
        self.load_releases(&url, force).await
    }

    async fn load_releases(&self, url: &str, force: bool) -> Value {
        let _guard = self.catalog.releases.lock().await;
        let cached = self
            .store("readReleasesCache", json!([]))
            .await
            .unwrap_or_default();
        let usable = cached["githubRepo"] == self.github_repo
            && cached["releases"].is_array()
            && !text(&cached["fetchedAt"]).is_empty();
        let hit = usable && !force && fresh(&cached["fetchedAt"], Utc::now().timestamp_millis());
        if !hit
            && !self.smoke
            && let Ok(releases) = fetch(url).await
        {
            let stamp = now();
            let cache =
                json!({"githubRepo":self.github_repo,"fetchedAt":stamp,"releases":releases});
            // A read-only cache should not discard a successful network fetch.
            let _ = self.store("writeReleasesCache", json!([cache])).await;
            return json!({"releases":releases,"offline":false,"lastSyncedAt":stamp});
        }
        if usable {
            return json!({"releases":cached["releases"],"offline":!hit,"lastSyncedAt":cached["fetchedAt"]});
        }
        json!({"releases":[],"offline":true,"lastSyncedAt":null})
    }

    pub(in super::super) async fn latest_official_release(&self) -> Result<String> {
        let data = self.official_releases(false).await;
        array(&data["releases"])
            .iter()
            .map(|r| text(&r["tag"]).trim())
            .find(|tag| is_release(tag))
            .map(str::to_owned)
            .ok_or_else(|| error("NO_RELEASES", "No official releases available"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    #[tokio::test]
    async fn pagination_filters_drafts_sorts_versions_and_falls_back_only_for_the_same_repo() {
        let dir = tempfile::tempdir().unwrap();
        let app = Service::fixture(dir.path());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let root = format!("http://{}", listener.local_addr().unwrap());
        let page = format!("{root}/repos/team/project/releases?page=1");
        let server = tokio::spawn(async move {
            for (link, items) in [
                (
                    format!("Link: <{root}/repositories/4242/releases?page=2>; rel=\"next\"\r\n"),
                    json!([
                        {"tag_name":"v2.0","published_at":"2026-03-01T00:00:00Z"},
                        {"tag_name":"v4.0","draft":true},{"tag_name":"v5.0","prerelease":true}
                    ]),
                ),
                (
                    String::new(),
                    json!([
                        {"tag_name":"v2.0.0","published_at":"2026-04-01T00:00:00Z"},
                        {"tag_name":"v2.10"},{"tag_name":"v2.9.1"},{"tag_name":"v3"}
                    ]),
                ),
            ] {
                let (mut socket, _) =
                    tokio::time::timeout(Duration::from_secs(5), listener.accept())
                        .await
                        .unwrap()
                        .unwrap();
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    assert!(
                        request.len() < 8192 && socket.read_buf(&mut request).await.unwrap() > 0
                    );
                }
                let body = items.to_string();
                socket.write_all(format!("HTTP/1.1 200 OK\r\nConnection: close\r\n{link}Content-Length: {}\r\n\r\n{body}",body.len()).as_bytes()).await.unwrap();
            }
        });
        let live = app.load_releases(&page, false).await;
        server.await.unwrap();
        assert_eq!(live["offline"], false);
        let tags: Vec<_> = array(&live["releases"])
            .iter()
            .map(|r| text(&r["tag"]))
            .collect();
        assert_eq!(tags, ["v2.10", "v2.9.1", "v2.0.0", "v2.0"]);
        assert_eq!(app.load_releases("unreachable", false).await, live);
        let offline = app.load_releases("unreachable", true).await;
        assert_eq!(offline["offline"], true);
        assert_eq!(offline["releases"], live["releases"]);
        app.store(
            "writeReleasesCache",
            json!([{"githubRepo":"other/repo","fetchedAt":now(),"releases":live["releases"]}]),
        )
        .await
        .unwrap();
        let empty = app.load_releases("unreachable", false).await;
        assert_eq!(
            empty,
            json!({"offline":true,"releases":[],"lastSyncedAt":null})
        );
    }

    #[test]
    fn pagination_rejects_foreign_origins_and_unrelated_api_methods() {
        let source = Url::parse("https://api.github.com/repos/team/project/releases").unwrap();
        for link in [
            "<https://elsewhere.test/repos/team/project/releases>; rel=\"next\"",
            "</repos/team/project/issues>; rel=next",
        ] {
            assert!(next_page(&source, link).is_err());
        }
    }
}
