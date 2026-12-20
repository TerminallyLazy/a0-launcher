//! Permission requests go through the Rune process that owns the macOS
//! application identity. The connector owns Screen Recording and runtime checks.
use super::{
    Lease, Service, computer_allowed, error, host_access, identity, missing, stopped, text,
};
use crate::service::public_error;
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::{path::Path, rc::Rc, time::Duration};
use tokio::{
    sync::watch,
    time::{Instant, sleep},
};

const RESUME: &str = "resume-computer-use.json";
const RESUME_TTL_MS: i64 = 120_000;
const ACCESSIBILITY_TIMEOUT: Duration = Duration::from_secs(115);
const SETUP: &str = "/gateway/status/computer_use/setup";

pub(super) fn supported(status: &Value) -> bool {
    status["gateway"]["features"]
        .as_array()
        .is_some_and(|features| features.iter().any(|v| v == "computer_use_setup_v1"))
}

fn permission(name: &str, packaged: bool) -> String {
    let launcher = if packaged {
        "Agent Zero Launcher"
    } else {
        "a0-launcher (the Rune development build)"
    };
    let restart = if name == "Microphone" {
        ", then restart Launcher"
    } else {
        ""
    };
    format!("Allow {launcher} in macOS {name} settings{restart}.")
}

pub(super) fn localize(status: &mut Value, packaged: bool) {
    if !cfg!(target_os = "macos") {
        return;
    }
    let Some(setup) = status.pointer_mut(SETUP) else {
        return;
    };
    let name = match text(&setup["state"]).trim().to_ascii_lowercase().as_str() {
        "accessibility_required" => "Accessibility",
        "screen_recording_required" => "Screen Recording",
        _ => return,
    };
    setup["message"] = permission(name, packaged).into();
}

fn automatic(status: &Value) -> bool {
    let computer = &status["gateway"]["status"]["computer_use"];
    let family = text(&computer["backend_family"]);
    let backend = if family.is_empty() {
        text(&computer["backend_id"])
    } else {
        family
    };
    supported(status)
        && computer_allowed(&status["config"])
        && status["gateway"]["master_enabled"] != false
        && status["gateway"]["scopes"]["computer_use"] == true
        && backend.eq_ignore_ascii_case("macos")
}

impl Service {
    pub(in crate::service) async fn ensure_tag_microphone(&self) -> Result<()> {
        if !cfg!(target_os = "macos") {
            return Ok(());
        }
        let check = || self.native("microphoneStatus", Value::Null);
        let initial = check().await.ok();
        let granted = |v: &Option<Value>| v.as_ref().is_some_and(|v| v == "granted");
        let prompt = initial.as_ref().is_some_and(|v| v == "not-determined");
        if granted(&initial)
            || prompt
                && (self.native("requestMicrophone", Value::Null).await.ok()
                    == Some(Value::Bool(true))
                    || granted(&check().await.ok()))
        {
            return Ok(());
        }
        Err(error(
            "A0_TAG_MICROPHONE_PERMISSION_REQUIRED",
            permission("Microphone", self.packaged),
        ))
    }

    pub(in crate::service) fn request_computer_setup(&self, kind: &str, id: &str) {
        let key = host_access::host_access_instance_key(kind, id);
        if cfg!(target_os = "macos") && !key.is_empty() {
            self.host.prompt.borrow_mut().insert(key);
        }
    }

    fn set_setup_status(&self, lease: &Lease, patch: Value) {
        if lease.cancel.is_cancelled() {
            return;
        }
        let mut status = self.tab(&lease.id)["hostAccess"].clone();
        let Some(computer) = status
            .pointer_mut("/gateway/status/computer_use")
            .filter(|record| record.is_object())
        else {
            return;
        };
        let mut fields = computer["setup"].as_object().cloned().unwrap_or_default();
        if let Value::Object(patch) = patch {
            fields.extend(patch);
        }
        computer["setup"] = Value::Object(fields);
        self.set_tab_host(&lease.id, status);
    }

    fn signal_setup_dialog(&self, lease: &Lease) {
        if lease.cancel.is_cancelled() {
            return;
        }
        let mut status = self.tab(&lease.id)["hostAccess"].clone();
        status["openComputerUseSetup"] = true.into();
        self.set_tab_host(&lease.id, status.clone());
        status["openComputerUseSetup"] = false.into();
        self.set_tab_host(&lease.id, status);
    }

    async fn ensure_accessibility(&self, lease: &Lease) -> bool {
        let trusted = |prompt: bool| self.native("accessibilityTrusted", json!({"prompt":prompt}));
        if trusted(false).await.ok() == Some(Value::Bool(true)) {
            return true;
        }
        self.set_setup_status(
            lease,
            json!({
                "state":"accessibility_required","accessibility":"required",
                "message":permission("Accessibility",self.packaged)
            }),
        );
        if trusted(true).await.ok() == Some(Value::Bool(true)) {
            return true;
        }
        let deadline = Instant::now() + ACCESSIBILITY_TIMEOUT;
        while Instant::now() < deadline {
            sleep(Duration::from_millis(500)).await;
            if trusted(false).await.ok() == Some(Value::Bool(true)) {
                return true;
            }
        }
        false
    }

    fn still_allowed(&self, lease: &Lease) -> bool {
        let status = &self.tab(&lease.id)["hostAccess"];
        !lease.cancel.is_cancelled()
            && supported(status)
            && computer_allowed(&status["config"])
            && status["gateway"]["master_enabled"] != false
            && status["gateway"]["scopes"]["computer_use"] == true
    }

    async fn perform_setup(&self, lease: &Lease, prompt: bool) -> Result<Value> {
        ensure!(self.still_allowed(lease), stopped());
        if prompt && cfg!(target_os = "macos") && !self.ensure_accessibility(lease).await {
            return Ok(self.tab(&lease.id)["hostAccess"]
                .pointer(SETUP)
                .cloned()
                .unwrap_or_else(
                    || json!({"state":"accessibility_required","accessibility":"required"}),
                ));
        }
        ensure!(self.still_allowed(lease), stopped());
        self.gateway_request(
            &lease.key,
            json!({"action":"setup_computer_use","prompt":prompt}),
            150_000,
            true,
        )
        .await
    }

    /// One prompt/request per lease even if the user presses Setup while
    /// preflight is pending. Callers receive the same bounded response.
    pub(super) async fn setup_computer(&self, lease: &Rc<Lease>, prompt: bool) -> Result<Value> {
        let current = lease.setup.borrow().clone();
        let mut rx = if let Some(rx) = current {
            rx
        } else {
            let (tx, rx) = watch::channel(None);
            lease.setup.replace(Some(rx.clone()));
            let app = self.clone();
            let active = lease.clone();
            self.spawn(async move {
                let result = tokio::select! {
                    biased;
                    _=active.cancel.cancelled()=>Err(stopped()),
                    result=app.perform_setup(&active,prompt)=>result,
                };
                tx.send_replace(Some(result.map_err(|e| public_error(&e))));
                active.setup.take();
            });
            rx
        };
        let result = tokio::select! {
            biased;
            _=lease.cancel.cancelled()=>return Err(stopped()),
            reply=rx.wait_for(Option::is_some)=>reply.map_err(|_|stopped())?.clone()
        };
        result
            .ok_or_else(stopped)?
            .map_err(|e| error(text(&e["code"]), text(&e["message"])))
    }

    pub(super) fn maybe_computer_setup(&self, lease: &Rc<Lease>, status: &Value) {
        if !cfg!(target_os = "macos") || !automatic(status) || lease.setup_started.replace(true) {
            return;
        }
        let prompt = self.host.prompt.borrow_mut().remove(&lease.key);
        let reopen = self.host.reopen.borrow_mut().remove(&lease.key);
        self.set_setup_status(
            lease,
            json!({"state":"checking","message":"Checking macOS permissions…"}),
        );
        if prompt || reopen {
            self.signal_setup_dialog(lease);
        }
        let app = self.clone();
        let lease = lease.clone();
        self.spawn(async move {
            if let Ok(result) = app.setup_computer(&lease, prompt).await
                && result["state"] == "restart_required"
            {
                app.signal_setup_dialog(&lease);
            }
        });
    }

    pub(super) fn restart_computer_setup(&self, tab: &Value) -> Result<Value> {
        ensure!(
            cfg!(target_os = "macos"),
            error(
                "UNSUPPORTED_PLATFORM",
                "Computer Use restart recovery is available on macOS."
            )
        );
        let target = identity(tab).ok_or_else(missing)?;
        ensure!(
            !self.dirty.get(),
            error(
                "UNSAVED_CHANGES",
                "Save your Docker project changes in Advanced before restarting Launcher."
            )
        );
        // Keep the dirty check, tiny private handoff and restart in one turn.
        #[cfg(target_os = "macos")]
        {
            // SAFETY: getppid takes no pointers and reads only process metadata.
            let pid = unsafe { libc::getppid() };
            ensure!(
                pid > 1,
                error(
                    "RESTART_UNAVAILABLE",
                    "Launcher could not prepare to restart."
                )
            );
            write_resume(
                &self.data,
                target,
                pid,
                chrono::Utc::now().timestamp_millis(),
            )?;
            self.post("app.restart", Value::Null);
        }
        #[cfg(not(target_os = "macos"))]
        let _ = target;
        Ok(json!({"accepted":true,"restarting":true}))
    }

    pub(in crate::service) async fn prepare_computer_resume(&self) {
        if !cfg!(target_os = "macos") || self.smoke {
            return;
        }
        let dir = self.data.clone();
        let marker = std::env::var("RUNE_RELAUNCH_AFTER").unwrap_or_default();
        let pending = tokio::task::spawn_blocking(move || {
            take_resume(&dir, &marker, chrono::Utc::now().timestamp_millis())
        })
        .await
        .ok()
        .flatten();
        self.host.resume.replace(pending);
    }

    pub(in crate::service) fn resume_computer_setup(&self) {
        let Some(target) = self.host.resume.take() else {
            return;
        };
        let app = self.clone();
        self.spawn(async move {
            sleep(Duration::from_millis(1500)).await;
            let kind = text(&target["kind"]);
            let id = text(&target["id"]);
            let key = host_access::host_access_instance_key(kind, id);
            let body = if kind == "remote" {
                json!({"kind":kind,"instanceId":id})
            } else {
                json!({"kind":kind,"containerId":id})
            };
            app.host.reopen.borrow_mut().insert(key.clone());
            match app.open_instance(&body).await {
                Ok(opened) => {
                    if let Some(lease) = app.live_lease(&key)
                        && opened["tabId"] == lease.id
                    {
                        let status = &app.tab(&lease.id)["hostAccess"];
                        if lease.setup_started.get() && automatic(status) {
                            app.host.reopen.borrow_mut().remove(&key);
                            app.signal_setup_dialog(&lease);
                        } else {
                            app.maybe_computer_setup(&lease, status);
                        }
                    }
                }
                Err(_) => {
                    app.host.reopen.borrow_mut().remove(&key);
                }
            }
        });
    }
}

#[cfg(any(test, target_os = "macos"))]
fn write_resume(dir: &Path, mut target: Value, pid: i32, time: i64) -> Result<()> {
    target["hostPid"] = pid.into();
    target["time"] = time.into();
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    serde_json::to_writer(file.as_file_mut(), &target)?;
    file.persist(dir.join(RESUME))?;
    Ok(())
}

/// Rename first so a second process cannot consume the same handoff. Never
/// follow a symlink or accept an ordinary launch, future time or stale PID.
fn take_resume(dir: &Path, marker: &str, now: i64) -> Option<Value> {
    let source = dir.join(RESUME);
    let metadata = std::fs::symlink_metadata(&source).ok()?;
    if !metadata.is_file() {
        return None;
    }
    let take = tempfile::tempdir_in(dir).ok()?;
    let claimed = take.path().join(RESUME);
    std::fs::rename(source, &claimed).ok()?;
    let info = std::fs::symlink_metadata(&claimed).ok()?;
    if !info.is_file() || info.len() > 2048 {
        return None;
    }
    let data: Value = serde_json::from_slice(&std::fs::read(claimed).ok()?).ok()?;
    let pid = data["hostPid"].as_u64()?;
    let age = now.checked_sub(data["time"].as_i64()?)?;
    let kind = text(&data["kind"]);
    let id = text(&data["id"]);
    if pid == 0
        || marker != pid.to_string()
        || !(0..RESUME_TTL_MS).contains(&age)
        || id.trim() != id
        || host_access::host_access_instance_key(kind, id).is_empty()
    {
        return None;
    }
    Some(json!({"kind":kind,"id":id}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computer_setup_is_separately_gated_by_platform_scope_and_feature() {
        let mut status = json!({
            "config":{"configured":true,"masterEnabled":true,"scopes":{"computer_use":true}},
            "gateway":{"master_enabled":true,"scopes":{"computer_use":true},
                "features":["computer_use_setup_v1"],"status":{"computer_use":{"backend_family":"macos"}}}
        });
        assert!(automatic(&status));
        for pointer in [
            "/config/configured",
            "/config/masterEnabled",
            "/config/scopes/computer_use",
            "/gateway/master_enabled",
            "/gateway/scopes/computer_use",
        ] {
            *status.pointer_mut(pointer).unwrap() = false.into();
            assert!(!automatic(&status));
            *status.pointer_mut(pointer).unwrap() = true.into();
        }
        status["gateway"]["features"] = json!([]);
        assert!(!automatic(&status));
        assert!(permission("Accessibility", true).contains("Agent Zero Launcher"));
        assert!(permission("Microphone", false).contains("Rune development build"));
    }

    #[test]
    fn handoff_is_one_shot_and_bound_to_host_time_and_stable_instance() {
        let base = tempfile::tempdir().unwrap();
        let root = base.path();
        let now = 1_800_000_000;
        let target = json!({"kind":"remote","id":"example"});
        write_resume(root, target.clone(), 987, now).unwrap();
        assert_eq!(take_resume(root, "987", now), Some(target.clone()));
        assert_eq!(take_resume(root, "987", now), None);
        for (marker, age) in [
            ("", 0),
            ("986", 0),
            ("987", -1),
            ("987", 120_000),
            ("987", i64::MAX),
        ] {
            write_resume(root, target.clone(), 987, now - age).unwrap();
            assert_eq!(take_resume(root, marker, now), None);
            assert!(!root.join(RESUME).exists());
        }
        write_resume(root, json!({"kind":"remote","id":"bad/id"}), 987, now).unwrap();
        assert_eq!(take_resume(root, "987", now), None);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn dirty_project_does_not_create_a_restart_handoff() {
        let base = tempfile::tempdir().unwrap();
        let app = Service::fixture(base.path());
        app.fixture_tab("tab", "remote:example");
        app.dirty.set(true);
        let result = app.restart_computer_setup(&app.tab("tab"));
        assert_eq!(
            crate::service::code(&result.unwrap_err()),
            "UNSAVED_CHANGES"
        );
        assert!(!base.path().join(RESUME).exists());
    }
}
