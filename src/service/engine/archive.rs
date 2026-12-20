//! Container-side archives stay as streams. Only small inspection requests
//! (directory listings and text files) buffer a bounded archive in memory.

use super::{
    Engine, error, invalid, status,
    transport::{bytes, send},
};
use anyhow::Result;
use futures_util::TryStreamExt;
use reqwest::{Body, Method, Response};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    io::{self, Read},
    pin::Pin,
};
use tar::{Archive, Builder, EntryType, Header};
use tokio::io::AsyncRead;
use tokio_util::io::{ReaderStream, StreamReader};

fn container_path(path: &str) -> Result<&str> {
    if !path.starts_with('/')
        || path.len() > 4096
        || path.contains(['\0', '\n', '\r'])
        || path.split('/').any(|part| part == "..")
    {
        return Err(invalid("An absolute container path is required."));
    }
    Ok(path)
}

fn single_entry(name: &str, text: Option<&str>) -> Result<Vec<u8>> {
    if name.is_empty() || matches!(name, "." | "..") || name.contains(['/', '\\', '\0']) {
        return Err(invalid("Invalid archive entry name."));
    }
    let mut builder = Builder::new(Vec::new());
    let mut header = Header::new_gnu();
    let data = text.unwrap_or("").as_bytes();
    header.set_size(data.len() as u64);
    header.set_mtime(chrono::Utc::now().timestamp().max(0) as u64);
    if text.is_some() {
        header.set_entry_type(EntryType::Regular);
        header.set_mode(0o644);
    } else {
        header.set_entry_type(EntryType::Directory);
        header.set_mode(0o755);
    }
    builder.append_data(&mut header, name, data)?;
    Ok(builder.into_inner()?)
}

fn read_archive(data: Vec<u8>, root: &str, directory: bool, max_bytes: usize) -> Result<Value> {
    let mut archive = Archive::new(&data[..]);
    let mut children = BTreeMap::new();
    for entry in archive.entries()? {
        let entry = entry?;
        let kind = entry.header().entry_type();
        if !directory {
            if kind.is_file() {
                let mut buf = Vec::new();
                entry.take(max_bytes as u64).read_to_end(&mut buf)?;
                return Ok(json!(String::from_utf8_lossy(&buf)));
            }
            continue;
        }
        let name = entry.path_bytes();
        let Ok(name) = std::str::from_utf8(&name) else {
            continue;
        };
        if name.starts_with('/') || name.contains(['\\', '\0', '\r', '\n']) {
            continue;
        }
        let mut parts = name
            .trim_start_matches("./")
            .split('/')
            .filter(|s| !s.is_empty());
        let first = parts.next();
        let child = if first == Some(root) {
            parts.next()
        } else {
            first
        };
        let Some(child) = child.filter(|child| !matches!(*child, "." | "..")) else {
            continue;
        };
        let is_dir = kind.is_dir() || parts.next().is_some();
        *children.entry(child.to_owned()).or_insert(false) |= is_dir;
    }
    if !directory {
        return Ok(Value::Null);
    }
    let mut children = Vec::from_iter(children);
    children.sort_by_cached_key(|(name, _)| name.to_lowercase());
    Ok(Value::Array(
        children
            .into_iter()
            .map(|(name, directory)| {
                json!({
                    "name":name, "type":if directory {"directory"} else {"file"}
                })
            })
            .collect(),
    ))
}

impl Engine {
    async fn archive_response(&self, id: &str, path: &str) -> Result<Response> {
        let request = self
            .request(Method::GET, &["containers", id, "archive"])?
            .query(&[("path", container_path(path)?)]);
        send(request).await
    }

    pub async fn get_archive(
        &self,
        id: &str,
        path: &str,
    ) -> Result<Pin<Box<dyn AsyncRead + Send>>> {
        let response = self.archive_response(id, path).await?;
        let stream = response
            .bytes_stream()
            .map_err(|_| io::Error::other("Docker archive stream interrupted."));
        Ok(Box::pin(StreamReader::new(stream)))
    }

    pub async fn put_archive(
        &self,
        id: &str,
        path: &str,
        reader: impl AsyncRead + Send + 'static,
    ) -> Result<()> {
        let request = self
            .request(Method::PUT, &["containers", id, "archive"])?
            .query(&[
                ("path", container_path(path)?),
                ("noOverwriteDirNonDir", "true"),
            ])
            .header(reqwest::header::CONTENT_TYPE, "application/x-tar")
            .body(Body::wrap_stream(ReaderStream::with_capacity(
                reader,
                64 << 10,
            )));
        send(request).await?;
        Ok(())
    }

    pub(super) async fn read_entry(
        &self,
        id: &str,
        path: &str,
        options: &Value,
        directory: bool,
    ) -> Result<Value> {
        let (default, limit) = if directory {
            (8 << 20, 64 << 20)
        } else {
            (64 << 10, 1 << 20)
        };
        let max_bytes = options["maxBytes"]
            .as_u64()
            .unwrap_or(default)
            .clamp(1, limit) as usize;
        let response = match self.archive_response(id, path).await {
            Ok(response) => response,
            Err(e) if status(&e) == Some(404) => {
                return Ok(if directory { json!([]) } else { Value::Null });
            }
            Err(e) => return Err(e),
        };
        let data = bytes(response, max_bytes + if directory { 0 } else { 8192 }).await?;
        let root = path
            .trim_end_matches('/')
            .rsplit('/')
            .next()
            .unwrap_or("")
            .to_owned();
        tokio::task::spawn_blocking(move || read_archive(data, &root, directory, max_bytes))
            .await?
            .map_err(|_| error("DOCKER_ERROR", "Invalid Docker archive."))
    }

    pub(super) async fn write_entry(
        &self,
        id: &str,
        path: &str,
        text: Option<&str>,
    ) -> Result<Value> {
        let path = container_path(path)?.trim_end_matches('/');
        if path.is_empty() && text.is_none() {
            return Ok(json!({"created":false}));
        }
        let (parent, name) = path
            .rsplit_once('/')
            .ok_or_else(|| invalid("Missing entry name."))?;
        let archive = single_entry(name, text)?;
        self.put_archive(
            id,
            if parent.is_empty() { "/" } else { parent },
            std::io::Cursor::new(archive),
        )
        .await?;
        Ok(if text.is_some() {
            json!({"written":true})
        } else {
            json!({"created":true})
        })
    }

    pub(super) async fn copy_path(
        &self,
        source: &str,
        from: &str,
        target: &str,
        to: &str,
    ) -> Result<Value> {
        container_path(to)?;
        let stream = match self.get_archive(source, from).await {
            Ok(stream) => stream,
            Err(e) if status(&e) == Some(404) => return Ok(json!({"copied":false})),
            Err(e) => return Err(e),
        };
        // A missing optional source is harmless. A missing destination
        // means we cannot claim that the replacement inherited the data.
        self.put_archive(target, to, stream).await?;
        Ok(json!({"copied":true}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_entries_roundtrip_text_and_directories() {
        let archive = single_entry(".env", Some("π=xyz\n")).unwrap();
        assert_eq!(read_archive(archive, ".env", false, 3).unwrap(), "π=");
        let archive = single_entry("plugins", None).unwrap();
        assert_eq!(
            read_archive(archive, "usr", true, 1024).unwrap(),
            json!([{"name":"plugins","type":"directory"}])
        );
        assert!(single_entry("../elsewhere", None).is_err());
        assert!(container_path("/a0/usr/../foo").is_err());
    }

    #[test]
    fn listing_keeps_only_immediate_children() {
        let mut pack = Builder::new(Vec::new());
        for path in [
            "plugins/a",
            "plugins/_config/config.json",
            "plugins/_config/more",
        ] {
            let mut header = Header::new_gnu();
            header.set_size(1);
            header.set_entry_type(EntryType::Regular);
            pack.append_data(&mut header, path, &b"x"[..]).unwrap();
        }
        let archive = pack.into_inner().unwrap();
        assert_eq!(
            read_archive(archive, "plugins", true, 1024).unwrap(),
            json!([
                {"name":"_config","type":"directory"},{"name":"a","type":"file"}
            ])
        );
    }
}
