//! Only this bounded projection of Git metadata can leave the network probe.
use super::{Engine, Service, Value, json, text};
use crate::service::catalog;
use futures_util::{StreamExt, stream};

fn clean(value: &Value, limit: usize) -> String {
    text(value)
        .trim()
        .chars()
        .filter(|ch| !ch.is_ascii_control())
        .take(limit)
        .collect()
}

fn branch(value: &str) -> Option<&str> {
    let name = value.trim();
    if matches!(name, "" | "HEAD")
        || name.encode_utf16().count() > 120
        || name.chars().any(|ch| ch <= ' ' || ch == '\u{7f}')
        || name.starts_with('/')
        || name.ends_with('/')
        || ["//", "..", "@{", "\\"].iter().any(|s| name.contains(s))
    {
        return None;
    }
    Some(name)
}

fn git_head(raw: &str) -> Option<&str> {
    let name = raw.trim().strip_prefix("ref:")?;
    if !name.starts_with(char::is_whitespace) {
        return None;
    }
    branch(name.trim_start().strip_prefix("refs/heads/")?)
}

pub(super) fn normalize(raw: &Value) -> Option<Value> {
    let branch = branch(text(&raw["branch"]));
    let hash = text(&raw["commit"]).trim();
    let commit = ((7..=64).contains(&hash.len()) && hash.bytes().all(|c| c.is_ascii_hexdigit()))
        .then(|| hash.to_ascii_lowercase());
    let short = commit.as_deref().map(|s| &s[..s.len().min(12)]);
    let tag = text(&raw["tag"]).trim();
    let tag = catalog::is_release(tag).then_some(tag);
    let version = clean(&raw["version"], 80);
    let describe = clean(&raw["describe"], 160);
    if branch.is_none() && commit.is_none() && tag.is_none() && version.is_empty() {
        return None;
    }
    Some(
        json!({"type":"health","branch":branch,"tag":tag,"commit":commit,"shortCommit":short,
        "version":(!version.is_empty()).then_some(&version),"describe":(!describe.is_empty()).then_some(&describe)}),
    )
}

pub(super) fn from_response(body: &Value) -> Option<Value> {
    let git = &body["gitinfo"];
    if !git.is_object() {
        return None;
    }
    let version = clean(&git["version"], 80);
    let version = match version.as_bytes() {
        [b'A'..=b'Z', ..] if version[1..].starts_with(char::is_whitespace) => {
            version[1..].trim_start()
        }
        _ => version.as_str(),
    };
    normalize(
        &json!({"branch":git["branch"],"commit":git["commit_hash"],"tag":git["short_tag"],
        "version":version,"describe":git["tag"]}),
    )
}

pub(super) fn apply(row: &mut Value, source: &Value) {
    row["runtimeSource"] = source.clone();
    for (key, property) in [
        ("tag", "runtimeTag"),
        ("version", "runtimeVersion"),
        ("branch", "runtimeBranch"),
        ("commit", "runtimeCommit"),
        ("shortCommit", "runtimeShortCommit"),
    ] {
        row[property] = source[key].clone();
    }
}

impl Service {
    pub(in crate::service) async fn enrich_git(&self, engine: &Engine, containers: &mut Value) {
        let Some(rows) = containers.as_array_mut() else {
            return;
        };
        let candidates: Vec<_> = rows
            .iter()
            .enumerate()
            .filter_map(|(i, row)| {
                let id = text(&row["containerId"]);
                let cached = self
                    .health
                    .entries
                    .borrow()
                    .get(&format!("local:{id}"))
                    .is_some_and(|e| e.source.is_some());
                (!cached
                    && !id.is_empty()
                    && text(&row["runtimeBranch"]).is_empty()
                    && text(&row["runtimeSource"]["branch"]).is_empty())
                .then(|| (i, id.to_owned()))
            })
            .collect();
        let mut pending = stream::iter(candidates.into_iter().map(|(i, id)| async move {
            // A branch badge is optional. Archive streaming itself has no
            // deadline because backups may be arbitrarily large.
            let result = tokio::time::timeout(
                super::TIMEOUT,
                engine.call(
                    "readContainerTextFile",
                    json!([id,"/a0/.git/HEAD",{"maxBytes":256}]),
                ),
            )
            .await;
            (i, result)
        }))
        .buffer_unordered(8);
        while let Some((i, result)) = pending.next().await {
            if let Ok(Ok(data)) = result
                && let Some(name) = git_head(text(&data))
            {
                rows[i]["runtimeBranch"] = name.into();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn accepts_refs_and_only_projects_normalized_health_fields() {
        assert_eq!(
            git_head("ref: refs/heads/feature/alpha\n"),
            Some("feature/alpha")
        );
        for bad in [
            "HEAD",
            "deadbeef",
            "ref: refs/heads/a..b",
            "ref: refs/heads/a/b\nbad",
            "ref: refs/heads/x@{y",
            "ref: refs/heads/a b",
        ] {
            assert_eq!(git_head(bad), None);
        }
        let src=from_response(&json!({"gitinfo":{"branch":"ready","commit_hash":"F123456789AF09",
            "short_tag":"v2.4","tag":"v2.4-18-gf1234567","version":"R v2.4+18","hostToken":"private"}})).unwrap();
        assert_eq!(
            src,
            json!({"type":"health","tag":"v2.4","branch":"ready","commit":"f123456789af09","shortCommit":"f123456789af",
            "describe":"v2.4-18-gf1234567","version":"v2.4+18"})
        );
        assert!(from_response(&json!({"gitinfo":{"branch":"HEAD","commit_hash":"abcdef","short_tag":"latest","tag":"foo"}})).is_none());
    }
}
