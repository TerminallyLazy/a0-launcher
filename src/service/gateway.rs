//! A single outbound CLI child belongs to one open Instance lease. Stopping
//! retires its request channel immediately, before any asynchronous cleanup.
//! Old processes cannot write into replacement leases, even for the same key.
mod child;
#[cfg(test)]
mod tests;
mod wire;

use super::{Service, auth, command, error, text};
use anyhow::{Result, ensure};
use serde_json::Value;
#[cfg(test)]
use serde_json::json;
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    path::Path,
    rc::Rc,
    time::Duration,
};
use tokio::{
    sync::{mpsc, oneshot},
    time::{Instant, timeout, timeout_at},
};
use tokio_util::task::TaskTracker;
pub(super) use wire::status;
pub(super) use wire::{host_url, launcher_id, supports_launcher};

const MAX_PENDING: usize = 32;
const MAX_FRAME: usize = 1024 * 1024;

#[derive(Default)]
pub(super) struct Supervisor {
    leases: RefCell<HashMap<String, Rc<Record>>>,
    next: Cell<u64>,
    // Must outlive service cancellation to let the connector release handles.
    children: TaskTracker,
}

struct Pending {
    reply: oneshot::Sender<Result<Value>>,
    status_on_error: bool,
}

struct Request {
    id: String,
    bytes: Vec<u8>,
    deadline: Instant,
}

struct Channels {
    commands: mpsc::Sender<Request>,
    shutdown: oneshot::Sender<String>,
}

struct Record {
    key: String,
    identity: String,
    label: String,
    state: RefCell<Value>,
    io: RefCell<Option<Channels>>,
    pending: RefCell<HashMap<String, Pending>>,
}

struct Correlation<'a>(&'a Record, &'a str);

impl Drop for Correlation<'_> {
    fn drop(&mut self) {
        self.0.pending.borrow_mut().remove(self.1);
    }
}

fn unavailable() -> anyhow::Error {
    error("GATEWAY_NOT_RUNNING", "Host gateway is not running.")
}

impl Record {
    fn new(key: &str, launch: &Value) -> Self {
        let label = text(&launch["hostLabel"]);
        Self {
            key: key.into(),
            identity: text(&launch["gatewayId"]).to_owned(),
            label: label.into(),
            state: RefCell::new(status(
                "connecting",
                label,
                "",
                "Connecting this computer…",
                false,
            )),
            io: RefCell::default(),
            pending: RefCell::default(),
        }
    }

    fn suppressed(&self) -> bool {
        self.state.borrow()["suppressed"] == true
    }

    fn publish(&self, app: &Service, next: Value) {
        self.state.replace(next.clone());
        app.gateway_changed(&self.key, next);
    }

    fn change(&self, app: &Service, state: &str, code: &str, message: &str, retryable: bool) {
        let prev = self.state.borrow();
        let mut next = status(state, text(&prev["hostLabel"]), code, message, retryable);
        if let Some(gateway) = prev.get("gateway") {
            next["gateway"] = gateway.clone();
        }
        drop(prev);
        self.publish(app, next);
    }

    fn reject(&self, code: &str, message: &str) {
        for (_, pending) in self.pending.borrow_mut().drain() {
            let _ = pending.reply.send(Err(error(code, message)));
        }
    }

    fn retire(&self, reason: &str) {
        if let Some(io) = self.io.take() {
            self.reject(
                "GATEWAY_STOPPED",
                "Host gateway stopped before the command completed.",
            );
            let _ = io.shutdown.send(reason.to_owned());
        }
    }

    fn exited(&self, app: &Service, failure: Option<anyhow::Error>) {
        // A closed or superseded lease has already canceled every request.
        if self.io.take().is_none() {
            return;
        }
        if let Some(e) = failure {
            let code = super::code(&e);
            let message = e.to_string();
            self.reject(code, &message);
            if !self.suppressed() {
                self.publish(app, status("error", &self.label, code, &message, true));
            }
            return;
        }
        self.reject(
            "GATEWAY_EXITED",
            "Host gateway exited before the command completed.",
        );
        if self.suppressed() {
            return;
        }
        let mut prev = self.state.borrow().clone();
        if matches!(text(&prev["state"]), "error" | "needs_action")
            && !text(&prev["code"]).is_empty()
        {
            prev["connected"] = false.into();
            prev["gateway"] = Value::Null;
            prev["retryable"] = true.into();
            self.publish(app, prev);
        } else {
            self.publish(
                app,
                status(
                    "error",
                    &self.label,
                    "GATEWAY_EXITED",
                    "A0 gateway exited.",
                    true,
                ),
            );
        }
    }
}

impl Service {
    fn gateway_record(&self, key: &str) -> Option<Rc<Record>> {
        self.gateway.leases.borrow().get(key).cloned()
    }

    pub(super) fn gateway_status(&self, key: &str) -> Value {
        self.gateway_record(key).map_or_else(
            || status("disconnected", "", "", "", false),
            |r| r.state.borrow().clone(),
        )
    }

    pub(super) fn gateway_suppressed(&self, key: &str) -> bool {
        self.gateway_record(key).is_some_and(|r| r.suppressed())
    }

    pub(super) fn gateway_start(
        &self,
        key: &str,
        cli: &Path,
        launch: &Value,
        force: bool,
    ) -> Value {
        if key.trim().is_empty() || self.smoke || self.closing.is_cancelled() {
            return status("disconnected", "", "", "", false);
        }
        if let Some(existing) = self.gateway_record(key)
            && (existing.io.borrow().is_some() || (existing.suppressed() && !force))
        {
            return existing.state.borrow().clone();
        }
        let record = Rc::new(Record::new(key, launch));
        self.gateway
            .leases
            .borrow_mut()
            .insert(key.to_owned(), record.clone());
        match child::start(cli, launch) {
            Ok(process) => {
                let (commands, rx) = mpsc::channel(MAX_PENDING);
                let (shutdown, stop) = oneshot::channel();
                record.io.replace(Some(Channels { commands, shutdown }));
                self.gateway.children.spawn_local(child::supervise(
                    self.clone(),
                    record.clone(),
                    process,
                    rx,
                    stop,
                    Duration::from_secs(30),
                ));
                let initial = record.state.borrow().clone();
                self.gateway_changed(key, initial);
            }
            Err(_) => record.publish(
                self,
                status(
                    "error",
                    &record.label,
                    "GATEWAY_START_FAILED",
                    "Unable to start A0 gateway.",
                    true,
                ),
            ),
        }
        record.state.borrow().clone()
    }

    pub(super) async fn gateway_request(
        &self,
        key: &str,
        mut payload: Value,
        timeout_ms: u64,
        status_on_error: bool,
    ) -> Result<Value> {
        let record = self
            .gateway_record(key)
            .filter(|r| !r.suppressed())
            .ok_or_else(unavailable)?;
        ensure!(!self.closing.is_cancelled(), unavailable());
        ensure!(
            matches!(
                text(&payload["action"]),
                "setup_computer_use"
                    | "rearm_computer_use"
                    | "prepare_browser"
                    | "a0_tag_profiles"
                    | "a0_tag_capture"
                    | "a0_tag_upload"
                    | "a0_tag_apply"
                    | "a0_tag_release"
            ),
            error("INVALID_INPUT", "Unsupported Host access command.")
        );
        let busy = || error("GATEWAY_BUSY", "Too many pending Host access commands.");
        ensure!(record.pending.borrow().len() < MAX_PENDING, busy());
        let seq = self.gateway.next.get().wrapping_add(1);
        self.gateway.next.set(seq);
        let id = format!("launcher-{seq}");
        payload["request_id"] = id.clone().into();
        let mut bytes = serde_json::to_vec(&payload)?;
        ensure!(
            bytes.len() <= MAX_FRAME,
            error("INVALID_INPUT", "Host access command is too large.")
        );
        bytes.push(b'\n');
        let wait = timeout_ms.clamp(1, 300_000);
        let deadline = Instant::now() + Duration::from_millis(wait);
        let (reply, result) = oneshot::channel();
        record.pending.borrow_mut().insert(
            id.clone(),
            Pending {
                reply,
                status_on_error,
            },
        );
        let _guard = Correlation(&record, &id);
        record
            .io
            .borrow()
            .as_ref()
            .ok_or_else(unavailable)?
            .commands
            .try_send(Request {
                id: id.clone(),
                bytes,
                deadline,
            })
            .map_err(|e| match e {
                mpsc::error::TrySendError::Closed(_) => unavailable(),
                mpsc::error::TrySendError::Full(_) => busy(),
            })?;
        timeout_at(deadline, result)
            .await
            .map_err(|_| {
                error(
                    "GATEWAY_COMMAND_TIMEOUT",
                    format!(
                        "Host gateway command timed out after {} seconds.",
                        wait.div_ceil(1000)
                    ),
                )
            })?
            .map_err(|_| unavailable())?
    }

    pub(super) fn gateway_disconnect(&self, key: &str) -> bool {
        let Some(record) = self.gateway_record(key) else {
            return false;
        };
        record.retire("user_disconnect");
        let mut next = status("disconnected", &record.label, "", "", false);
        next["suppressed"] = true.into();
        record.publish(self, next);
        true
    }

    pub(super) fn gateway_stop(&self, key: &str, reason: &str) -> bool {
        let Some(record) = self.gateway.leases.borrow_mut().remove(key) else {
            return false;
        };
        record.retire(reason);
        true
    }

    pub(super) async fn gateway_stop_all(&self, reason: &str, preserve_suppression: bool) {
        self.gateway.leases.borrow_mut().retain(|_, record| {
            record.retire(reason);
            preserve_suppression && record.suppressed()
        });
        let jobs = &self.gateway.children;
        jobs.close();
        let _ = timeout(Duration::from_millis(8500), jobs.wait()).await;
        jobs.reopen();
    }
}
