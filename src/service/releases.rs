//! One lookup supplies both the same-version UI and Launcher update check.
//! Selecting and staging an asset never grants permission to install it.
mod assets;
mod content;
use super::{Service, auth, text};
use anyhow::{Context, Result, bail, ensure};
use semver::Version;
use serde_json::{Value, json};
use std::{
    cell::{Cell, RefCell},
    path::{Path, PathBuf},
    time::Duration,
};

#[derive(Default)]
pub(super) struct Updates {
    status: RefCell<Value>,
    release: RefCell<Value>,
    staged: RefCell<Option<assets::Download>>,
    content: RefCell<Option<(PathBuf, String)>>,
    busy: Cell<bool>,
    handoff: Cell<bool>,
}

pub(super) fn repository(root: &Path, packaged: bool) -> String {
    let embedded = std::fs::read(root.join("shell/build-info.json"))
        .ok()
        .and_then(|data| serde_json::from_slice::<Value>(&data).ok())
        .map(|v| text(&v["githubRepo"]).to_owned());
    let development = (!packaged)
        .then(|| std::env::var("A0_LAUNCHER_GITHUB_REPO").ok())
        .flatten();
    for value in development.into_iter().chain(embedded) {
        let raw = value.trim();
        let name = raw.strip_suffix(".git").unwrap_or(raw);
        let name = name.strip_prefix("git@github.com:").unwrap_or(name);
        let url = auth::http(name);
        let name = match &url {
            Some(u) if u.host_str() == Some("github.com") => u.path().trim_start_matches('/'),
            _ => name,
        };
        let Some((owner, repo)) = name.split_once('/') else {
            continue;
        };
        if !owner.is_empty()
            && owner
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-')
            && !matches!(repo, "" | "." | "..")
            && repo
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
        {
            return name.into();
        }
    }
    "TerminallyLazy/a0-launcher".into()
}
pub(super) fn version(value: &str) -> Result<Version> {
    let raw = value
        .trim()
        .strip_prefix(['v', 'V'])
        .unwrap_or(value.trim());
    ensure!(raw.bytes().all(|c| c.is_ascii_digit() || c == b'.'));
    let normalized = if raw.matches('.').count() == 1 {
        format!("{raw}.0")
    } else {
        raw.into()
    };
    Ok(Version::parse(&normalized)?)
}
pub(crate) fn tag(value: &str) -> Result<String> {
    let v = version(value)?;
    Ok(if v.patch == 0 {
        format!("v{}.{}", v.major, v.minor)
    } else {
        format!("v{v}")
    })
}
fn debug_tag(body: &Value, current: &str) -> Result<String> {
    match body.get("version") {
        None => tag(current),
        Some(Value::String(s)) if s.trim().is_empty() => tag(current),
        Some(Value::String(s)) => tag(s),
        _ => bail!("Expected a Launcher version"),
    }
}
async fn get_release(repo: &str, target: &str, explicit: bool) -> Result<Value> {
    let endpoint = if target.is_empty() {
        "latest".to_string()
    } else {
        format!("tags/{}", tag(target)?)
    };
    let response = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(if explicit { 15 } else { 4 }))
        .build()?
        .get(format!(
            "https://api.github.com/repos/{repo}/releases/{endpoint}"
        ))
        .header("Accept", "application/vnd.github+json")
        .header("User-Agent", "Agent-Zero-Launcher")
        .send()
        .await?;
    let status = response.status();
    ensure!(status.is_success() || (target.is_empty() && status == reqwest::StatusCode::NOT_FOUND));
    let body = super::read_bounded(response, 1024 * 1024).await?;
    eligible_release(status, target, serde_json::from_slice(&body)?)
}

fn eligible_release(status: reqwest::StatusCode, target: &str, release: Value) -> Result<Value> {
    if status == reqwest::StatusCode::NOT_FOUND {
        ensure!(target.is_empty() && release["message"] == "Not Found");
        return Ok(Value::Null);
    }
    let name = text(&release["tag_name"]);
    ensure!(
        status.is_success()
            && !name.trim().is_empty()
            && release["draft"].is_boolean()
            && release["prerelease"].is_boolean()
            && release["assets"].is_array(),
        "Incomplete Launcher release metadata"
    );
    if tag(name).is_ok_and(|canonical| canonical == name)
        && (target.is_empty() || name == target)
        && release["draft"] == false
        && release["prerelease"] == false
    {
        return Ok(release);
    }
    if target.is_empty() {
        return Ok(Value::Null);
    }
    bail!("Not a stable Launcher release")
}

fn prompt(mode: &str, tag: &str) -> Result<(&'static str, String)> {
    Ok(match mode{
        "macos-zip"=>("Install and restart",format!("Replace Launcher with {tag} and restart? The app must have the same signing team.")),
        "macos-dmg"=>("Open disk image","Open the verified disk image and quit Launcher? Drag the app into Applications, then open it.".into()),
        "windows-installer"=>("Open installer","Open the installer and quit Launcher? Its GitHub checksum matches. The installer may be unsigned.".into()),
        "linux-appimage"=>("Install and restart","Replace the current AppImage and restart? Its GitHub checksum matches. The AppImage may be unsigned.".into()),
        "linux-manual"=>("Show AppImage","Show the verified AppImage and quit Launcher? The AppImage may be unsigned. Move it to your preferred folder and run it there.".into()),
        _=>bail!("Unknown installation mode")
    })
}

impl Service {
    fn update_info(&self, state: &str, message: &str, extra: Value) -> Value {
        let mut info = json!({"state":state,"version":text(&self.updates.release.borrow()["tag_name"]),
            "message":message,"readyToContinue":self.updates.content.borrow().is_some()});
        if let Some(data) = extra.as_object() {
            info.as_object_mut().unwrap().extend(data.clone());
        }
        *self.updates.status.borrow_mut() = info.clone();
        self.post("startup.update", info.clone());
        if self.showing.get() {
            self.publish("launcher-update-status", info.clone());
            if state == "update-available" {
                self.publish("launcher-update-available", info.clone());
            }
        }
        info["ok"] = json!(!matches!(state, "error" | "disabled"));
        info["status"] = json!(state);
        info
    }
    async fn show_content(&self) -> Result<Value> {
        let Some((path, _)) = self.updates.content.borrow().clone() else {
            return Ok(json!({"ok":false}));
        };
        if self.showing.replace(true) {
            return Ok(json!({"ok":false}));
        }
        if let Err(e) = self.native("startup.open", json!({"root":path})).await {
            self.showing.set(false);
            self.post(
                "startup.error",
                json!({"message":"Cannot load the Launcher interface."}),
            );
            return Err(e);
        }
        if !self.smoke {
            self.on_dashboard_open();
        }
        Ok(json!({"ok":true}))
    }
    fn check_release(&self, release: Value, force: bool) -> Result<Value> {
        self.updates.staged.borrow_mut().take();
        if release.is_null() {
            // A missing or incompatible latest release does not disable the
            // packaged updater. The user may still choose a specific tag.
            *self.updates.release.borrow_mut() = Value::Null;
            return Ok(self.update_info(
                "no-release",
                "No compatible Launcher update was found.",
                Value::Null,
            ));
        }
        let name = text(&release["tag_name"]).to_owned();
        *self.updates.release.borrow_mut() = release;
        if !force && version(&name)? <= version(&self.version)? {
            return Ok(self.update_info("up-to-date", "Launcher is up to date.", Value::Null));
        }
        Ok(self.update_info(
            "update-available",
            &format!("Launcher {name} is available."),
            Value::Null,
        ))
    }

    pub(super) async fn start_content(&self) -> Result<()> {
        *self.updates.status.borrow_mut() = json!({"state":"idle"});
        let network = self.packaged && !self.smoke;
        let release = if network {
            self.update_info("checking", "Checking for updates…", Value::Null);
            get_release(&self.repo, "", false).await
        } else {
            Ok(Value::Null)
        };
        let content = self.resolve_content(release.as_ref().ok()).await?;
        *self.updates.content.borrow_mut() = Some(content);
        if network {
            let check = release.and_then(|v| self.check_release(v, false));
            if check.is_err() {
                self.update_info(
                    "error",
                    "Could not check for Launcher updates.",
                    Value::Null,
                );
            }
            if self.updates.status.borrow()["state"] == "update-available" {
                return Ok(());
            }
        } else if !self.smoke {
            self.update_info(
                "disabled",
                "Updates are available in packaged builds.",
                Value::Null,
            );
        }
        self.show_content().await?;
        Ok(())
    }

    fn ready(&self, download: &assets::Download, message: Option<&str>) -> Result<Value> {
        let (button, _) = prompt(&download.mode, &download.asset.version)?;
        let msg = format!("Launcher {} verified.", download.asset.version);
        let mut response = self.update_info(
            "downloaded",
            message.unwrap_or(&msg),
            json!({"progress":1,"button":button}),
        );
        if message.is_some() {
            response["ok"] = false.into();
            response["blocked"] = true.into();
        }
        Ok(response)
    }
    async fn download(&self) -> Result<Value> {
        if self.updates.status.borrow()["state"] != "update-available" {
            return Ok(json!({"ok":false,"status":self.updates.status.borrow()["state"]}));
        }
        let name = text(&self.updates.release.borrow()["tag_name"]).to_owned();
        let progress = |fraction: f64| {
            self.update_info(
                "downloading",
                &format!("Downloading Launcher {name}…"),
                json!({"progress":fraction}),
            );
        };
        progress(0.);
        let caps = self.native("updateCapabilities", Value::Null).await?;
        let mode = text(&caps["mode"]);
        let arch = text(&caps["arch"]);
        let Ok(asset) = assets::installer(&self.updates.release.borrow(), &self.repo, mode, arch)
        else {
            return Ok(self.update_info(
                "error",
                "No verifiable download for this platform.",
                Value::Null,
            ));
        };
        let download = assets::stage(&self.data, mode, arch, asset, progress).await?;
        let result = self.ready(&download, None)?;
        *self.updates.staged.borrow_mut() = Some(download);
        Ok(result)
    }
    async fn install(&self) -> Result<Value> {
        let Some(download) = self.updates.staged.borrow().clone() else {
            return Ok(json!({"ok":false,"status":self.updates.status.borrow()["state"]}));
        };
        if self.updates.status.borrow()["state"] != "downloaded" {
            return Ok(json!({"ok":false,"status":"busy"}));
        }
        let tag = &download.asset.version;
        let blocked = || {
            self.ready(
                &download,
                Some("Save your Docker project changes in Advanced before installing this update."),
            )
        };
        if self.dirty.get() {
            return blocked();
        }
        let (button, message) = prompt(&download.mode, tag)?;
        if self
            .native(
                "confirmUpdate",
                json!({"version":tag,"repo":self.repo,"button":button,"message":message}),
            )
            .await?
            != true
        {
            return self.ready(&download, None);
        }
        self.update_info(
            "installing",
            &format!("Preparing Launcher {tag}…"),
            Value::Null,
        );
        download.verify().await?;
        if self.dirty.get() {
            return blocked();
        }
        self.pause_gateways().await?;
        // CLI maintenance is best-effort for a verified Launcher update.
        let _ = self.update_cli().await;
        if self.dirty.get() {
            self.resume_gateways(false);
            return blocked();
        }
        let result = self
            .native(
                "applyUpdate",
                json!({
                    "mode":download.mode,"path":download.path,"sha256":download.asset.sha256,
                    "size":download.asset.size,"version":version(tag)?.to_string()
                }),
            )
            .await;
        let action = result
            .as_ref()
            .map(|v| text(&v["action"]))
            .unwrap_or_default();
        match action {
            "open" | "show" => {
                let path = if action == "open" {
                    download.path.as_path()
                } else {
                    download.path.parent().context("Invalid path")?
                };
                if self.native("openPath", json!({"path":path})).await.ok()
                    != Some(Value::Bool(true))
                {
                    self.resume_gateways(false);
                    return self.ready(
                        &download,
                        Some(if action == "open" {
                            "Could not open the installer. Try again."
                        } else {
                            "Could not show the AppImage. Try again."
                        }),
                    );
                }
            }
            "restart" | "quit" => {}
            _ => {
                self.resume_gateways(false);
                bail!("Installation failed");
            }
        }
        self.updates.handoff.set(true);
        self.post(
            if action == "restart" {
                "app.restart"
            } else {
                "app.quit"
            },
            Value::Null,
        );
        Ok(json!({"ok":true,"status":"installing","version":tag}))
    }
    pub(super) fn quit_cancelled(&self) {
        if self.updates.handoff.replace(false) {
            self.resume_gateways(false);
            self.update_info(
                "error",
                "Quit cancelled. Save your project and reopen Launcher to finish the update.",
                Value::Null,
            );
        }
    }
    async fn perform_update(&self, action: &str, body: &Value) -> Result<Value> {
        match action {
            "download-launcher-update" => self.download().await,
            "install-launcher-update" => self.install().await,
            "check-launcher-update" | "launcher-debug-reinstall" => {
                let force = action == "launcher-debug-reinstall";
                let target = if force {
                    let Ok(tag) = debug_tag(body, &self.version) else {
                        return Ok(self.update_info(
                            "error",
                            "Enter a Launcher version such as v1.11.",
                            Value::Null,
                        ));
                    };
                    tag
                } else {
                    String::new()
                };
                *self.updates.release.borrow_mut() = Value::Null;
                self.updates.staged.borrow_mut().take();
                self.update_info("checking", "Checking for updates…", Value::Null);
                let result =
                    self.check_release(get_release(&self.repo, &target, true).await?, force)?;
                if force {
                    self.download().await
                } else {
                    Ok(result)
                }
            }
            _ => bail!("Unknown update command"),
        }
    }
    pub(super) async fn update_action(&self, action: &str, body: &Value) -> Result<Value> {
        let current = text(&self.updates.status.borrow()["state"]).to_owned();
        match action {
            "get-launcher-update-status" => return Ok(self.updates.status.borrow().clone()),
            "get-content-version" => {
                return Ok(json!(
                    self.updates
                        .content
                        .borrow()
                        .as_ref()
                        .map(|x| x.1.as_str())
                        .unwrap_or("unknown")
                ));
            }
            "continue-after-launcher-update" => return self.show_content().await,
            _ => {}
        }
        if !self.packaged || self.smoke {
            return Ok(self.update_info(
                "disabled",
                "Updates are available in packaged builds.",
                Value::Null,
            ));
        }
        if current == "installing" || self.updates.busy.replace(true) {
            return Ok(json!({"ok":false,"status":"busy"}));
        }
        let method = match (action, current.as_str()) {
            ("begin-launcher-update", "downloaded") => "install-launcher-update",
            ("begin-launcher-update", "update-available") => "download-launcher-update",
            ("begin-launcher-update", _) => "check-launcher-update",
            _ => action,
        };
        let result = self.perform_update(method, body).await;
        self.updates.busy.set(false);
        Ok(result.unwrap_or_else(|_| {
            let state = text(&self.updates.status.borrow()["state"]).to_owned();
            self.update_info(
                "error",
                match state.as_str() {
                    "checking" => "Could not check for Launcher updates.",
                    "downloading" => "Could not download and verify this release.",
                    "installing" => "Could not install this update. Please try again.",
                    _ => "Launcher update failed.",
                },
                Value::Null,
            )
        }))
    }
    pub(super) fn clean_installer(&self) {
        if cfg!(windows) && self.packaged && !self.smoke {
            let data = self.data.clone();
            let version = self.version.clone();
            tokio::task::spawn_blocking(move || {
                let arch = if cfg!(target_arch = "aarch64") {
                    "arm64"
                } else {
                    "x64"
                };
                let _ = assets::cleanup(&data, &version, arch);
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn latest_release_distinguishes_an_ineligible_tag_from_a_failed_check() -> Result<()> {
        use reqwest::StatusCode;
        let mut record =
            json!({"tag_name":"v0.3.2-test","draft":false,"prerelease":false,"assets":[]});
        assert!(eligible_release(StatusCode::OK, "", record.clone())?.is_null());
        assert!(eligible_release(StatusCode::OK, "v1.11", record.clone()).is_err());
        record["tag_name"] = "v1.11".into();
        assert_eq!(
            eligible_release(StatusCode::OK, "", record.clone())?,
            record
        );
        let missing = json!({"message":"Not Found","status":"404"});
        assert!(eligible_release(StatusCode::NOT_FOUND, "", missing.clone())?.is_null());
        assert!(eligible_release(StatusCode::NOT_FOUND, "v1.11", missing).is_err());
        assert!(eligible_release(StatusCode::NOT_FOUND, "", json!({})).is_err());
        assert!(eligible_release(StatusCode::FORBIDDEN, "", record.clone()).is_err());
        for field in ["tag_name", "draft", "prerelease", "assets"] {
            let mut invalid = record.clone();
            invalid[field] = Value::Null;
            assert!(eligible_release(StatusCode::OK, "", invalid).is_err());
        }
        Ok(())
    }

    #[tokio::test]
    async fn missing_release_keeps_the_guide_and_manual_updates_available() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let service = Service::fixture(dir.path());
        let dev = service
            .update_action("check-launcher-update", &Value::Null)
            .await?;
        assert_eq!(dev["state"], "disabled");
        *service.updates.content.borrow_mut() = Some((dir.path().to_owned(), "v1.11".into()));
        let empty = service.check_release(Value::Null, false)?;
        assert_eq!(empty["state"], "no-release");
        assert_eq!(empty["readyToContinue"], true);
        assert_eq!(empty["ok"], true);
        assert_eq!(service.download().await?["ok"], false);
        let retry = service.check_release(json!({"tag_name":"v1.11"}), false)?;
        assert_eq!(retry["state"], "up-to-date");
        assert_eq!(retry["readyToContinue"], true);
        Ok(())
    }

    #[test]
    fn reinstall_uses_current_version_only_for_missing_or_empty_text() {
        for body in [json!({}), json!({"version":" "})] {
            assert_eq!(debug_tag(&body, "1.11.0").unwrap(), "v1.11");
        }
        assert_eq!(
            debug_tag(&json!({"version":"v1.10.2"}), "1.11.0").unwrap(),
            "v1.10.2"
        );
        for value in [json!(null), json!(11), json!("latest"), json!({})] {
            assert!(debug_tag(&json!({"version":value}), "1.11.0").is_err());
        }
        assert!(
            prompt("linux-manual", "v1.11")
                .unwrap()
                .1
                .contains("unsigned")
        );
    }
}
