//! Private worker requests. Only the host decides which installed path, if
//! any, can be replaced. No renderer-supplied URL, path or command is used.

use anyhow::{Context, Result, ensure};
use rune_update::{DigestProvider, ShaDigestProvider};
use serde::Deserialize;
use serde_json::{Value, json};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

#[derive(Deserialize)]
struct Download {
    mode: String,
    version: String,
    path: PathBuf,
    size: u64,
    sha256: String,
}

impl Download {
    fn validate_path(&self, profile: &Path) -> Result<()> {
        let numbers: Vec<u64> = self
            .version
            .split('.')
            .map(str::parse)
            .collect::<Result<_, _>>()?;
        let [major, minor, patch] = numbers[..] else {
            anyhow::bail!("Invalid version")
        };
        ensure!(self.version == format!("{major}.{minor}.{patch}"));
        let version = if patch == 0 {
            format!("{major}.{minor}")
        } else {
            self.version.clone()
        };
        let arch = match std::env::consts::ARCH {
            "x86_64" => "x64",
            "aarch64" => "arm64",
            _ => anyhow::bail!("Unsupported architecture"),
        };
        let artifact = match self.mode.as_str() {
            "macos-zip" => format!("macos-{arch}-update.zip"),
            "macos-dmg" => format!("macos-{arch}.dmg"),
            "windows-installer" => format!("windows-{arch}.exe"),
            "linux-appimage" | "linux-manual" => format!("linux-{arch}.AppImage"),
            _ => anyhow::bail!("Unsupported installer"),
        };
        let dir = if self.mode == "windows-installer" {
            let mut name = profile
                .file_name()
                .context("Missing profile name")?
                .to_os_string();
            name.push("-rune-updates");
            profile.with_file_name(name)
        } else {
            profile.join("launcher-updates")
        };
        ensure!(dir.symlink_metadata()?.is_dir());
        ensure!(self.path == dir.join(format!("a0-launcher-{version}-{artifact}")));
        Ok(())
    }

    fn verify(&self, path: &Path) -> Result<()> {
        ensure!((1..=1024 * 1024 * 1024).contains(&self.size));
        ensure!(path.symlink_metadata()?.is_file());
        let mut file = File::open(path)?;
        ensure!(file.metadata()?.len() == self.size);
        let mut digest = ShaDigestProvider.sha256()?;
        let mut buf = [0_u8; 64 * 1024];
        let mut length = 0;
        loop {
            let n = file.read(&mut buf)?;
            if n == 0 {
                break;
            }
            length += n as u64;
            ensure!(length <= self.size);
            digest.update(&buf[..n]);
        }
        ensure!(length == self.size && digest.finalize()?.to_hex() == self.sha256);
        Ok(())
    }
}

pub fn handle(action: &str, payload: &Value) -> Result<Value, String> {
    let run = || -> Result<Value> {
        match action {
            "updateCapabilities" => Ok(json!({ "mode": platform::mode()? })),
            "applyUpdate" => {
                let download: Download = serde_json::from_value(payload.clone())?;
                ensure!(download.mode == platform::mode()?);
                download.validate_path(&crate::paths::user_data_dir()?)?;
                download.verify(&download.path)?;
                Ok(json!({ "action": platform::apply(&download)? }))
            }
            _ => anyhow::bail!("Unsupported updater request"),
        }
    };
    run().map_err(|_| "Launcher could not verify or apply the downloaded update.".into())
}

#[cfg(target_os = "macos")]
mod platform {
    use super::*;
    use rune_update::{
        MacTeamPolicy,
        config::UpdaterConfig,
        hooks::DefaultHooks,
        macos::{self, MacPlatform, MacUpdateConfig},
        store::FileUpdateStore,
    };
    use std::sync::Arc;

    const APP: &str = "Agent Zero Launcher";
    const BUNDLE_ID: &str = "ai.agent0.launcher";

    fn signing_team() -> Result<Option<String>> {
        let exe = std::env::current_exe()?;
        let app = macos::bundle_root_from_exe(&exe).context("Missing application bundle")?;
        let bundle = macos::bundle_info(&app).map_err(anyhow::Error::msg)?;
        ensure!(bundle.id == BUNDLE_ID && !macos::updates_disabled_by_policy(BUNDLE_ID));
        if macos::bundle::check_replaceable(&app, APP).is_err() {
            return Ok(None);
        }
        Ok(bundle.team.filter(|id| {
            id.len() == 10
                && id
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        }))
    }

    pub fn mode() -> Result<&'static str> {
        Ok(if signing_team()?.is_some() {
            "macos-zip"
        } else {
            "macos-dmg"
        })
    }

    pub fn apply(download: &Download) -> Result<&'static str> {
        if download.mode == "macos-dmg" {
            // A programmatic download needs quarantine metadata so the Finder
            // handoff gets the normal Gatekeeper checks.
            let seconds = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_secs();
            let status = std::process::Command::new("/usr/bin/xattr")
                .args([
                    "-w",
                    "com.apple.quarantine",
                    &format!("0081;{seconds:x};{APP};"),
                ])
                .arg(&download.path)
                .status()?;
            ensure!(status.success());
            return Ok("open");
        }

        let team = signing_team()?.context("No signing team")?;
        let dir = crate::paths::user_data_dir()?
            .join("launcher-updates")
            .join("rune");
        let mut config = UpdaterConfig::new(APP, env!("CARGO_PKG_VERSION")).with_updates_dir(&dir);
        config.app_slug = "a0-launcher".into();
        config.bundle_id = BUNDLE_ID.into();
        config.trust.mac_team = MacTeamPolicy::TeamId(team);
        config.prewarm = false;
        config.auto_check = false;
        config.auto_install_on_ready = false;
        config.install_on_quit = false;
        let mac = MacPlatform::from_bundle(
            &std::env::current_exe()?,
            config,
            MacUpdateConfig {
                require_gatekeeper: Some(true),
                ..Default::default()
            },
            None,
            Arc::new(FileUpdateStore::new(dir.join("state.json"))),
            Arc::new(DefaultHooks),
        )
        .context("Application cannot update in place")?;
        // Rune checks bundle ID, version, code signature, team and Gatekeeper
        // before its atomic swap. Never fall back to another payload on failure.
        mac.stage_local_zip(&download.version, &download.sha256, &download.path)
            .map_err(anyhow::Error::msg)?;
        mac.apply_sync().map_err(anyhow::Error::msg)?;
        let _ = fs::remove_file(&download.path);
        Ok("restart")
    }
}

#[cfg(windows)]
mod platform {
    use super::*;

    pub fn mode() -> Result<&'static str> {
        Ok("windows-installer")
    }

    pub fn apply(download: &Download) -> Result<&'static str> {
        // Attach Mark of the Web and use the OS's interactive installer path.
        // Never pass silent install or privilege escalation switches.
        let mut zone = download.path.clone().into_os_string();
        zone.push(":Zone.Identifier");
        fs::write(zone, b"[ZoneTransfer]\r\nZoneId=3\r\n")?;
        Ok("open")
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use super::*;
    use rune_update::{
        linux::{appimage, detect, env},
        tx::BundleTx,
    };
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::process::{Command, Stdio};

    fn running_image() -> Option<(PathBuf, PathBuf)> {
        let exe = std::env::current_exe().ok()?;
        let appdir = PathBuf::from(std::env::var_os("APPDIR")?);
        let image = PathBuf::from(std::env::var_os("APPIMAGE")?);
        let name = image.file_name()?.to_str()?;
        if detect::is_externally_managed(&exe)
            || !image.is_absolute()
            || !appdir.is_absolute()
            || !env::exe_is_inside_appdir(&exe, Some(&appdir))
            || !name.starts_with("a0-launcher-")
            || !name.ends_with(".AppImage")
            || !image.symlink_metadata().ok()?.is_file()
        {
            return None;
        }
        appimage::validate_appimage_header(&image).ok()?;
        appimage::check_writable(&image).ok()?;
        Some((image, appdir))
    }

    pub fn mode() -> Result<&'static str> {
        Ok(if running_image().is_some() {
            "linux-appimage"
        } else {
            "linux-manual"
        })
    }

    pub fn apply(download: &Download) -> Result<&'static str> {
        appimage::validate_appimage_header(&download.path).map_err(anyhow::Error::msg)?;
        if download.mode == "linux-manual" {
            fs::set_permissions(&download.path, fs::Permissions::from_mode(0o700))?;
            return Ok("show");
        }

        let (image, appdir) = running_image().context("AppImage cannot be updated")?;
        let parent = image.parent().context("Missing AppImage directory")?;
        let mut tx = BundleTx::new(&image);
        tx.acquire_lock(false)?;
        let parent_id = appimage::check_writable(&image).map_err(anyhow::Error::msg)?;
        let old = image.symlink_metadata()?;
        let stage = tempfile::tempdir_in(parent)?;
        let next = stage.path().join("Launcher.AppImage");
        fs::copy(&download.path, &next)?;
        let mode = appimage::sanitize_exec_mode(old.mode());
        fs::set_permissions(&next, fs::Permissions::from_mode(mode))?;
        File::open(&next)?.sync_all()?;
        download.verify(&next)?;
        ensure!(appimage::check_writable(&image).map_err(anyhow::Error::msg)? == parent_id);
        let current = image.symlink_metadata()?;
        ensure!(old.dev() == current.dev() && old.ino() == current.ino());
        tx.swap(&next)?;

        let launch = || -> Result<()> {
            download.verify(&image)?;
            appimage::validate_appimage_header(&image).map_err(anyhow::Error::msg)?;
            let mut command = Command::new(&image);
            env::apply_scrubbed_env(&mut command, Some(&appdir), None);
            command
                .current_dir(parent)
                .env("RUNE_RELAUNCH_AFTER", std::process::id().to_string())
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()?;
            Ok(())
        };
        if let Err(error) = launch() {
            if tx.rollback().is_err() {
                let _ = stage.keep();
            }
            return Err(error);
        }
        tx.mark_verified()?;
        tx.commit()?;
        // The current AppImage may be the staged file, including via a
        // symlinked parent. Never unlink our newly installed executable.
        if let (Ok(live), Ok(staged)) = (image.metadata(), download.path.metadata())
            && (live.dev(), live.ino()) != (staged.dev(), staged.ino())
        {
            let _ = fs::remove_file(&download.path);
        }
        Ok("quit")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn staged_bytes_must_match_release_and_exact_path() -> Result<()> {
        let profile = tempfile::tempdir()?;
        let root = profile.path().join("launcher-updates");
        fs::create_dir(&root)?;
        let arch = if cfg!(target_arch = "aarch64") {
            "arm64"
        } else {
            "x64"
        };
        let mut artifact = Download {
            version: "1.11.0".into(),
            mode: "macos-zip".into(),
            path: root.join(format!("a0-launcher-1.11-macos-{arch}-update.zip")),
            size: 3,
            sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad".into(),
        };
        fs::write(&artifact.path, b"abc")?;
        artifact.validate_path(profile.path())?;
        artifact.verify(&artifact.path)?;
        fs::write(&artifact.path, b"abd")?;
        assert!(artifact.verify(&artifact.path).is_err());
        artifact.path = profile.path().join("outside.zip");
        assert!(artifact.validate_path(profile.path()).is_err());
        Ok(())
    }
}
