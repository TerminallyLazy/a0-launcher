//! Stream Docker's progress records. Download totals describe compressed
//! content. Extraction uses Docker's separate, usually larger, expanded size.

use super::{
    Engine, error, image_parts, invalid, now, text,
    transport::{api_error, send},
};
use anyhow::Result;
use base64::{Engine as _, engine::general_purpose::URL_SAFE};
use futures_util::{StreamExt, TryStreamExt};
use reqwest::{Method, header::HeaderValue};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    io,
    sync::{Arc, Mutex},
};
use tokio_util::{
    codec::{FramedRead, LinesCodec},
    io::StreamReader,
    sync::CancellationToken,
};

#[derive(Default)]
struct Phase {
    current: u64,
    total: u64,
    done: bool,
}

impl Phase {
    fn update(&mut self, current: Option<u64>, total: Option<u64>) {
        self.total = self.total.max(total.unwrap_or(0));
        self.current = self.current.max(current.unwrap_or(0));
    }
}

#[derive(Default)]
struct Layer {
    download: Phase,
    extract: Phase,
}

fn layer_id(id: &str) -> Option<&str> {
    let id = id.strip_prefix("sha256:").unwrap_or(id);
    (id.len() >= 12 && id.bytes().all(|c| c.is_ascii_hexdigit())).then(|| &id[..12])
}

#[derive(Default)]
struct Progress {
    layers: BTreeMap<String, Layer>,
    compressed_total: u64,
    last_download: u64,
}

impl Progress {
    fn new(manifest: &Value) -> Self {
        let mut progress = Self::default();
        if let Some(layers) = manifest["layersById"].as_object() {
            for (id, size) in layers {
                if let (Some(id), Some(size)) = (layer_id(id), size.as_u64().filter(|s| *s > 0)) {
                    let layer = progress.layers.entry(id.to_ascii_lowercase()).or_default();
                    layer.download.total = size;
                    layer.extract.total = size;
                }
            }
            progress.compressed_total = manifest["totalBytes"].as_u64().unwrap_or(0);
        }
        progress
    }

    fn totals(&self, extract: bool) -> (Option<u64>, usize) {
        let mut bytes = 0_u128;
        let mut total = 0_u128;
        let mut complete = 0_usize;
        for layer in self.layers.values() {
            let phase = if extract {
                &layer.extract
            } else {
                &layer.download
            };
            if phase.done {
                complete += 1;
                // Cache hits can have no declared size.
                bytes += u128::from(phase.total.max(1));
                total += u128::from(phase.total.max(1));
            } else {
                bytes += u128::from(phase.current.min(phase.total));
                total += u128::from(phase.total);
            }
        }
        if !extract {
            total = total.max(u128::from(self.compressed_total));
        }
        let ceiling = if complete == self.layers.len() {
            100
        } else {
            99
        };
        let percent = (total > 0).then(|| ((bytes * 100 + total / 2) / total).min(ceiling) as u64);
        (percent, complete)
    }

    fn event(&mut self, op_id: &str, image: &str, event: &Value) -> Result<Value> {
        if !event["error"].is_null() || !event["errorDetail"].is_null() {
            let message = format!(
                "{} {}",
                text(&event["error"]),
                text(&event["errorDetail"]["message"])
            );
            return Err(api_error(500, &message));
        }
        let status = event["status"]
            .as_str()
            .map(|s| s.chars().take(512).collect::<String>());
        let phase = status.as_deref().unwrap_or("").to_ascii_lowercase();
        let id = layer_id(text(&event["id"])).map(str::to_ascii_lowercase);
        let current = event["progressDetail"]["current"].as_u64();
        let total = event["progressDetail"]["total"].as_u64();
        let layer_progress = current
            .zip(total)
            .filter(|(_, t)| *t > 0)
            .map(|(n, t)| ((u128::from(n) * 100) / u128::from(t)).min(100) as u64);
        if let Some(id) = id.as_ref() {
            if self.layers.len() >= 4096 && !self.layers.contains_key(id) {
                return Err(error("OUTPUT_TOO_LARGE", "Image has too many layers."));
            }
            let layer = self.layers.entry(id.clone()).or_default();
            if phase.contains("already exists") || phase.contains("pull complete") {
                layer.download.done = true;
                layer.extract.done = true;
            } else if phase.contains("download complete") {
                layer.download.done = true;
            } else if phase.contains("downloading") {
                layer.download.update(current, total);
                if layer.extract.total == 0 {
                    layer.extract.total = layer.download.total;
                }
            } else if phase.contains("extracting") {
                layer.extract.update(current, total);
            }
        }
        let (download, download_done) = self.totals(false);
        let (extract, extract_done) = self.totals(true);
        let download = download.map(|n| {
            self.last_download = self.last_download.max(n);
            self.last_download
        });
        Ok(json!({
            "opId":op_id,"imageRef":image,"status":status,"id":id,
            "current":current,"total":total,"layerProgress":layer_progress,
            "downloadProgress":download,"extractProgress":extract,
            "downloadLayersTotal":self.layers.len(),"downloadLayersDone":download_done,
            "extractLayersTotal":self.layers.len(),"extractLayersDone":extract_done,
            "rawStatus":status,"pullingLayer":id.is_some() && phase.contains("pulling fs layer")
        }))
    }
}

struct Pending {
    token: CancellationToken,
    state: Value,
}

#[derive(Default, Clone)]
pub(super) struct Pulls(Arc<Mutex<BTreeMap<String, Pending>>>);

impl Pulls {
    pub(super) fn snapshot(&self) -> Value {
        Value::Array(
            self.0
                .lock()
                .unwrap()
                .values()
                .map(|p| p.state.clone())
                .collect(),
        )
    }
    pub(super) fn cancel(&self, id: &str) -> bool {
        if let Some(pending) = self.0.lock().unwrap().remove(id) {
            pending.token.cancel();
            return true;
        }
        false
    }
}

// Unregister on every path, including when the calling operation drops its
// future while the daemon is still bringing up its HTTP stream.
struct Active<'a> {
    pulls: &'a Pulls,
    id: &'a str,
}

impl Drop for Active<'_> {
    fn drop(&mut self) {
        self.pulls.0.lock().unwrap().remove(self.id);
    }
}

impl Engine {
    pub async fn pull(
        &self,
        image: &str,
        options: &Value,
        cancellation: CancellationToken,
        mut on_progress: impl FnMut(Value),
    ) -> Result<Value> {
        let image = image.trim();
        if image.is_empty() {
            return Err(invalid("Image reference required."));
        }
        let op_id = format!("pull_{}", uuid::Uuid::new_v4().simple());
        let token = cancellation.child_token();
        let state = json!({"opId":op_id,"imageRef":image,"status":"running","progress":null,
            "message":null,"canCancel":true,"startedAt":now()});
        self.pulls.0.lock().unwrap().insert(
            op_id.clone(),
            Pending {
                token: token.clone(),
                state,
            },
        );
        let _active = Active {
            pulls: &self.pulls,
            id: &op_id,
        };
        let download = async {
            let (repo, tag) = image.split_once('@').unwrap_or_else(|| image_parts(image));
            let tag = if tag.is_empty() { "latest" } else { tag };
            let mut request = self
                .request(Method::POST, &["images", "create"])?
                .query(&[("fromImage", repo), ("tag", tag)]);
            if options["authconfig"].is_object() {
                let auth = URL_SAFE.encode(serde_json::to_vec(&options["authconfig"])?);
                let mut header = HeaderValue::from_str(&auth)?;
                header.set_sensitive(true);
                request = request.header("X-Registry-Auth", header);
            }
            let stream = send(request)
                .await?
                .bytes_stream()
                .map_err(|_| io::Error::other("Docker download interrupted."));
            let mut records = FramedRead::new(
                StreamReader::new(stream),
                LinesCodec::new_with_max_length(1 << 20),
            );
            let mut progress = Progress::new(&options["manifest"]);
            let mut received = false;
            while let Some(record) = records.next().await {
                let line =
                    record.map_err(|_| error("DOCKER_ERROR", "Docker download interrupted."))?;
                if line.trim().is_empty() {
                    continue;
                }
                let raw: Value = serde_json::from_str(&line)
                    .map_err(|_| error("DOCKER_ERROR", "Invalid image progress data."))?;
                let event = progress.event(&op_id, image, &raw)?;
                received = true;
                if let Some(p) = self.pulls.0.lock().unwrap().get_mut(&op_id) {
                    p.state["progress"] = event["downloadProgress"].clone();
                    p.state["message"] = event["status"].clone();
                }
                on_progress(event);
                if token.is_cancelled() {
                    return Ok("aborted_client");
                }
            }
            if !received {
                return Err(error(
                    "DOCKER_ERROR",
                    "Docker closed the image download without a result.",
                ));
            }
            Ok("completed")
        };
        let status = tokio::select! {
            biased;
            _ = token.cancelled() => "aborted_client",
            result = download => result?,
        };
        Ok(json!({"opId":op_id,"status":status}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extraction_uses_expanded_bytes_and_waits_for_layer_completion() {
        let mut p = Progress::new(&json!({"layersById":{"abcdef123456":100},"totalBytes":100}));
        for (phase, current, total, dl, x) in [
            ("Downloading", 100, 100, 99, 0),
            ("Download complete", 0, 0, 100, 0),
            ("Extracting", 200, 1000, 100, 20),
            ("Extracting", 600, 1000, 100, 60),
            ("Extracting", 1000, 1000, 100, 99),
            ("Pull complete", 0, 0, 100, 100),
        ] {
            let event = p
                .event(
                    "id",
                    "img",
                    &json!({"id":"abcdef123456","status":phase,
                "progressDetail":{"current":current,"total":total}}),
                )
                .unwrap();
            assert_eq!(event["downloadProgress"], dl);
            assert_eq!(event["extractProgress"], x);
        }
    }

    #[test]
    fn non_layer_ids_do_not_distort_progress() {
        let mut p = Progress::default();
        let e = p
            .event(
                "id",
                "img",
                &json!({"id":"latest","status":"Pulling from registry/image"}),
            )
            .unwrap();
        assert_eq!(e["downloadLayersTotal"], 0);
        assert!(e["downloadProgress"].is_null());
        let e = p
            .event(
                "id",
                "img",
                &json!({"id":"abc012def345","status":"Already exists"}),
            )
            .unwrap();
        assert_eq!(e["extractProgress"], 100);
        let error = p
            .event(
                "id",
                "img",
                &json!({"error":"rate limit reached secret example"}),
            )
            .unwrap_err();
        assert!(error.to_string().contains("pull limit"));
        assert!(!error.to_string().contains("secret"));
    }
}
