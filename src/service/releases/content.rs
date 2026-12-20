//! Cache only complete, verified same-version archives. Every launch extracts
//! into a private new directory. Unknown formats fall back to bundled files.
use super::{Service, assets, tag, text};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};

const MAX_BUNDLE: usize = 48 * 1024 * 1024;
fn path_ok(name: &str) -> bool {
    !name.contains(['\\', ':', '\0'])
        && name.split('/').all(|part| {
            let base = part
                .split('.')
                .next()
                .unwrap_or_default()
                .to_ascii_lowercase();
            !part.is_empty()
                && !part.ends_with(['.', ' '])
                && !matches!(base.as_str(), "con" | "prn" | "aux" | "nul")
                && !matches!(
                    base.as_bytes(),
                    [b'c', b'o', b'm', b'1'..=b'9'] | [b'l', b'p', b't', b'1'..=b'9']
                )
        })
}
fn extract(scratch: &Path, tag: &str, bytes: &[u8]) -> Result<PathBuf> {
    let bundle: Value = serde_json::from_slice(bytes)?;
    ensure!(bundle["release_tag"] == tag);
    let files = bundle["files"].as_object().context("Incomplete content")?;
    ensure!(
        files.len() <= 4096
            && files.contains_key("index.html")
            && files.contains_key("docker_manager.js")
    );
    let root = tempfile::Builder::new()
        .prefix("interface-")
        .tempdir_in(scratch)?;
    for (name, value) in files {
        ensure!(path_ok(name));
        let path = root.path().join(name);
        fs::create_dir_all(path.parent().context("Invalid asset")?)?;
        let mut file = fs::File::create_new(path)?;
        if let Some(data) = value.as_str() {
            file.write_all(data.as_bytes())?;
        } else {
            let data = value["data"].as_str().context("Missing data")?;
            match text(&value["encoding"]) {
                "utf8" => file.write_all(data.as_bytes())?,
                "base64" => file.write_all(&STANDARD.decode(data)?)?,
                _ => bail!("Unsupported file encoding"),
            }
        }
    }
    // The parent owns the scratch directory for the webview's whole lifetime.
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
            .find(|p| p.join("app/index.html").is_file() && p.join("package.json").is_file())
            .unwrap_or_else(|| self.root.clone())
    }
    pub(super) async fn resolve_content(
        &self,
        release: Option<&Value>,
    ) -> Result<(PathBuf, String)> {
        let bundled = self.root.join("app");
        if !self.packaged || self.smoke {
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
    #[test]
    fn content_requires_matching_tag_and_safe_fresh_directory() {
        let scratch = tempfile::tempdir().unwrap();
        let mut bundle = json!({"release_tag":"v1.11","files":{
            "index.html":"test","docker_manager.js":"ok","assets/logo":{"encoding":"base64","data":"AAE="}
        }});
        let root = extract(scratch.path(), "v1.11", bundle.to_string().as_bytes()).unwrap();
        assert_eq!(fs::read(root.join("assets/logo")).unwrap(), [0, 1]);
        assert!(extract(scratch.path(), "v1.12", bundle.to_string().as_bytes()).is_err());
        for name in [
            "../escape",
            "//bad",
            "etc/COM1.txt",
            "/root",
            "x/./a",
            "C:\\x",
            "x\\y",
            "folder/",
            "bare.",
        ] {
            assert!(!path_ok(name), "{name}");
        }
        bundle["files"]["../escape"] = "bad".into();
        assert!(extract(scratch.path(), "v1.11", bundle.to_string().as_bytes()).is_err());
        assert!(!scratch.path().join("escape").exists());
    }
}
