//! Host access belongs to one open Instance. A generation is invalidated
//! synchronously before changing a lease, including during async preflight.
//! The gateway supervisor owns the actual CLI and the outbound connection.
mod actions;
mod launch;
mod setup;
#[cfg(test)]
mod tests;

use super::{Service, error, host_access, text};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    rc::Rc,
};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

#[derive(Default)]
pub(super) struct Host {
    sequence: Cell<u64>,
    leases: RefCell<HashMap<String, Rc<Lease>>>,
    paused: RefCell<Option<HashSet<String>>>,
    prompt: RefCell<HashSet<String>>,
    resume: RefCell<Option<Value>>,
    reopen: RefCell<HashSet<String>>,
}

type SetupReply = std::result::Result<Value, Value>;

struct Lease {
    id: String,
    key: String,
    epoch: u64,
    cancel: CancellationToken,
    synchronized: Cell<bool>,
    setup_started: Cell<bool>,
    setup: RefCell<Option<watch::Receiver<Option<SetupReply>>>>,
}

impl Host {
    fn release(&self, key: &str) {
        if let Some(lease) = self.leases.borrow_mut().remove(key) {
            lease.cancel.cancel();
        }
    }
    fn claim(&self, id: &str, key: &str, parent: &CancellationToken) -> Rc<Lease> {
        self.release(key);
        let epoch = self.sequence.get() + 1;
        self.sequence.set(epoch);
        let lease = Rc::new(Lease {
            id: id.into(),
            key: key.into(),
            epoch,
            cancel: parent.child_token(),
            synchronized: Cell::new(false),
            setup_started: Cell::new(false),
            setup: RefCell::default(),
        });
        self.leases.borrow_mut().insert(key.into(), lease.clone());
        lease
    }
}

fn missing() -> anyhow::Error {
    error("INSTANCE_NOT_FOUND", "Instance tab not found.")
}
fn stopped() -> anyhow::Error {
    error("GATEWAY_NOT_RUNNING", "Host gateway is not running.")
}
fn identity(tab: &Value) -> Option<Value> {
    let kind = text(&tab["kind"]);
    let id = text(
        &tab[if kind == "remote" {
            "instanceId"
        } else {
            "containerId"
        }],
    )
    .trim();
    let key = host_access::host_access_instance_key(kind, id);
    (!key.is_empty() && tab["key"] == key).then(|| json!({"kind":kind,"id":id}))
}
fn computer_allowed(config: &Value) -> bool {
    config["configured"] == true
        && config["masterEnabled"] == true
        && config["scopes"]["computer_use"] == true
}

impl Service {
    pub(super) fn gateway_epoch(&self, key: &str) -> u64 {
        self.host
            .leases
            .borrow()
            .get(key)
            .map_or(0, |lease| lease.epoch)
    }

    fn live_lease(&self, key: &str) -> Option<Rc<Lease>> {
        let lease = self.host.leases.borrow().get(key)?.clone();
        (!lease.cancel.is_cancelled() && self.tab(&lease.id)["key"] == key).then_some(lease)
    }

    fn suppressed(&self, tab: &Value) -> bool {
        tab["hostAccess"]["suppressed"] == true || self.gateway_suppressed(text(&tab["key"]))
    }

    pub(super) fn stop_gateway(&self, key: &str, reason: &str) {
        if let Some(lease) = self.host.leases.borrow().get(key)
            && let Some(paused) = self.host.paused.borrow_mut().as_mut()
        {
            paused.remove(&lease.id);
        }
        self.host.release(key);
        self.host.prompt.borrow_mut().remove(key);
        self.host.reopen.borrow_mut().remove(key);
        self.gateway_stop(key, reason);
    }

    pub(super) async fn shutdown_gateways(&self) {
        for (_, lease) in self.host.leases.take() {
            lease.cancel.cancel();
        }
        self.gateway_stop_all("app_quit", false).await;
    }

    pub(super) async fn pause_gateways(&self) -> Result<()> {
        ensure!(
            self.host.paused.borrow().is_none(),
            error("CLI_BUSY", "CLI maintenance is already in progress.")
        );
        let mut paused = HashSet::new();
        for tab in self.open_tabs() {
            if self.suppressed(&tab) {
                continue;
            }
            let key = text(&tab["key"]);
            let status = self.gateway_status(key);
            if self.gateway_epoch(key) != 0 && tab["hostAccess"]["state"] == "connecting"
                || (status["connected"] == true || status["state"] == "connecting")
                    && status["retryable"] != true
            {
                self.host.release(key);
                let id = text(&tab["id"]);
                paused.insert(id.to_owned());
                let mut status = launch::status("connecting", "", "Updating A0 CLI…", false);
                status["config"] = tab["hostAccess"]["config"].clone();
                self.set_tab_host(id, status);
            }
        }
        self.host.paused.replace(Some(paused));
        self.gateway_stop_all("cli_update", true).await;
        Ok(())
    }

    pub(super) fn resume_gateways(&self, retry_missing: bool) {
        let Some(paused) = self.host.paused.take() else {
            return;
        };
        for tab in self.open_tabs() {
            let id = text(&tab["id"]);
            if (paused.contains(id)
                || retry_missing && tab["hostAccess"]["code"] == "CLI_UPDATE_REQUIRED")
                && !self.suppressed(&tab)
            {
                self.start_gateway(id, true);
            }
        }
    }

    pub(super) fn gateway_changed(&self, key: &str, mut status: Value) {
        let Some(lease) = self.live_lease(key) else {
            return;
        };
        let tab = self.tab(&lease.id);
        status["config"] = tab["hostAccess"]["config"].clone();
        setup::localize(&mut status, self.packaged);
        self.set_tab_host(&lease.id, status.clone());
        if status["suppressed"] == true {
            self.host.release(key);
        } else {
            self.maybe_computer_setup(&lease, &status);
        }
    }

    pub(super) fn gateway_config(&self, key: &str, gateway: Value) {
        let Some(lease) = self.live_lease(key) else {
            return;
        };
        let tab = self.tab(&lease.id);
        let Some(identity) = identity(&tab) else {
            return;
        };
        let mut status = tab["hostAccess"].clone();
        let config = &mut status["config"];
        if !sync_permissions(&lease, config, &gateway) {
            return;
        }
        // Persist only the flags. In particular, an inferred Docker mount
        // must never replace the user's explicitly configured fallback path.
        let changes = json!({"masterEnabled":config["masterEnabled"],"scopes":config["scopes"]});
        self.set_tab_host(&lease.id, status);
        let app = self.clone();
        self.spawn(async move {
            let _gate = app.settings_gate.lock().await;
            if !lease.cancel.is_cancelled() {
                let _ = app.save_host_config(&identity, &changes).await;
            }
        });
    }
}

/// Ignore stale startup echoes until the connector confirms the complete
/// saved permission set. Thereafter the connector may publish live changes.
fn sync_permissions(lease: &Lease, config: &mut Value, gateway: &Value) -> bool {
    if config["configured"] != true || !gateway["scopes"].is_object() {
        return false;
    }
    let matches = host_access::host_access_matches_gateway(config, gateway);
    if !lease.synchronized.get() {
        lease.synchronized.set(matches);
        return false;
    }
    if matches {
        return false;
    }
    config["masterEnabled"] = gateway["master_enabled"].as_bool().unwrap_or(false).into();
    config["scopes"] = host_access::normalize_host_access_scopes(&gateway["scopes"], &json!({}));
    true
}
