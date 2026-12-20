//! Same-version updates contain only the native setup walkthrough. Never
//! interpret an archive path or write executable content. Incompatible
//! archives fall back to the previously verified data or shipped files.
use super::{Service, assets, tag};
use crate::showcase;
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};

const MAX_BUNDLE: usize = 48 * 1024 * 1024;
const DIRECTORY: &str = "assets/setup-showcase";
const MANIFEST: &str = "slides.json";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    encoding: String,
    data: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Archive {
    release_tag: String,
    file_count: usize,
    #[serde(rename = "bundled_at")]
    _bundled_at: Option<String>,
    files: HashMap<String, Entry>,
}

fn extract(scratch: &Path, tag: &str, bytes: &[u8]) -> Result<PathBuf> {
    ensure!(bytes.len() <= MAX_BUNDLE);
    let bundle: Archive = serde_json::from_slice(bytes)?;
    let count = 1 + showcase::FILES.len();
    ensure!(bundle.release_tag == tag && bundle.file_count == count && bundle.files.len() == count);
    let root = tempfile::Builder::new()
        .prefix("showcase-")
        .tempdir_in(scratch)?;
    let directory = root.path().join(DIRECTORY);
    fs::create_dir_all(&directory)?;
    // Paths come entirely from this binary. The archive may neither choose
    // an output path nor provide another media format under a trusted name.
    for name in std::iter::once(MANIFEST).chain(showcase::FILES) {
        let entry = bundle
            .files
            .get(&format!("{DIRECTORY}/{name}"))
            .context("Incomplete showcase")?;
        let mut file = fs::File::create_new(directory.join(name))?;
        if name == MANIFEST {
            ensure!(entry.encoding == "utf8" && entry.data.len() <= 16 * 1024);
            file.write_all(entry.data.as_bytes())?;
        } else {
            ensure!(
                entry.encoding == "base64"
                    && entry.data.len() <= (4_usize * 1024 * 1024).div_ceil(3) * 4
            );
            let image = STANDARD.decode(&entry.data)?;
            ensure!(image.ends_with(b"\x00\x00\x00\x00IEND\xae\x42\x60\x82"));
            file.write_all(&image)?;
        }
    }
    // Validate before persisting or presenting any new version, including
    // when loading the same archive from the offline cache.
    showcase::load(root.path())?;
    Ok(root.keep())
}

fn cached(path: &Path) -> Result<(String, Vec<u8>)> {
    let file = assets::open_read(path, (MAX_BUNDLE + 64) as u64)?;
    let mut hash = [0u8; 64];
    let mut data = Vec::new();
    let mut reader = file.take((MAX_BUNDLE + 65) as u64);
    reader.read_exact(&mut hash)?;
    reader.read_to_end(&mut data)?;
    ensure!(data.len() <= MAX_BUNDLE);
    let computed = hex::encode(Sha256::digest(&data));
    ensure!(computed.as_bytes() == hash);
    Ok((computed, data))
}
fn cache(path: &Path, sha256: &str, bytes: &[u8]) -> Result<()> {
    let dir = path.parent().context("Invalid cache path")?;
    assets::create_dir(dir, true)?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(sha256.as_bytes())?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    Ok(())
}
async fn refresh(asset: &assets::Asset, file: PathBuf, scratch: PathBuf) -> Result<PathBuf> {
    let limit = Duration::from_secs(8);
    let bytes = tokio::time::timeout(limit, async {
        let response = assets::fetch(asset, limit).await?;
        super::super::read_bounded(response, asset.size as usize).await
    })
    .await??;
    let asset = asset.clone();
    tokio::task::spawn_blocking(move || {
        ensure!(
            bytes.len() as u64 == asset.size && hex::encode(Sha256::digest(&bytes)) == asset.sha256
        );
        let root = extract(&scratch, &asset.version, &bytes)?;
        let _ = cache(&file, &asset.sha256, &bytes);
        Ok(root)
    })
    .await?
}

impl Service {
    pub(in crate::service) fn local_root(&self) -> PathBuf {
        let candidate = std::env::var_os("A0_LAUNCHER_LOCAL_REPO").map(PathBuf::from);
        candidate
            .into_iter()
            .chain(std::env::current_dir().ok())
            .find(|p| {
                p.join("app").join(DIRECTORY).join(MANIFEST).is_file()
                    && p.join("package.json").is_file()
            })
            .unwrap_or_else(|| self.root.clone())
    }
    pub(super) async fn resolve_content(
        &self,
        release: Option<&Value>,
    ) -> Result<(PathBuf, String)> {
        let bundled = self.root.join("app");
        if self.smoke {
            return Ok((bundled, "dev-local".into()));
        }
        if !self.packaged {
            return Ok((self.local_root().join("app"), "dev-local".into()));
        }
        let version = tag(&self.version)?;
        let key = hex::encode(Sha256::digest(format!("{}/{version}", self.repo)));
        let file = self.data.join("rune-content").join(key);
        let path = file.clone();
        let stored = tokio::task::spawn_blocking(move || cached(&path))
            .await?
            .ok();
        if let Some(release) = release.filter(|r| r["tag_name"] == version)
            && let Ok(asset) =
                assets::select(release, &self.repo, "content.json", MAX_BUNDLE as u64)
            && stored
                .as_ref()
                .is_none_or(|(hash, _)| hash != &asset.sha256)
            && let Ok(path) = refresh(&asset, file, self.scratch.clone()).await
        {
            return Ok((path, version));
        }
        if let Some((_, bytes)) = stored {
            let scratch = self.scratch.clone();
            let name = version.clone();
            if let Ok(root) =
                tokio::task::spawn_blocking(move || extract(&scratch, &name, &bytes)).await?
            {
                return Ok((root, version));
            }
        }
        Ok((bundled, version))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn archive() -> Value {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("app")
            .join(DIRECTORY);
        let mut files = json!({});
        files[format!("{DIRECTORY}/{MANIFEST}")] = json!({
            "encoding":"utf8","data":fs::read_to_string(dir.join(MANIFEST)).unwrap()
        });
        for name in showcase::FILES {
            files[format!("{DIRECTORY}/{name}")] = json!({
                "encoding":"base64","data":STANDARD.encode(fs::read(dir.join(name)).unwrap())
            });
        }
        json!({"release_tag":"v1.11","file_count":showcase::FILES.len()+1,"files":files})
    }

    #[test]
    fn only_the_complete_matching_native_showcase_is_extracted_and_cached() -> Result<()> {
        let scratch = tempfile::tempdir()?;
        let mut bundle = archive();
        let bytes = serde_json::to_vec(&bundle)?;
        let root = extract(scratch.path(), "v1.11", &bytes)?;
        assert!(root.starts_with(scratch.path()));
        assert_eq!(root.join(DIRECTORY).read_dir()?.count(), 7);
        let file = scratch.path().join("cache/bundle");
        let hash = hex::encode(Sha256::digest(&bytes));
        cache(&file, &hash, &bytes)?;
        let (stored, data) = cached(&file)?;
        assert_eq!(stored, hash);
        assert_ne!(extract(scratch.path(), "v1.11", &data)?, root);
        assert!(extract(scratch.path(), "v1.12", &bytes).is_err());
        let legacy = br#"{"release_tag":"v1.11","file_count":2,"files":{"index.html":"old","docker_manager.js":"old"}}"#;
        assert!(extract(scratch.path(), "v1.11", legacy).is_err());

        let before = scratch.path().read_dir()?.count();
        bundle["files"]["../escape"] = json!({"encoding":"utf8","data":"bad"});
        assert!(extract(scratch.path(), "v1.11", &serde_json::to_vec(&bundle)?).is_err());
        bundle["files"].as_object_mut().unwrap().remove("../escape");
        let image = format!("{DIRECTORY}/{}", showcase::FILES[0]);
        let original = bundle["files"][&image].take();
        bundle["files"][&image] = json!({"encoding":"base64","data":STANDARD.encode("script")});
        assert!(extract(scratch.path(), "v1.11", &serde_json::to_vec(&bundle)?).is_err());
        // Plausible PNG metadata and an intact end marker are insufficient.
        // Break the compressed stream without changing dimensions or length.
        let mut corrupt = STANDARD.decode(original["data"].as_str().unwrap())?;
        let start = corrupt
            .windows(4)
            .position(|chunk| chunk == b"IDAT")
            .unwrap()
            + 4;
        corrupt[start] = 0;
        bundle["files"][&image]["data"] = STANDARD.encode(corrupt).into();
        assert!(extract(scratch.path(), "v1.11", &serde_json::to_vec(&bundle)?).is_err());

        bundle["files"][&image] = original;
        bundle["files"][format!("{DIRECTORY}/{MANIFEST}")]["data"] = "[]".into();
        assert!(extract(scratch.path(), "v1.11", &serde_json::to_vec(&bundle)?).is_err());
        assert_eq!(scratch.path().read_dir()?.count(), before);
        assert!(!scratch.path().join("escape").exists());
        Ok(())
    }
}
