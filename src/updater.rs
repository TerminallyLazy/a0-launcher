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

// The NSIS installer checks the native machine even when the current app
// is running under x64 emulation. Resolve that same CPU for selection and
// again at the privileged path check.
#[cfg(windows)]
pub(crate) fn update_arch() -> Result<&'static str> {
    use windows_sys::Win32::System::{
        SystemInformation::{IMAGE_FILE_MACHINE_AMD64, IMAGE_FILE_MACHINE_ARM64},
        Threading::{GetCurrentProcess, IsWow64Process2},
    };
    let (mut process, mut host) = (0, 0);
    // SAFETY: the pseudo-handle is valid for the current process and both
    // machine outputs point to distinct, initialized u16s on this stack.
    ensure!(unsafe { IsWow64Process2(GetCurrentProcess(), &mut process, &mut host) } != 0);
    match host {
        IMAGE_FILE_MACHINE_AMD64 => Ok("x64"),
        IMAGE_FILE_MACHINE_ARM64 => Ok("arm64"),
        _ => anyhow::bail!("Unsupported Windows architecture"),
    }
}

#[cfg(not(windows))]
pub(crate) fn update_arch() -> Result<&'static str> {
    match std::env::consts::ARCH {
        "x86_64" => Ok("x64"),
        "aarch64" => Ok("arm64"),
        _ => anyhow::bail!("Unsupported architecture"),
    }
}

fn retry_dir(path: &Path) -> bool {
    let Some(id) = path
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_prefix("retry-"))
    else {
        return false;
    };
    id.len() == 36
        && id.bytes().enumerate().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => c == b'-',
            14 => c == b'4',
            19 => matches!(c, b'8' | b'9' | b'a' | b'b'),
            _ => c.is_ascii_hexdigit() && !c.is_ascii_uppercase(),
        })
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
        let arch = update_arch()?;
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
        let parent = self.path.parent().context("Missing update directory")?;
        if parent != dir {
            // Never clobber an existing AppImage, which may still be running.
            // A colliding download may use exactly one private retry directory.
            ensure!(matches!(
                self.mode.as_str(),
                "linux-manual" | "linux-appimage"
            ));
            ensure!(parent.parent() == Some(&dir) && retry_dir(parent));
            ensure!(parent.symlink_metadata()?.is_dir());
        }
        ensure!(self.path == parent.join(format!("a0-launcher-{version}-{artifact}")));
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
            "updateCapabilities" => {
                Ok(json!({ "mode": platform::mode()?, "arch": update_arch()? }))
            }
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

    fn signing_team(exe: &Path) -> Result<Option<String>> {
        let app = macos::bundle_root_from_exe(exe).context("Missing application bundle")?;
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
        Ok(if signing_team(&std::env::current_exe()?)?.is_some() {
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

        let exe = std::env::current_exe()?;
        let team = signing_team(&exe)?.context("No signing team")?;
        let mac = stage_zip(download, &exe, &crate::paths::user_data_dir()?, team)?;
        mac.apply_sync().map_err(anyhow::Error::msg)?;
        let _ = fs::remove_file(&download.path);
        Ok("restart")
    }

    fn stage_zip(
        download: &Download,
        exe: &Path,
        profile: &Path,
        team: String,
    ) -> Result<MacPlatform> {
        let dir = profile.join("launcher-updates").join("rune");
        let mut config = UpdaterConfig::new(APP, crate::APP_VERSION).with_updates_dir(&dir);
        config.app_slug = "a0-launcher".into();
        config.bundle_id = BUNDLE_ID.into();
        config.trust.mac_team = MacTeamPolicy::TeamId(team);
        config.prewarm = false;
        config.auto_check = false;
        config.auto_install_on_ready = false;
        config.install_on_quit = false;
        let mac = MacPlatform::from_bundle(
            exe,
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
        Ok(mac)
    }

    // Exercise the packaged ZIP as a same-version reinstall. Both the baseline
    // and the updater's state live under a fresh temporary root.
    #[test]
    #[ignore = "requires a freshly built native macOS update ZIP and Rune receipt"]
    fn packaged_macos_upgrade() -> Result<()> {
        use macos::receipt::{file_id, read_installed_receipt, read_staged_receipt};

        let arch = update_arch()?;
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("dist/desktop/macos")
            .join(arch);
        let receipt: Value =
            serde_json::from_slice(&fs::read(root.join("a0-launcher.bundle.json"))?)?;
        ensure!(receipt["app_id"] == BUNDLE_ID && receipt["version"] == crate::APP_VERSION);
        let notarized = receipt["notarized"]
            .as_bool()
            .context("Missing notary status")?;
        let zip = receipt["artifacts"]
            .as_array()
            .context("Missing artifacts")?
            .iter()
            .find(|item| item["format"] == "app-zip")
            .context("Missing update ZIP")?;
        let source = Path::new(zip["path"].as_str().context("Missing ZIP path")?);
        ensure!(source.parent() == Some(&root) && source.symlink_metadata()?.is_file());

        let scratch = tempfile::tempdir()?;
        let profile = scratch.path().canonicalize()?;
        let updates = profile.join("launcher-updates");
        fs::create_dir(&updates)?;
        let version = crate::APP_VERSION;
        let public = version.strip_suffix(".0").unwrap_or(version);
        let download = Download {
            mode: "macos-zip".into(),
            version: version.into(),
            path: updates.join(format!("a0-launcher-{public}-macos-{arch}-update.zip")),
            size: zip["bytes"].as_u64().context("Missing ZIP size")?,
            sha256: zip["sha256"]
                .as_str()
                .context("Missing ZIP checksum")?
                .into(),
        };
        fs::copy(source, &download.path)?;
        download.validate_path(&profile)?;
        download.verify(&download.path)?;
        let install = profile.join("Applications");
        macos::bundle::unpack_zip(&download.path, &install).map_err(anyhow::Error::msg)?;
        let app = macos::bundle::find_app_bundle(&install).map_err(anyhow::Error::msg)?;
        let exe = app.join("Contents/MacOS/a0-launcher");
        ensure!(exe.canonicalize()? == exe && exe.is_file());
        let original = file_id(&exe).context("Missing baseline executable")?;
        let team = signing_team(&exe)?;
        let state = updates.join("rune");

        // A bad path or an unrelated staging error must not pass a trust check.
        let reject = |expected: String| -> Result<()> {
            let error = stage_zip(&download, &exe, &profile, expected)
                .err()
                .context("Rune accepted an untrusted package")?;
            let reason = error.to_string();
            ensure!(
                reason.starts_with("update code signature verification failed:")
                    || reason.starts_with("Gatekeeper rejected update:"),
                "Unexpected staging error: {reason}"
            );
            ensure!(file_id(&exe) == Some(original));
            ensure!(
                read_staged_receipt(&state).is_none() && read_installed_receipt(&state).is_none()
            );
            Ok(())
        };
        let wrong = if team.as_deref() == Some("WRONGTEAM1") {
            "WRONGTEAM2"
        } else {
            "WRONGTEAM1"
        };
        reject(wrong.into())?;
        let Some(team) = team else {
            ensure!(!notarized);
            println!("Rune refused the ad hoc ZIP and preserved the disposable app.");
            return Ok(());
        };
        if !notarized {
            reject(team)?;
            println!("Rune refused both wrong-team and unnotarized same-team staging.");
            return Ok(());
        }

        let mac = stage_zip(&download, &exe, &profile, team)?;
        ensure!(file_id(&exe) == Some(original));
        mac.apply_sync().map_err(anyhow::Error::msg)?;
        let installed = read_installed_receipt(&state).context("No installation receipt")?;
        ensure!(installed.version == version && installed.sha256 == download.sha256);
        ensure!(
            file_id(&exe) == Some((installed.dev, installed.ino))
                && file_id(&exe) != Some(original)
        );
        ensure!(read_staged_receipt(&state).is_none());
        let result = std::process::Command::new(&exe).arg("--version").output()?;
        ensure!(result.status.success());
        ensure!(
            String::from_utf8(result.stdout)?.trim() == format!("a0-launcher {version} (stable)")
        );
        println!(
            "Rune refused the wrong team and replaced the disposable app with the notarized ZIP."
        );
        Ok(())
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
        config::UpdaterConfig,
        linux::{LinuxUpdateConfig, appimage, detect, env},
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
        replace(download, &image, &appdir, |command| {
            command.spawn()?;
            Ok(())
        })?;
        Ok("quit")
    }

    fn replace(
        download: &Download,
        image: &Path,
        appdir: &Path,
        relaunch: impl FnOnce(&mut Command) -> Result<()>,
    ) -> Result<()> {
        let parent = image.parent().context("Missing AppImage directory")?;
        let mut tx = BundleTx::new(image);
        tx.acquire_lock(false)?;
        let parent_id = appimage::check_writable(image).map_err(anyhow::Error::msg)?;
        let old = image.symlink_metadata()?;
        let stage = tempfile::tempdir_in(parent)?;
        let next = stage.path().join("Launcher.AppImage");
        fs::copy(&download.path, &next)?;
        let mode = appimage::sanitize_exec_mode(old.mode());
        fs::set_permissions(&next, fs::Permissions::from_mode(mode))?;
        File::open(&next)?.sync_all()?;
        download.verify(&next)?;
        // Let Rune verify that the staged executable actually starts, and
        // that it identifies itself as this release, before swapping files.
        let mut config = UpdaterConfig::new(crate::TITLE, crate::APP_VERSION);
        config.app_slug = env!("CARGO_PKG_NAME").into();
        config.prewarm = false;
        let extracted = appimage::verify_version(
            &next,
            stage.path(),
            &LinuxUpdateConfig::from_updater(&config),
            &download.version,
            false,
        )
        .map_err(anyhow::Error::msg)?;
        download.verify(&next)?;
        ensure!(appimage::check_writable(image).map_err(anyhow::Error::msg)? == parent_id);
        let current = image.symlink_metadata()?;
        ensure!(old.dev() == current.dev() && old.ino() == current.ino());
        tx.swap(&next)?;

        let launch = || -> Result<()> {
            download.verify(image)?;
            appimage::validate_appimage_header(image).map_err(anyhow::Error::msg)?;
            let mut command = Command::new(image);
            env::apply_scrubbed_env(&mut command, Some(appdir), None);
            crate::desktop::restore_session_backends(&mut command);
            if extracted {
                command.env("APPIMAGE_EXTRACT_AND_RUN", "1");
            } else {
                command.env_remove("APPIMAGE_EXTRACT_AND_RUN");
            }
            command
                .current_dir(parent)
                .env("RUNE_RELAUNCH_AFTER", std::process::id().to_string())
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            relaunch(&mut command)
        };
        if let Err(error) = launch() {
            if tx.rollback().is_err() {
                let _ = stage.keep();
            }
            return Err(error);
        }
        tx.mark_verified()?;
        // The replacement is already waiting on our PID. A failure to
        // unlink the old backup must not leave two launchers running.
        if tx.commit().is_err() {
            let _ = stage.keep();
            eprintln!("[launcher] AppImage updated, previous copy retained.");
        }
        // The current AppImage may be the staged file, including via a
        // symlinked parent. Never unlink our newly installed executable.
        if let (Ok(live), Ok(staged)) = (image.metadata(), download.path.metadata())
            && (live.dev(), live.ino()) != (staged.dev(), staged.ino())
            && fs::remove_file(&download.path).is_ok()
            && let Some(dir) = download.path.parent()
            && retry_dir(dir)
        {
            let _ = fs::remove_dir(dir);
        }
        Ok(())
    }

    // The fork's native package job invokes this explicitly after bundling.
    // Only copies in a private directory are swapped, executed or removed.
    #[test]
    #[ignore = "requires a freshly built native AppImage and Rune receipt"]
    fn packaged_appimage_upgrade() -> Result<()> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("dist/desktop/linux")
            .join(update_arch()?);
        let receipt: Value =
            serde_json::from_slice(&fs::read(root.join("a0-launcher.bundle.json"))?)?;
        let artifact = receipt["artifacts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["format"] == "appimage")
            .unwrap();
        let source = Path::new(artifact["path"].as_str().unwrap());
        ensure!(source.parent() == Some(&root) && source.symlink_metadata()?.is_file());
        let dir = tempfile::tempdir()?;
        let image = dir.path().join("a0-launcher-test.AppImage");
        let appdir = dir.path().join("old-appdir");
        fs::create_dir(&appdir)?;
        fs::write(&image, b"previous installation")?;
        fs::set_permissions(&image, fs::Permissions::from_mode(0o700))?;
        let download = Download {
            mode: "linux-appimage".into(),
            version: receipt["version"].as_str().unwrap().into(),
            path: dir.path().join("verified-download.AppImage"),
            size: artifact["bytes"].as_u64().unwrap(),
            sha256: artifact["sha256"].as_str().unwrap().into(),
        };
        fs::copy(source, &download.path)?;
        let mut swapped = false;
        let failed = replace(&download, &image, &appdir, |_| {
            swapped = true;
            anyhow::bail!("Simulated relaunch failure")
        });
        assert!(
            swapped && failed.is_err(),
            "Expected failure after swap, got {failed:?}"
        );
        assert_eq!(fs::read(&image)?, b"previous installation");
        download.verify(&download.path)?;
        replace(&download, &image, &appdir, |command| {
            let result = command.arg("--version").stdout(Stdio::piped()).output()?;
            ensure!(result.status.success());
            ensure!(
                String::from_utf8(result.stdout)?.trim()
                    == format!("a0-launcher {} (stable)", download.version)
            );
            Ok(())
        })?;
        download.verify(&image)?;
        assert!(!download.path.exists());
        Ok(())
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
        let arch = update_arch()?;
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
        let retry = root.join("retry-9ad24e67-278c-4115-8d76-924e37ea7fb0");
        fs::create_dir(&retry)?;
        artifact.path = retry.join(artifact.path.file_name().unwrap());
        assert!(artifact.validate_path(profile.path()).is_err());
        artifact.mode = "linux-appimage".into();
        let image = format!("a0-launcher-1.11-linux-{arch}.AppImage");
        artifact.path = retry.join(&image);
        artifact.validate_path(profile.path())?;
        artifact.path = retry.join("..").join(&image);
        assert!(artifact.validate_path(profile.path()).is_err());
        artifact.path = profile.path().join("outside.zip");
        assert!(artifact.validate_path(profile.path()).is_err());
        Ok(())
    }
}
