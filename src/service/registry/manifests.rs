use super::{
    Access, Cached, MAX_METADATA, Registry, Scope, body, error, failure, rate_limit, status, text,
    unsigned, valid_reference, value,
};
use anyhow::{Result, ensure};
use chrono::{DateTime, SecondsFormat};
use reqwest::{Method, Url, header};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

const MANIFEST_ACCEPT: &str = concat!(
    "application/vnd.docker.distribution.manifest.v2+json, ",
    "application/vnd.docker.distribution.manifest.list.v2+json, ",
    "application/vnd.oci.image.manifest.v1+json, ",
    "application/vnd.oci.image.index.v1+json"
);
const LEAF_ACCEPT: &str = concat!(
    "application/vnd.docker.distribution.manifest.v2+json, ",
    "application/vnd.oci.image.manifest.v1+json"
);
const LAYER_TTL: Duration = Duration::from_secs(30 * 60);

#[derive(Hash, PartialEq, Eq)]
pub(super) struct LayerKey {
    scope: Scope,
    tag: String,
    platform: Platform,
}
#[derive(Hash, PartialEq, Eq)]
pub(super) struct Platform {
    os: String,
    arch: String,
    variant: String,
}
impl Platform {
    pub(super) fn from_value(options: &Value) -> Self {
        let os = match text(&options["os"]).trim() {
            "" => "linux",
            s => s,
        };
        let arch = match text(&options["arch"]).trim() {
            "" => std::env::consts::ARCH,
            s => s,
        };
        let arch = match arch {
            "x64" | "x86_64" => "amd64",
            "aarch64" => "arm64",
            s => s,
        };
        Self {
            os: os.into(),
            arch: arch.into(),
            variant: text(&options["variant"]).trim().into(),
        }
    }

    fn select<'a>(&self, index: &'a Value) -> Option<&'a str> {
        index["manifests"]
            .as_array()?
            .iter()
            .filter(|item| valid_reference(text(&item["digest"])))
            .min_by_key(|item| {
                let p = &item["platform"];
                if p["os"] != self.os {
                    2
                } else if p["architecture"] != self.arch
                    || (!self.variant.is_empty() && p["variant"] != self.variant)
                {
                    1
                } else {
                    0
                }
            })
            .and_then(|item| item["digest"].as_str())
    }
}

fn iso(input: &Value) -> Option<String> {
    DateTime::parse_from_rfc3339(text(input))
        .ok()
        .map(|t| t.to_utc().to_rfc3339_opts(SecondsFormat::Millis, true))
}

fn manifest_url(endpoint: &str, repo: &str, tag: &str) -> Result<Url> {
    let mut url = Url::parse(&format!("{endpoint}/v2/{repo}/manifests/"))?;
    url.path_segments_mut()
        .map_err(|_| failure())?
        .pop_if_empty()
        .push(tag);
    Ok(url)
}

fn totals(manifest: &Value) -> Result<(Value, u64)> {
    let mut layers = json!({});
    let mut total = 0u64;
    if let Some(items) = manifest["layers"].as_array() {
        ensure!(items.len() <= 4096, failure());
        for layer in items {
            let Some(digest) = text(&layer["digest"]).strip_prefix("sha256:") else {
                continue;
            };
            let Some(size) = unsigned(&layer["size"]).filter(|n| *n > 0) else {
                continue;
            };
            if digest.len() < 12 || !digest.bytes().all(|b| b.is_ascii_hexdigit()) {
                continue;
            }
            layers[&digest[..12].to_ascii_lowercase()] = json!(size);
            total = total.checked_add(size).ok_or_else(failure)?;
        }
    }
    Ok((layers, total))
}

impl Registry {
    pub(super) async fn metadata(&self, repo: &str, tag: &str) -> Result<Value> {
        // The public tag API includes timestamps absent from the Registry API.
        let response = self
            .client()?
            .get(format!("{}/{repo}/tags/{tag}", self.hub))
            .header(header::ACCEPT, "application/json")
            .send()
            .await
            .map_err(|_| failure())?;
        status(&response, false, true)?;
        let limits = rate_limit(response.headers());
        let exists = response.status() != 404;
        let data = if exists {
            body(response, MAX_METADATA).await?
        } else {
            Value::Null
        };
        let updated = iso(&data["last_updated"]);
        let pushed = iso(&data["tag_last_pushed"]);
        let digest = data["digest"]
            .as_str()
            .filter(|v| !v.is_empty() && v.len() <= 256);
        Ok(json!({
            "exists":exists,
            "updatedAt":updated.as_ref().or(pushed.as_ref()),
            "pushedAt":pushed.as_ref().or(updated.as_ref()),
            "sizeBytes":unsigned(&data["full_size"]),
            "digest":digest,"rateLimit":limits
        }))
    }

    pub(super) async fn digest(&self, access: &Access, tag: &str) -> Result<Value> {
        let url = manifest_url(&self.registry, &access.scope.repo, tag)?;
        let (response, limits) = self
            .request(access, Method::HEAD, &url, MANIFEST_ACCEPT)
            .await?;
        if response.status() == 404 {
            return Ok(json!({"exists":false,"digest":null,"contentType":null,"rateLimit":limits}));
        }
        let digest = value(response.headers(), "docker-content-digest");
        ensure!(
            !digest.is_null(),
            error(
                "REGISTRY_NO_DIGEST",
                "Docker Hub did not provide the image digest."
            )
        );
        Ok(
            json!({"exists":true,"digest":digest,"contentType":value(response.headers(),"content-type"),"rateLimit":limits}),
        )
    }

    async fn manifest(
        &self,
        access: &Access,
        reference: &str,
        accept: &str,
    ) -> Result<(Value, Value)> {
        let url = manifest_url(&self.registry, &access.scope.repo, reference)?;
        let (response, rate) = self.request(access, Method::GET, &url, accept).await?;
        if response.status() == 404 {
            return Ok((
                Value::Null,
                json!({"exists":false,"digest":null,"contentType":null,"rateLimit":rate}),
            ));
        }
        let fields = json!({"exists":true,"digest":value(response.headers(),"docker-content-digest"),
            "contentType":value(response.headers(),"content-type"),"rateLimit":rate});
        Ok((body(response, MAX_METADATA).await?, fields))
    }

    pub(super) async fn layers(
        &self,
        access: &Access,
        tag: &str,
        platform: Platform,
    ) -> Result<Value> {
        let key = LayerKey {
            scope: access.scope.clone(),
            tag: tag.into(),
            platform,
        };
        let now = Instant::now();
        if let Some(cached) = self.layers.borrow().get(&key).filter(|v| v.expires > now) {
            return Ok(cached.value.clone());
        }
        let (mut manifest, mut result) = self.manifest(access, tag, MANIFEST_ACCEPT).await?;
        if let Some(reference) = key.platform.select(&manifest) {
            let (leaf, headers) = self.manifest(access, reference, LEAF_ACCEPT).await?;
            if !leaf.is_null() {
                manifest = leaf;
                for field in ["contentType", "digest", "rateLimit"] {
                    if !headers[field].is_null() {
                        result[field] = headers[field].clone();
                    }
                }
            }
        }
        let (layers, total) = totals(&manifest)?;
        result["layersById"] = layers;
        result["totalBytes"] = total.into();
        let mut cache = self.layers.borrow_mut();
        cache.retain(|_, entry| entry.expires > now);
        if cache.len() >= 128 {
            cache.clear();
        }
        cache.insert(
            key,
            Cached {
                value: result.clone(),
                expires: now + LAYER_TTL,
            },
        );
        Ok(result)
    }
}
