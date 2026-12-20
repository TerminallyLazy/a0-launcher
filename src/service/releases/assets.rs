use super::{tag, text};
use anyhow::{Context, Result, bail, ensure};
use reqwest::{Response, header};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::io::AsyncWriteExt;

const MAX_DOWNLOAD: u64 = 1024 * 1024 * 1024;
#[derive(Clone, Debug)]
pub(super) struct Asset {
    pub name: String,
    pub version: String,
    pub url: String,
    pub size: u64,
    pub sha256: String,
}
#[derive(Clone, Debug)]
pub(super) struct Download {
    pub mode: String,
    pub asset: Asset,
    pub path: PathBuf,
}
fn digest(value: &str) -> Result<String> {
    ensure!(
        value.len() == 64
            && value
                .bytes()
                .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
    );
    Ok(value.into())
}
pub(super) fn select(release: &Value, repo: &str, name: &str, max: u64) -> Result<Asset> {
    let version = tag(text(&release["tag_name"]))?;
    ensure!(
        release["tag_name"] == version
            && release["draft"] == false
            && release["prerelease"] == false
    );
    let mut matches = release["assets"]
        .as_array()
        .context("No assets")?
        .iter()
        .filter(|a| a["name"] == name);
    let asset = matches.next().context("Missing asset")?;
    ensure!(matches.next().is_none());
    let url = format!("https://github.com/{repo}/releases/download/{version}/{name}");
    ensure!(asset["state"] == "uploaded" && asset["browser_download_url"] == url);
    let size = asset["size"]
        .as_u64()
        .filter(|n| (1..=max).contains(n))
        .context("Invalid size")?;
    let sha256 = digest(
        text(&asset["digest"])
            .strip_prefix("sha256:")
            .context("Invalid hash")?,
    )?;
    Ok(Asset {
        name: name.into(),
        version,
        url,
        size,
        sha256,
    })
}
fn filename(tag: &str, mode: &str, arch: &str) -> Result<String> {
    ensure!(matches!(arch, "arm64" | "x64"));
    let suffix = match mode {
        "macos-zip" => format!("macos-{arch}-update.zip"),
        "macos-dmg" => format!("macos-{arch}.dmg"),
        "windows-installer" => format!("windows-{arch}.exe"),
        "linux-appimage" | "linux-manual" => format!("linux-{arch}.AppImage"),
        _ => bail!("Invalid update mode"),
    };
    Ok(format!("a0-launcher-{}-{suffix}", &tag[1..]))
}
pub(super) fn installer(release: &Value, repo: &str, mode: &str, arch: &str) -> Result<Asset> {
    let version = tag(text(&release["tag_name"]))?;
    select(
        release,
        repo,
        &filename(&version, mode, arch)?,
        MAX_DOWNLOAD,
    )
}
pub(super) async fn fetch(asset: &Asset, timeout: Duration) -> Result<Response> {
    let client = reqwest::Client::builder()
        .timeout(timeout)
        .no_gzip()
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let mut url = reqwest::Url::parse(&asset.url)?;
    for _ in 0..4 {
        let response = client
            .get(url)
            .header(header::USER_AGENT, "Agent-Zero-Launcher")
            .send()
            .await?;
        if response.status() == 200 {
            ensure!(
                response
                    .content_length()
                    .is_none_or(|len| len == asset.size)
            );
            return Ok(response);
        }
        ensure!(matches!(
            response.status().as_u16(),
            301 | 302 | 303 | 307 | 308
        ));
        url = reqwest::Url::parse(
            response
                .headers()
                .get(header::LOCATION)
                .context("Missing redirect")?
                .to_str()?,
        )?;
        ensure!(
            url.scheme() == "https"
                && url.port().is_none()
                && url.password().is_none()
                && url.username().is_empty()
                && matches!(
                    url.host_str(),
                    Some("release-assets.githubusercontent.com" | "objects.githubusercontent.com")
                )
        );
    }
    bail!("Invalid release redirect")
}

fn directory(data: &Path, windows: bool) -> Result<PathBuf> {
    ensure!(data.is_absolute());
    if windows {
        let mut name = data.file_name().context("Invalid profile")?.to_os_string();
        name.push("-rune-updates");
        Ok(data.with_file_name(name))
    } else {
        Ok(data.join("launcher-updates"))
    }
}
pub(super) fn create_dir(dir: &Path, recursive: bool) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.recursive(recursive).create(dir)?;
    ensure!(dir.symlink_metadata()?.is_dir());
    Ok(())
}

pub(super) fn open_read(path: &Path, limit: u64) -> Result<File> {
    let meta = path.symlink_metadata()?;
    ensure!(meta.is_file() && meta.len() <= limit);
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x00200000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let file = options.open(path)?;
    ensure!(file.metadata()?.is_file() && file.metadata()?.len() == meta.len());
    ensure!(same_file(&meta, &file.metadata()?));
    Ok(file)
}
fn same_file(before: &fs::Metadata, after: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if before.ino() != after.ino() || before.dev() != after.dev() {
            return false;
        }
    }
    after.is_file()
        && before.len() == after.len()
        && before.modified().ok() == after.modified().ok()
        && before.created().ok() == after.created().ok()
}
fn verify(path: &Path, size: u64, hash: &str) -> Result<fs::Metadata> {
    let file = open_read(path, size)?;
    let stat = file.metadata()?;
    ensure!(stat.len() == size);
    let mut digest = Sha256::new();
    let mut buffer = [0u8; 65536];
    let mut stream = file.take(size + 1);
    let mut total = 0;
    loop {
        let n = stream.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        total += n as u64;
        digest.update(&buffer[..n]);
    }
    ensure!(total == size && hex::encode(digest.finalize()) == hash);
    ensure!(same_file(&stat, &path.symlink_metadata()?));
    Ok(stat)
}
impl Download {
    pub async fn verify(&self) -> Result<()> {
        let file = self.clone();
        tokio::task::spawn_blocking(move || {
            verify(&file.path, file.asset.size, &file.asset.sha256)
        })
        .await??;
        Ok(())
    }
}

fn publish(
    temp: tempfile::NamedTempFile,
    dir: &Path,
    mode: &str,
    arch: &str,
    asset: Asset,
) -> Result<Download> {
    let mut path = dir.join(&asset.name);
    if matches!(mode, "linux-appimage" | "linux-manual") {
        // Never replace a running AppImage in the download directory.
        if let Err(e) = fs::hard_link(temp.path(), &path) {
            ensure!(e.kind() == std::io::ErrorKind::AlreadyExists);
            if verify(&path, asset.size, &asset.sha256).is_err() {
                let retry = dir.join(format!("retry-{}", uuid::Uuid::new_v4()));
                create_dir(&retry, false)?;
                path = retry.join(&asset.name);
                if let Err(e) = fs::hard_link(temp.path(), &path) {
                    let _ = fs::remove_dir(retry);
                    return Err(e.into());
                }
            }
        }
    } else {
        temp.persist(&path)?;
        if mode == "windows-installer" {
            let receipt = json!({"version":asset.version,"arch":arch,"sha256":asset.sha256,"size":asset.size});
            if let Ok(mut file) = File::create_new(dir.join(format!("{}.receipt.json", asset.name)))
            {
                let _ = file.write_all(receipt.to_string().as_bytes());
            }
        }
    }
    Ok(Download {
        mode: mode.to_owned(),
        asset,
        path,
    })
}

pub(super) async fn stage(
    data: &Path,
    mode: &str,
    arch: &str,
    asset: Asset,
    progress: impl Fn(f64),
) -> Result<Download> {
    let dir = directory(data, mode == "windows-installer")?;
    create_dir(&dir, true)?;
    let temp = tempfile::Builder::new()
        .suffix(".partial")
        .tempfile_in(&dir)?;
    let limit = Duration::from_secs(600);
    let mut response = tokio::time::timeout(limit, fetch(&asset, limit)).await??;
    let mut writer = tokio::fs::File::from_std(temp.reopen()?);
    let mut hash = Sha256::new();
    let mut bytes = 0;
    let mut last = 0.;
    while let Some(chunk) = response.chunk().await? {
        bytes += chunk.len() as u64;
        ensure!(bytes <= asset.size);
        hash.update(&chunk);
        writer.write_all(&chunk).await?;
        let fraction = bytes as f64 / asset.size as f64;
        if fraction - last >= 0.01 {
            last = fraction;
            progress(fraction);
        }
    }
    ensure!(bytes == asset.size && hex::encode(hash.finalize()) == asset.sha256);
    writer.flush().await?;
    writer.sync_all().await?;
    drop(writer);
    let (mode, arch) = (mode.to_owned(), arch.to_owned());
    tokio::task::spawn_blocking(move || publish(temp, &dir, &mode, &arch, asset)).await?
}

/// NSIS may still have the installer open on restart. Leave its receipt in
/// place on failure. Never take a path from the receipt or another release.
pub(super) fn cleanup(data: &Path, version: &str, arch: &str) -> Result<()> {
    let version = tag(version)?;
    let dir = directory(data, true)?;
    ensure!(dir.symlink_metadata()?.is_dir());
    let name = filename(&version, "windows-installer", arch)?;
    let path = dir.join(&name);
    let marker = dir.join(format!("{name}.receipt.json"));
    let file = open_read(&marker, 256)?;
    let stat = file.metadata()?;
    let receipt: Value = serde_json::from_reader(file.take(257))?;
    ensure!(receipt["version"] == version && receipt["arch"] == arch);
    let size = receipt["size"]
        .as_u64()
        .filter(|n| (1..=MAX_DOWNLOAD).contains(n))
        .context("Bad size")?;
    let hash = digest(text(&receipt["sha256"]))?;
    let installer = verify(&path, size, &hash)?;
    ensure!(
        dir.symlink_metadata()?.is_dir()
            && same_file(&stat, &marker.symlink_metadata()?)
            && same_file(&installer, &path.symlink_metadata()?)
    );
    fs::remove_file(path)?;
    fs::remove_file(marker)?;
    Ok(())
}
