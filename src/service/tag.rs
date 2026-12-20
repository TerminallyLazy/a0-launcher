//! A0 Tag is opt-in and bound to one live Host access lease. Foreground
//! context and capture tokens stay private to the invocation.
mod prompt;
#[cfg(test)]
mod tests;

use super::{
    Service, code,
    dashboard::array,
    error, public_error,
    store::normalize_a0_tag_settings,
    tag_context::{attachment_refs, bounded, valid_profile},
    text,
};
use anyhow::{Result, ensure};
pub(super) use prompt::normalize_profiles;
use serde_json::{Value, json};
use std::cell::{Cell, RefCell};
use tokio_util::sync::CancellationToken;

const SHORTCUT: &str = "CommandOrControl+Shift+Enter";

struct Invocation {
    token: String,
    cancel: CancellationToken,
}

#[derive(Default)]
pub(super) struct Tag {
    config: RefCell<Value>,
    profiles: RefCell<Vec<Value>>,
    status: RefCell<Option<(String, String)>>,
    active: RefCell<Option<Invocation>>,
    starting: Cell<bool>,
    registered: Cell<bool>,
    disposed: Cell<bool>,
    // A tab notification may arrive while the stored settings are loading.
    // Only another configuration change supersedes that read.
    config_revision: Cell<u64>,
    shortcut_revision: Cell<u64>,
}

fn next(revision: &Cell<u64>) -> u64 {
    let id = revision.get().wrapping_add(1);
    revision.set(id);
    id
}

fn status_message(status: &str, message: &str) -> (String, String) {
    let status = match status {
        "disabled"
        | "waiting_for_instance"
        | "waiting_for_gateway"
        | "needs_computer_use"
        | "needs_cli_update"
        | "shortcut_conflict"
        | "ready"
        | "running" => status,
        _ => "error",
    };
    (status.to_owned(), bounded(message, 512))
}

fn replacement(capture: &Value, result: &Value, token: &str) -> Option<Value> {
    (result["valid"] == true
        && result["mode"] == "replace"
        && capture["replace_supported"] == true
        && !token.is_empty()
        && !text(&result["text"]).trim().is_empty())
    .then(|| json!({"action":"a0_tag_apply","target_token":token,"replacement":result["text"]}))
}

fn display_result(capture: &Value, result: &Value) -> Value {
    let valid = result["valid"] == true;
    let title = if valid && result["mode"] == "action" {
        "A0 Tag completed"
    } else if capture["replace_supported"] == false {
        "A0 Tag response"
    } else {
        "A0 Tag needs attention"
    };
    let response = text(&result["text"]);
    json!({
        "kind":if valid{"success"}else{"warning"},
        "title":title,
        "message":if response.is_empty(){"The response is available in the new Agent Zero chat."}else{response},
        "copyText":response
    })
}

impl Service {
    pub(super) fn init_tag(&self) {
        let app = self.clone();
        self.spawn(async move {
            app.sync_tag(&Value::Null).await;
        });
    }

    pub(super) fn dispose_tag(&self) {
        self.tag.disposed.set(true);
        self.tag.registered.set(false);
        self.tag.starting.set(false);
        if let Some(active) = self.tag.active.take() {
            active.cancel.cancel();
        }
        self.dismiss_overlay();
        self.tag.status.replace(None);
    }

    pub(super) fn public_tag(&self, config: &Value) -> Value {
        let status = self.tag.status.borrow();
        let (status, message) = status
            .as_ref()
            .map(|(s, m)| (s.as_str(), m.as_str()))
            .unwrap_or(("disabled", "Disabled"));
        json!({
            "config":normalize_a0_tag_settings(config),
            "shortcut":SHORTCUT,
            "status":status,
            "message":message,
            "profiles":*self.tag.profiles.borrow(),
            "running":status=="running"
        })
    }

    fn publish_tag(&self, status: &str, message: &str) {
        let next = status_message(status, message);
        let changed = self.tag.status.borrow().as_ref() != Some(&next);
        if changed {
            self.tag.status.replace(Some(next));
            if self.showing.get() {
                self.emit_cached();
            }
        }
    }

    fn tag_available(&self) -> bool {
        !self.smoke && !self.tag.disposed.get() && !self.closing.is_cancelled()
    }

    fn current_tag_lease(&self) -> Value {
        let config = self.tag.config.borrow();
        if config["enabled"] != true
            || text(&config["defaultProfile"]).is_empty()
            || text(&config["instanceKey"]).is_empty()
        {
            return Value::Null;
        }
        self.tag_lease(text(&config["instanceKey"]))
    }

    // Invalidate before scheduling work, even if a tab closes and opens
    // again in the same event-loop turn.
    fn prepare_shortcut(&self) -> (u64, Value) {
        let lease = self.current_tag_lease();
        let mut dismiss = false;
        if let Some(invocation) = self.tag.active.borrow().as_ref()
            && (lease["ready"] != true || lease["leaseToken"] != invocation.token)
            && !invocation.cancel.is_cancelled()
        {
            invocation.cancel.cancel();
            dismiss = true;
        }
        if dismiss {
            self.dismiss_overlay();
        }
        if lease["ready"] != true {
            self.tag.registered.set(false);
        }
        (next(&self.tag.shortcut_revision), lease)
    }

    async fn reconcile_shortcut(&self, revision: u64, lease: Value) {
        let current = || self.tag_available() && self.tag.shortcut_revision.get() == revision;
        if !current() {
            return;
        }
        let ready = lease["ready"] == true;
        let registered = self.set_tag_shortcut(ready).await;
        // A newer request owns the final state, including release of any
        // grant received while a tab was closing.
        if !current() {
            return;
        }
        self.tag.registered.set(registered);
        if self.tag.config.borrow()["enabled"] != true {
            self.publish_tag("disabled", "Disabled");
        } else if lease.is_null() {
            self.publish_tag(
                "error",
                "Choose an Agent Zero Instance and default profile.",
            );
        } else if !ready {
            self.publish_tag(text(&lease["status"]), text(&lease["message"]));
        } else if !registered {
            self.publish_tag("shortcut_conflict","The desktop could not register the A0 Tag shortcut. It may be in use or unavailable in this session.");
        } else if self
            .tag
            .active
            .borrow()
            .as_ref()
            .is_some_and(|task| !task.cancel.is_cancelled())
        {
            self.publish_tag("running", "Agent Zero is working…");
        } else {
            self.publish_tag("ready", "Ready. Tag a field or use the shortcut anywhere.");
        }
    }

    pub(super) fn refresh_tag(&self) {
        if !self.tag_available() || self.tag.config.borrow()["enabled"] != true {
            return;
        }
        let (revision, lease) = self.prepare_shortcut();
        let app = self.clone();
        self.spawn(async move {
            app.reconcile_shortcut(revision, lease).await;
        });
    }

    pub(super) async fn forget_tag_target(&self, key: &str) {
        if self.tag.config.borrow()["instanceKey"] == key {
            self.tag.profiles.borrow_mut().clear();
            self.sync_tag(&json!({"enabled":false})).await;
        }
    }

    pub(super) async fn sync_tag(&self, config: &Value) {
        if !self.tag_available() {
            return;
        }
        let revision = next(&self.tag.config_revision);
        let mut failed = false;
        let config = if config.is_null() {
            let result = self.store("readA0TagSettings", json!([])).await;
            if !self.tag_available() || self.tag.config_revision.get() != revision {
                return;
            }
            failed = result.is_err();
            result.unwrap_or_default()
        } else {
            config.clone()
        };
        self.tag.config.replace(normalize_a0_tag_settings(&config));
        let (id, lease) = self.prepare_shortcut();
        self.reconcile_shortcut(id, lease).await;
        if failed && self.tag_available() && self.tag.config_revision.get() == revision {
            self.publish_tag("error", "Launcher could not read A0 Tag settings.");
        }
    }

    pub(super) fn tag_event(&self, action: &str, payload: Value) {
        if !self.tag_available() {
            return;
        }
        if action != "tag.invoke" {
            self.overlay_event(action, payload);
            return;
        }
        if !self.tag.registered.get() || self.tag.starting.get() {
            return;
        }
        if self.tag.active.borrow().is_some() {
            if !self.focus_composer() {
                self.tag_status("Agent Zero is already handling an A0 Tag request.");
            }
            return;
        }
        let lease = self.current_tag_lease();
        if lease["ready"] != true {
            self.refresh_tag();
            return;
        }
        self.tag.starting.set(true);
        let app = self.clone();
        self.spawn(async move {
            app.invoke_tag(lease).await;
        });
    }

    pub(super) async fn tag_profiles(&self, key: &str) -> Result<Value> {
        ensure!(
            !key.trim().is_empty(),
            error("INVALID_INPUT", "Choose an Agent Zero Instance.")
        );
        let lease = self.tag_lease(key);
        if lease["ready"] != true {
            return Err(error(text(&lease["code"]), text(&lease["message"])));
        }
        self.profiles_on_lease(&lease).await
    }

    async fn profiles_on_lease(&self, lease: &Value) -> Result<Value> {
        // Settings can query a new unsaved selection. Resolve the requested
        // Instance instead of silently substituting the saved one.
        let response = self
            .tag_request(lease, json!({"action":"a0_tag_profiles"}), 30_000)
            .await?;
        let profiles = normalize_profiles(&response["profiles"]);
        ensure!(
            !array(&profiles).is_empty(),
            error(
                "A0_TAG_NO_PROFILES",
                "The selected Instance has no available Agent profiles."
            )
        );
        self.tag.profiles.replace(array(&profiles).to_vec());
        if self.showing.get() {
            self.emit_cached();
        }
        Ok(
            json!({"defaultProfile":bounded(text(&response["default_profile"]).trim(),64),"profiles":profiles}),
        )
    }

    async fn invoke_tag(&self, lease: Value) {
        self.sync_tag(&Value::Null).await;
        self.tag.starting.set(false);
        if !self.tag_available() {
            return;
        }
        if !self.tag.registered.get()
            || lease["leaseToken"] != self.current_tag_lease()["leaseToken"]
        {
            let message = self
                .tag
                .status
                .borrow()
                .as_ref()
                .map(|(_, message)| message.clone())
                .unwrap_or_default();
            self.tag_result(json!({"kind":"error","title":"A0 Tag unavailable","message":message}));
            return;
        }
        let cancel = self.closing.child_token();
        self.tag.active.replace(Some(Invocation {
            token: text(&lease["leaseToken"]).to_owned(),
            cancel: cancel.clone(),
        }));
        self.publish_tag("running", "Looking for an inline A0 Tag…");
        let mut target = String::new();
        let result = tokio::select! {
            biased;
            _=cancel.cancelled()=>Ok(()),
            result=self.handle_tag(&lease,&mut target)=>result
        };
        if let Err(reason) = result
            && !cancel.is_cancelled()
        {
            let cause = public_error(&reason);
            self.tag_result(json!({"kind":"error","title":"A0 Tag could not finish","message":bounded(text(&cause["message"]),4096)}));
        }
        // A failed invocation must release the target too. tag_request refuses
        // to send this token over a replacement connection.
        if !target.is_empty() {
            let _ = self
                .tag_request(
                    &lease,
                    json!({"action":"a0_tag_release","target_token":target}),
                    10_000,
                )
                .await;
        }
        self.tag.active.take();
        self.refresh_tag();
    }

    async fn handle_tag(&self, lease: &Value, target: &mut String) -> Result<()> {
        let default = text(&self.tag.config.borrow()["defaultProfile"]).to_owned();
        let mut discovered = None;
        let capture = match self
            .tag_request(lease, json!({"action":"a0_tag_capture"}), 150_000)
            .await
        {
            Ok(capture) => {
                *target = bounded(text(&capture["target_token"]).trim(), 128);
                ensure!(
                    !target.is_empty(),
                    error(
                        "A0_TAG_CAPTURE_INVALID",
                        "A0 Tag could not identify a safe editable target."
                    )
                );
                capture
            }
            Err(reason) if prompt::can_compose(code(&reason)) => {
                let available = self.profiles_on_lease(lease).await?;
                self.publish_tag("running", "Waiting for your A0 Tag request…");
                let submission = self
                    .tag_composer(
                        lease,
                        json!({"profiles":available["profiles"],"profile":default}),
                    )
                    .await?;
                if submission.is_null() {
                    return Ok(());
                }
                discovered = Some(available);
                let mut capture = prompt::palette(&submission);
                let paths = array(&submission["attachmentPaths"]);
                if !paths.is_empty() {
                    self.tag_status("Uploading attachments to Agent Zero…");
                    let uploaded = self
                        .tag_request(
                            lease,
                            json!({"action":"a0_tag_upload","paths":&paths[..paths.len().min(16)]}),
                            150_000,
                        )
                        .await?;
                    capture["attachment_refs"] =
                        json!(attachment_refs(&uploaded["attachment_refs"])?);
                }
                capture
            }
            Err(reason) => return Err(reason),
        };
        let name = bounded(text(&capture["app_name"]), 80);
        if name.is_empty() {
            self.tag_status("Agent Zero is working…");
        } else {
            self.tag_status(&format!("Agent Zero is working in {name}…"));
        }
        let profiles = match discovered {
            Some(available) => available,
            None => self.profiles_on_lease(lease).await?,
        };
        let profile = prompt::profile(
            text(&capture["profile_override"]),
            &default,
            &profiles["profiles"],
        )?;
        let prompt = prompt::compose(&capture)?;
        let result = self.run_tag(lease, profile, &capture, &prompt).await?;
        if let Some(apply) = replacement(&capture, &result, target) {
            self.tag_request(lease, apply, 30_000).await?;
            self.tag_completion("Response inserted.");
        } else {
            self.tag_result(display_result(&capture, &result));
        }
        Ok(())
    }
}
