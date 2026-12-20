//! Runtime Setup is opt-in. Preserve an existing runtime when possible and
//! remember a different one only after its exact endpoint answers Docker.
use super::{Operation, Service, error, public_error, text};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{path::Path, time::Duration};
use tokio::io::AsyncWriteExt;

// Only compare these fields with a fresh worker assessment. Never run a
// command, choose a package manager or select a distro from the request.
pub(crate) fn setup_target(runtime: &Value) -> Value {
    json!({
        "state":text(&runtime["state"]),
        "mode":text(&runtime["mode"]),
        "distro":text(&runtime["distro"]),
        "packageManager":text(&runtime["packageManager"]),
        "requiresAdmin":runtime["requiresAdmin"] == true,
        "requiresRestart":runtime["requiresRestart"] == true
    })
}

pub(super) enum Setup {
    Reviewed(Value),
    // Available only after selectRuntimeEndpoint verifies the picker entry.
    SelectedDesktop,
}

impl Setup {
    pub(super) fn reviewed(body: Value) -> Result<Self> {
        ensure!(
            matches!(
                text(&body["state"]),
                "engine_stopped" | "not_provisioned" | "needs_group_membership"
            ) && body == setup_target(&body),
            error(
                "INVALID_RUNTIME_TARGET",
                "Review Runtime Setup before continuing."
            )
        );
        Ok(Self::Reviewed(body))
    }

    fn check(&self, assessment: &Value) -> Result<()> {
        match self {
            Self::SelectedDesktop => ensure!(
                assessment["state"] == "engine_stopped" && assessment["mode"] == "docker_desktop",
                error(
                    "RUNTIME_ENDPOINT_UNAVAILABLE",
                    "Selected runtime is not available."
                )
            ),
            Self::Reviewed(target) => ensure!(
                assessment["state"] == "ready" || *target == setup_target(assessment),
                error(
                    "RUNTIME_TARGET_CHANGED",
                    "Runtime Setup changed. Refresh and review the new setup before continuing."
                )
            ),
        }
        Ok(())
    }
}

fn steps(kind: &str) -> &'static [(&'static str, &'static str)] {
    match kind {
        "linux" => &[
            ("check_runtime", "Checking Docker Engine"),
            ("authorization", "Requesting system authorization"),
            ("install_engine", "Installing Docker Engine"),
            ("start_engine", "Starting Docker Engine"),
            ("check_access", "Checking Docker access"),
            ("ready", "Runtime ready"),
        ],
        "windows_wsl" => &[
            ("check_runtime", "Checking Windows runtime"),
            ("windows_approval", "Requesting Windows approval"),
            ("enable_wsl", "Enabling WSL features"),
            ("follow_up", "Waiting for restart or follow-up"),
            ("install_ubuntu", "Installing Ubuntu"),
            ("prepare_ubuntu", "Preparing Ubuntu"),
            ("install_engine", "Installing Docker Engine in WSL"),
            ("start_wsl_engine", "Starting Docker Engine in WSL"),
            ("start_bridge", "Starting local Docker bridge"),
            ("ready", "Runtime ready"),
        ],
        "docker_desktop" => &[
            (
                "desktop_stopped",
                "Docker Desktop is installed but not running",
            ),
            ("start_desktop", "Starting Docker Desktop"),
            ("wait_desktop", "Waiting for Docker Desktop"),
            ("ready", "Runtime ready"),
        ],
        "macos_colima" => &[
            ("find_components", "Finding runtime components"),
            ("prepare_client", "Preparing Docker client"),
            ("download_components", "Downloading runtime components"),
            ("install_components", "Installing runtime components"),
            ("start_runtime", "Starting Agent Zero runtime"),
            ("verify_runtime", "Checking Docker Engine"),
            ("ready", "Runtime ready"),
        ],
        _ => &[
            ("check_runtime", "Checking runtime"),
            ("setup_runtime", "Runtime Setup"),
            ("ready", "Runtime ready"),
        ],
    }
}

fn platform_kind() -> &'static str {
    if cfg!(windows) {
        "windows_wsl"
    } else if cfg!(target_os = "macos") {
        "macos_colima"
    } else {
        "linux"
    }
}
pub(crate) fn step_patch(kind: &str, phase: &str, status: &str) -> Value {
    let labels = steps(kind);
    let active = labels
        .iter()
        .position(|(id, _)| *id == phase)
        .unwrap_or_default();
    Value::Array(
        labels
            .iter()
            .enumerate()
            .map(|(index, (key, label))| {
                let status = if status == "completed" || phase == "ready" || index < active {
                    "done"
                } else if index == active {
                    status
                } else {
                    "pending"
                };
                json!({"id":key,"label":label,"status":status})
            })
            .collect(),
    )
}
impl Operation {
    pub(super) fn runtime_progress(&self, message: &str, progress: Option<f64>, phase: &str) {
        let previous = self.snapshot();
        let detail = if message.trim().is_empty() {
            text(&previous["message"])
        } else {
            message.trim()
        };
        let phase = if phase.is_empty() {
            text(&previous["phase"])
        } else {
            phase
        };
        let desktop = matches!(phase, "desktop_stopped" | "start_desktop" | "wait_desktop")
            || previous["steps"][0]["id"] == "desktop_stopped";
        let kind = if desktop {
            "docker_desktop"
        } else {
            platform_kind()
        };
        self.progress(json!({
            "headline":"Setup Agent Zero","detail":detail,"message":detail,
            "progress":progress.map(|n|n.clamp(0.,100.)),"phase":phase,
            "steps":step_patch(kind,phase,"running"),
            "indeterminate":progress.is_none()
        }));
    }
    fn setup_failed(&self, e: &anyhow::Error) {
        let previous = self.snapshot();
        let message = public_error(e)["message"].clone();
        let kind = if previous["steps"][0]["id"] == "desktop_stopped" {
            "docker_desktop"
        } else {
            platform_kind()
        };
        self.progress(json!({"message":message,"detail":message,"steps":step_patch(kind,text(&previous["phase"]),"failed")}));
    }
    pub(super) fn pull_progress(&self, event: &Value, suffix: &str) {
        let previous = self.snapshot();
        let download = event["downloadProgress"]
            .as_f64()
            .map(|n| n.clamp(0., 100.));
        let extract = event["extractProgress"].as_f64().map(|n| n.clamp(0., 100.));
        let extracting = download == Some(100.);
        let message = format!(
            "{}{suffix}",
            if extracting {
                "Extracting"
            } else {
                "Downloading"
            }
        );
        let same = previous["message"] == message && previous["progressStartedAt"].is_string();
        let fraction = if extracting { extract } else { download };
        self.progress(json!({
            "message":message,"progress":fraction,"downloadProgress":download,"extractProgress":extract,
            "progressStartedAt":if same{previous["progressStartedAt"].clone()}else{super::now().into()},
            "progressStartValue":if same{previous["progressStartValue"].clone()}else{json!(fraction)},
            "canCancel":true
        }));
    }
}

fn approved(url: &reqwest::Url, sha: &str) -> bool {
    if url.scheme() != "https"
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return false;
    }
    match url.host_str() {
        Some("desktop.docker.com") => {
            url.path().starts_with("/win/main/") || url.path().starts_with("/mac/main/")
        }
        Some("download.docker.com") => {
            url.path().starts_with("/mac/static/stable/")
                && sha.len() == 64
                && sha.bytes().all(|b| b.is_ascii_hexdigit())
        }
        Some(
            "github.com"
            | "cloud-images.ubuntu.com"
            | "release-assets.githubusercontent.com"
            | "objects.githubusercontent.com",
        ) => sha.len() == 64 && sha.bytes().all(|b| b.is_ascii_hexdigit()),
        _ => false,
    }
}
async fn transfer(
    url: &str,
    path: &Path,
    sha: &str,
    max_bytes: u64,
    op: Option<&Operation>,
) -> Result<()> {
    let mut address = reqwest::Url::parse(url)?;
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_gzip()
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(30 * 60))
        .build()?;
    let mut hops = 0;
    let mut response = loop {
        ensure!(approved(&address, sha), "Invalid runtime download source");
        let response = client
            .get(address.clone())
            .header("User-Agent", "A0-Launcher")
            .header("Accept", "application/octet-stream")
            .send()
            .await?;
        if response.status() == 200 {
            break response;
        }
        ensure!(
            hops < 4 && response.status().is_redirection(),
            error(
                "DOWNLOAD_FAILED",
                "Unable to download the runtime component."
            )
        );
        let next = address.join(
            response
                .headers()
                .get("Location")
                .context("Missing redirect")?
                .to_str()?,
        )?;
        ensure!(
            address.host_str() == next.host_str()
                || (address.host_str() == Some("github.com")
                    && matches!(
                        next.host_str(),
                        Some(
                            "release-assets.githubusercontent.com"
                                | "objects.githubusercontent.com"
                        )
                    ))
        );
        address = next;
        hops += 1;
    };
    let total = response.content_length();
    ensure!(total.is_none_or(|v| v > 0 && v <= max_bytes));
    let dir = path.parent().context("Missing component directory")?;
    tokio::fs::create_dir_all(dir).await?;
    let temp = tempfile::NamedTempFile::new_in(dir)?;
    let mut writer = tokio::fs::File::from_std(temp.reopen()?);
    let mut hash = Sha256::new();
    let mut received = 0;
    let mut last = 0;
    while let Some(chunk) = response.chunk().await? {
        received += chunk.len() as u64;
        ensure!(received <= max_bytes);
        writer.write_all(&chunk).await?;
        hash.update(&chunk);
        if let (Some(total), Some(op)) = (total, op) {
            let percent = received * 100 / total;
            if percent > last {
                op.runtime_progress("", Some(percent as f64), "");
                last = percent;
            }
        }
    }
    ensure!(received > 0 && total.is_none_or(|t| t == received));
    ensure!(
        sha.is_empty() || hex::encode(hash.finalize()).eq_ignore_ascii_case(sha),
        error(
            "CHECKSUM_MISMATCH",
            "Downloaded component failed verification."
        )
    );
    writer.flush().await?;
    writer.sync_all().await?;
    drop(writer);
    if op.is_some() {
        temp.persist(path)?;
    } else {
        temp.persist_noclobber(path)?;
    }
    Ok(())
}

#[cfg(any(target_os = "macos", windows))]
pub(super) async fn download(
    url: &str,
    target: &Path,
    sha256: &str,
    max_bytes: u64,
    op: &Operation,
) -> Result<()> {
    tokio::select! {
        biased;
        _=op.cancel.cancelled()=>Err(error("OP_CANCELED","Canceled")),
        result=transfer(url,target,sha256,max_bytes,Some(op))=>result
    }
}

impl Service {
    pub(super) async fn install_docker_desktop(&self) -> Result<Value> {
        if cfg!(target_os = "linux") {
            self.native(
                "openExternal",
                json!({"url":"https://docs.docker.com/engine/install/"}),
            )
            .await?;
            return Ok(json!({"started":true,"openedDocs":true}));
        }
        let arm = crate::updater::update_arch()? == "arm64";
        let arch = if arm { "arm64" } else { "amd64" };
        let (source, file, kind) = if cfg!(windows) {
            (
                format!("win/main/{arch}/Docker%20Desktop%20Installer.exe"),
                "Docker-Desktop-Installer",
                "exe",
            )
        } else {
            (format!("mac/main/{arch}/Docker.dmg"), "Docker", "dmg")
        };
        let mut path = self.downloads.join(format!("{file}.{kind}"));
        if path.try_exists()? {
            path = self
                .downloads
                .join(format!("{file}-{}.{kind}", uuid::Uuid::new_v4()));
        }
        transfer(
            &format!("https://desktop.docker.com/{source}"),
            &path,
            "",
            2 * 1024 * 1024 * 1024,
            None,
        )
        .await?;
        ensure!(self.native("openPath", json!({"path":path})).await? == true);
        Ok(json!({"started":true,"installerPath":path,"installerType":kind}))
    }

    async fn resume_marker(&self, assessment: Option<&Value>) -> Result<()> {
        if let Some(assessment) = assessment {
            self.store(
                "writeRuntimeSetupResume",
                json!([{"reason":text(&assessment["mode"])}]),
            )
            .await?;
            if assessment["requiresRestart"] != true {
                return Ok(());
            }
        } else {
            self.store("clearRuntimeSetupResume", json!([])).await?;
        }
        #[cfg(windows)]
        {
            let mut cmd = super::command("reg.exe");
            cmd.args([
                if assessment.is_some() {
                    "add"
                } else {
                    "delete"
                },
                r"HKCU\Software\Microsoft\Windows\CurrentVersion\RunOnce",
                "/v",
                "AgentZeroLauncherResumeRuntimeSetup",
            ]);
            if assessment.is_some() {
                let exe = self
                    .executable
                    .to_str()
                    .context("Invalid Launcher executable")?;
                ensure!(self.executable.is_absolute() && !exe.contains(['"', '\0', '\r', '\n']));
                cmd.args([
                    "/t",
                    "REG_SZ",
                    "/d",
                    &format!("\"{exe}\" --a0-resume-runtime-setup"),
                ]);
            }
            let _ = super::run(cmd.arg("/f"), Duration::from_secs(15), 4096).await;
        }
        Ok(())
    }

    async fn setup(&self, request: &Setup, op: &Operation) -> Result<()> {
        op.runtime_progress("Checking runtime", None, "check_runtime");
        let targeted = matches!(request, Setup::SelectedDesktop);
        // A fresh discovery lets an already running daemon win before provisioning.
        let assessment = if targeted {
            self.platform_assessment(true).await?
        } else {
            let env = self.discover(true).await?;
            self.assess_runtime(&env).await
        };
        let state = text(&assessment["state"]);
        let mode = text(&assessment["mode"]);
        request.check(&assessment)?;
        let detail = text(&assessment["detail"]);
        op.runtime_progress(
            detail,
            None,
            if mode == "docker_desktop" {
                "desktop_stopped"
            } else {
                "check_runtime"
            },
        );
        match state {
            "ready" => {}
            "engine_stopped" | "not_provisioned" | "needs_group_membership" => {
                let result = self.platform_provision(&assessment, op).await?;
                if !targeted && let Some(message) = result["detail"].as_str() {
                    self.resume_marker(Some(&assessment)).await?;
                    op.runtime_progress(
                        message,
                        Some(100.),
                        if result["state"] == "needs_followup" {
                            "follow_up"
                        } else {
                            "ready"
                        },
                    );
                    return Ok(());
                }
                self.remember_started_runtime(&result["endpoint"], targeted)
                    .await?;
            }
            "needs_relogin" => {
                return Err(error(
                    "RUNTIME_NEEDS_RELOGIN",
                    "Log out and back in once, then return here.",
                ));
            }
            "manual_install" => return Err(error("RUNTIME_MANUAL_INSTALL", detail)),
            _ => {
                return Err(error(
                    "RUNTIME_UNSUPPORTED",
                    if detail.is_empty() {
                        "Automatic Runtime Setup is unavailable."
                    } else {
                        detail
                    },
                ));
            }
        }
        self.resume_marker(None).await?;
        op.runtime_progress("Runtime ready", Some(100.), "ready");
        Ok(())
    }
    pub(super) fn provision_runtime(&self, request: Setup) -> Result<Value> {
        self.operation("runtime_setup", "", "", move |app, op| async move {
            let result = app.setup(&request, &op).await;
            if let Err(e) = &result {
                op.setup_failed(e);
            }
            app.reset_discovery();
            result
        })
    }
    async fn prepare_wsl_resume_removal(&self) -> Result<bool> {
        let marker = self.store("readRuntimeSetupResume", json!([])).await?;
        if marker["pending"] != true || marker["reason"] != "wsl_feature" {
            return Ok(false);
        }
        // Legacy profiles may only record local intent in the marker.
        self.store("writeOnboarding", json!(["local"])).await?;
        Ok(true)
    }

    pub(super) async fn defer_runtime_setup(&self) -> Result<Value> {
        self.require_idle()?;
        if self.prepare_wsl_resume_removal().await? {
            self.resume_marker(None).await?;
        }
        Ok(json!({"deferred":true}))
    }

    async fn take_runtime_resume(&self, run_once: bool) -> Option<Setup> {
        if self.smoke || !run_once {
            return None;
        }
        if !self.prepare_wsl_resume_removal().await.ok()? {
            return None;
        }
        // Windows consumes RunOnce on launch. Consume our marker before doing
        // any work too. Existing distros always need a separate review.
        let consumed = self
            .store("clearRuntimeSetupResume", json!([]))
            .await
            .ok()?;
        (consumed == true).then(|| {
            Setup::Reviewed(setup_target(
                &json!({"state":"not_provisioned","mode":"wsl_distribution"}),
            ))
        })
    }

    pub(super) fn resume_runtime_setup(&self) {
        let run_once =
            cfg!(windows) && std::env::args_os().any(|arg| arg == "--a0-resume-runtime-setup");
        let app = self.clone();
        self.spawn(async move {
            if let Some(request) = app.take_runtime_resume(run_once).await {
                let _ = app.provision_runtime(request);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setup_requires_the_exact_reviewed_operation_and_target() {
        let current = json!({"mode":"wsl_engine","state":"not_provisioned","distro":"Ubuntu"});
        let reviewed = setup_target(&current);
        let request = Setup::reviewed(reviewed.clone()).unwrap();
        assert!(request.check(&current).is_ok());
        for (key, changed) in [
            ("distro", json!("Work")),
            ("mode", json!("wsl_bridge_dependency")),
            ("state", json!("engine_stopped")),
            ("requiresAdmin", json!(true)),
            ("requiresRestart", json!(true)),
            ("packageManager", json!("apt")),
        ] {
            let mut updated = current.clone();
            updated[key] = changed;
            assert!(request.check(&updated).is_err(), "{key}");
        }
        let desktop = json!({"state":"engine_stopped","mode":"docker_desktop"});
        assert!(request.check(&desktop).is_err());
        assert!(Setup::SelectedDesktop.check(&desktop).is_ok());
        assert!(Setup::SelectedDesktop.check(&current).is_err());
        assert!(Setup::reviewed(json!({})).is_err());
        let mut extra = reviewed;
        extra["targetRuntimeEndpointId"] = "unverified".into();
        assert!(Setup::reviewed(extra).is_err());
    }

    #[tokio::test]
    async fn only_run_once_can_continue_wsl_features_into_one_new_ubuntu_import() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let app = Service::fixture(dir.path());
        app.store("writeRuntimeSetupResume", json!([{"reason":"wsl_engine"}]))
            .await?;
        assert!(app.take_runtime_resume(true).await.is_none());
        app.store("writeRuntimeSetupResume", json!([{"reason":"wsl_feature"}]))
            .await?;
        assert!(app.take_runtime_resume(false).await.is_none());
        let resume = app.take_runtime_resume(true).await.unwrap();
        assert!(app.take_runtime_resume(true).await.is_none());
        assert_eq!(app.store("readOnboarding", json!([])).await?, "local");
        resume.check(&json!({"mode":"wsl_distribution","state":"not_provisioned"}))?;
        for mode in [
            "wsl_feature",
            "wsl_engine",
            "wsl_bridge_dependency",
            "docker_desktop",
        ] {
            assert!(
                resume
                    .check(&json!({"state":"not_provisioned","mode":mode,"distro":"Work"}))
                    .is_err()
            );
        }
        Ok(())
    }

    // Never run the registry cleanup against a Windows developer's RunOnce key.
    #[cfg(not(windows))]
    #[tokio::test]
    async fn back_revokes_only_the_pending_windows_feature_handoff() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let app = Service::fixture(dir.path());
        let action = "docker-manager:deferRuntimeSetup";
        app.store("writeRuntimeSetupResume", json!([{"reason":"wsl_feature"}]))
            .await?;
        assert!(
            app.invoke("main", action, json!({"reason":"other"}))
                .await
                .is_err()
        );
        assert_eq!(
            app.store("readRuntimeSetupResume", json!([])).await?["pending"],
            true
        );
        for _ in 0..2 {
            assert_eq!(
                app.invoke("main", action, json!({})).await?["deferred"],
                true
            );
        }
        assert!(app.take_runtime_resume(true).await.is_none());
        assert_eq!(app.store("readOnboarding", json!([])).await?, "local");
        Ok(())
    }
}
