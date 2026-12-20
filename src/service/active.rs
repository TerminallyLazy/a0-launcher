//! Legacy single-active Instance actions. Keep the previous Instance until the
//! replacement's UI is reachable. A retained version is borrowed, never deleted
//! as part of undoing a failed switch.
#[cfg(test)]
mod tests;

use super::{
    Operation, Service, ack, container_id,
    dashboard::array,
    engine::{self, Engine},
    error,
    inventory::{active_name, retained_name},
    specs, text,
};
use anyhow::{Result, ensure};
use serde_json::{Value, json};

enum Intent {
    Start,
    Stop,
    Delete(String),
    Activate(String),
    Update,
}

impl Intent {
    fn parse(action: &str, body: &Value) -> Result<Self> {
        let id = || container_id(text(&body["containerId"])).map(str::to_owned);
        Ok(match action {
            "startActive" => Self::Start,
            "stopActive" => Self::Stop,
            "deleteRetainedInstance" => Self::Delete(id()?),
            "activateRetainedInstance" => {
                ack(&body["dataLossAck"])?;
                Self::Activate(id()?)
            }
            "updateToLatest" => {
                ack(&body["dataLossAck"])?;
                Self::Update
            }
            _ => return Err(error("INVALID_INPUT", "Unknown active Instance action.")),
        })
    }

    fn kind(&self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Stop => "stop",
            Self::Delete(_) => "delete_instance",
            Self::Activate(_) => "rollback",
            Self::Update => "update",
        }
    }
}

fn owned(row: &Value) -> bool {
    // listContainers deliberately includes custom and other Launcher-managed
    // images. Only the selected backend's own versions can be switched here.
    row["isBackendImage"] == true && container_id(text(&row["containerId"])).is_ok()
}

pub(super) fn retained(repo: &str, row: &Value) -> Option<Value> {
    if !owned(row) {
        return None;
    }
    let prefix = format!("a0-svc-retained__{}__", repo.replace('/', "-"));
    let name = text(&row["containerName"]);
    let (stamp, tag) = name.strip_prefix(&prefix)?.split_once("__")?;
    if stamp.len() != 16 || tag.is_empty() {
        return None;
    }
    let time = chrono::NaiveDateTime::parse_from_str(stamp, "%Y%m%dT%H%M%SZ").ok()?;
    Some(
        json!({"containerId":row["containerId"],"containerName":name,
        "versionTag":tag,"retainedAt":time.format("%Y-%m-%dT%H:%M:%SZ").to_string()}),
    )
}

fn current<'a>(rows: &'a Value, name: &str) -> Option<&'a Value> {
    array(rows)
        .iter()
        .find(|row| row["containerName"] == name && owned(row))
}

fn selected<'a>(rows: &'a Value, repo: &str, id: &str) -> Result<&'a Value> {
    array(rows)
        .iter()
        .find(|row| row["containerId"] == id && retained(repo, row).is_some())
        .ok_or_else(|| error("INSTANCE_NOT_FOUND", "Retained Instance not found."))
}

fn expired(repo: &str, rows: &Value, policy: &Value, previous: &str) -> Vec<String> {
    let keep = policy["keepCount"].as_u64().unwrap_or(1).clamp(1, 20) as usize;
    let mut items: Vec<_> = array(rows)
        .iter()
        .filter_map(|row| retained(repo, row))
        .collect();
    // Keep the version we just left even when clocks move backwards or two
    // switches land in the same second.
    items.sort_by(|a, b| {
        (b["containerId"] == previous)
            .cmp(&(a["containerId"] == previous))
            .then_with(|| text(&b["retainedAt"]).cmp(text(&a["retainedAt"])))
    });
    items
        .into_iter()
        .skip(keep)
        .filter(|r| r["containerId"] != previous)
        .map(|r| text(&r["containerId"]).to_owned())
        .collect()
}

fn running(row: &Value) -> bool {
    text(&row["state"]).eq_ignore_ascii_case("running")
}

async fn set_running(engine: &Engine, id: &str, start: bool) -> Result<()> {
    let result = if start {
        engine.call("startContainer", json!([id])).await
    } else {
        engine.call("stopContainer", json!([id,{"t":10}])).await
    };
    match result {
        // Docker returns 304 when the requested state has already been reached.
        Ok(_) => Ok(()),
        Err(e) if engine::status(&e) == Some(304) => Ok(()),
        Err(e) => Err(e),
    }
}

async fn rename(engine: &Engine, id: &str, name: &str) -> Result<()> {
    if let Err(e) = engine.call("renameContainer", json!([id, name])).await {
        // A lost response can follow a successful rename. Check by immutable
        // container id before deciding which steps to undo.
        if engine::status(&e).is_none()
            && let Ok(inspect) = engine.call("inspectContainer", json!([id])).await
            && text(&inspect["Name"]).trim_start_matches('/') == name
        {
            return Ok(());
        }
        return Err(e);
    }
    Ok(())
}

enum Replacement<'a> {
    Created(String),
    Selected(&'a Value),
}

struct Switch<'a> {
    engine: &'a Engine,
    active: String,
    previous: Option<&'a Value>,
    stopped: bool,
    parked: bool,
    replacement: Option<Replacement<'a>>,
}

impl<'a> Switch<'a> {
    fn new(engine: &'a Engine, repo: &str, rows: &'a Value) -> Self {
        let active = active_name(repo);
        let previous = current(rows, &active);
        Self {
            engine,
            active,
            previous,
            stopped: false,
            parked: false,
            replacement: None,
        }
    }

    fn previous_id(&self) -> &str {
        self.previous.map_or("", |p| text(&p["containerId"]))
    }

    async fn park(&mut self, retained: &str) -> Result<()> {
        let Some(row) = self.previous else {
            return Ok(());
        };
        let id = text(&row["containerId"]);
        if running(row) || text(&row["state"]).is_empty() {
            // Also recover if the stop went through but its response was lost.
            self.stopped = true;
            set_running(self.engine, id, false).await?;
        }
        rename(self.engine, id, retained).await?;
        self.parked = true;
        Ok(())
    }

    async fn promote(&mut self, target: &'a Value) -> Result<()> {
        let id = text(&target["containerId"]);
        rename(self.engine, id, &self.active).await?;
        self.replacement = Some(Replacement::Selected(target));
        if !running(target) {
            set_running(self.engine, id, true).await?;
        }
        Ok(())
    }

    async fn undo(&self) -> bool {
        let mut ok = true;
        match &self.replacement {
            Some(Replacement::Created(id)) => {
                if let Err(e) = self
                    .engine
                    .call("deleteContainer", json!([id,{"force":true}]))
                    .await
                {
                    ok = engine::status(&e) == Some(404);
                }
            }
            Some(Replacement::Selected(row)) => {
                let id = text(&row["containerId"]);
                if !running(row) {
                    ok &= set_running(self.engine, id, false).await.is_ok();
                }
                // Return the candidate to its original retained name before
                // reclaiming the active name for the previous version.
                ok &= rename(self.engine, id, text(&row["containerName"]))
                    .await
                    .is_ok();
            }
            None => {}
        }
        if self.parked {
            ok &= rename(self.engine, self.previous_id(), &self.active)
                .await
                .is_ok();
        }
        if self.stopped {
            ok &= set_running(self.engine, self.previous_id(), true)
                .await
                .is_ok();
        }
        ok
    }
}

fn check_cancel(op: &Operation) -> Result<()> {
    ensure!(!op.cancel.is_cancelled(), error("OP_CANCELED", "Canceled"));
    Ok(())
}

impl Service {
    pub(super) async fn active_action(&self, action: &str, body: &Value) -> Result<Value> {
        let intent = Intent::parse(action, body)?;
        self.operation(intent.kind(), "", "", move |app, op| async move {
            let engine = app.engine().await?;
            let done = match intent {
                Intent::Start | Intent::Stop => {
                    let start = matches!(intent, Intent::Start);
                    op.progress(
                        json!({"message":if start{"Starting"}else{"Stopping"},"progress":null}),
                    );
                    let rows = engine
                        .call("listContainers", json!([app.image_repo]))
                        .await?;
                    let active = current(&rows, &active_name(&app.image_repo))
                        .ok_or_else(|| error("NO_ACTIVE_INSTANCE", "No active Instance."))?;
                    let id = text(&active["containerId"]);
                    if start {
                        if !running(active) {
                            set_running(&engine, id, true).await?;
                        }
                        app.wait_with_progress(&engine, id, "Starting (waiting for UI)", &op)
                            .await?;
                        "Started"
                    } else {
                        app.stop_local(&engine, active).await?;
                        "Stopped"
                    }
                }
                Intent::Delete(id) => {
                    let rows = engine
                        .call("listContainers", json!([app.image_repo]))
                        .await?;
                    ensure!(
                        !current(&rows, &active_name(&app.image_repo))
                            .is_some_and(|row| row["containerId"] == id),
                        error(
                            "CANNOT_DELETE_ACTIVE",
                            "You cannot delete the active Instance."
                        )
                    );
                    selected(&rows, &app.image_repo, &id)?;
                    engine
                        .call("deleteContainer", json!([id,{"force":true}]))
                        .await?;
                    app.forget_local(&id).await;
                    "Deleted"
                }
                Intent::Activate(id) => {
                    app.switch_active(&engine, Some(&id), &op).await?;
                    "Completed"
                }
                Intent::Update => {
                    app.switch_active(&engine, None, &op).await?;
                    "Completed"
                }
            };
            op.progress(json!({"progress":100,"message":done}));
            Ok(())
        })
    }

    async fn available_update(&self, engine: &Engine, op: &Operation) -> Result<String> {
        op.progress(json!({"message":"Checking for updates","progress":null}));
        let latest = self.latest_official_release().await?;
        op.progress(json!({"targetTag":latest,"message":"Verifying availability"}));
        let digest = self
            .registry("getRemoteDigest", json!([self.image_repo, latest]))
            .await?;
        ensure!(
            digest["exists"] == true,
            error(
                "NOT_YET_AVAILABLE",
                "The newest version is not available yet. Please try again later."
            )
        );
        check_cancel(op)?;
        self.pull_backend(engine, &latest, op).await?;
        op.progress(json!({"message":"Switching versions","progress":null,"canCancel":false}));
        Ok(latest)
    }

    async fn switch_active(
        &self,
        engine: &Engine,
        retained_id: Option<&str>,
        op: &Operation,
    ) -> Result<()> {
        let repo = &self.image_repo;
        let policy = self.store("readRetentionPolicy", json!([])).await?;
        // Complete every fallible preflight, including the cancellable pull,
        // before stopping or renaming any container.
        let update = if retained_id.is_none() {
            let preferences = self.store("readPortPreferences", json!([])).await?;
            Some((self.available_update(engine, op).await?, preferences))
        } else {
            op.progress(json!({"message":"Preparing rollback","progress":null}));
            None
        };
        let rows = engine.call("listContainers", json!([repo])).await?;
        let mut transaction = Switch::new(engine, repo, &rows);
        let selected = retained_id
            .map(|id| selected(&rows, repo, id))
            .transpose()?;
        if let Some(row) = selected {
            op.progress(json!({"targetTag":row["tag"]}));
        }
        let mut options = json!({});
        if update.is_some()
            && let Some(old) = transaction.previous
        {
            let inspect = engine
                .call("inspectContainer", json!([old["containerId"]]))
                .await?;
            options["portMappings"] = specs::replacement_mappings(&inspect);
            options["instanceName"] = old["instanceName"].clone();
        }
        check_cancel(op)?;
        let result = async {
            if let Some(old) = transaction.previous {
                op.progress(json!({"message":"Stopping current version","progress":null}));
                transaction
                    .park(&retained_name(repo, text(&old["tag"])))
                    .await?;
                // A replacement can bind the same URL. Retire the previous
                // tab's cookies and Host access lease before starting it.
                self.end_local_session(old);
            }
            check_cancel(op)?;
            let (id, message) = if let Some(target) = selected {
                op.progress(json!({"message":"Starting selected version","progress":null}));
                transaction.promote(target).await?;
                (
                    text(&target["containerId"]).to_owned(),
                    "Starting selected version (waiting for UI)",
                )
            } else {
                let (tag, preferences) = update
                    .as_ref()
                    .ok_or_else(|| error("NO_RELEASES", "No official releases available."))?;
                op.progress(json!({"message":"Starting new version","progress":null}));
                let created = self
                    .create_active(engine, tag, preferences, &options)
                    .await?;
                let id = container_id(text(&created["containerId"]))?.to_owned();
                ensure!(
                    id != transaction.previous_id(),
                    error("CREATE_FAILED", "Unexpected container identity.")
                );
                transaction.replacement = Some(Replacement::Created(id.clone()));
                (id, "Starting new version (waiting for UI)")
            };
            self.wait_with_progress(engine, &id, message, op).await?;
            check_cancel(op)
        }
        .await;
        if let Err(e) = result {
            op.progress(json!({"message":"Restoring previous state","canCancel":false}));
            ensure!(
                transaction.undo().await,
                error(
                    "ROLLBACK_FAILED",
                    "Unable to restore the previous Instance automatically. Refresh and check your Instances before retrying."
                )
            );
            return Err(e);
        }
        // A refresh or prune error after a healthy handoff must never remove
        // the new active Instance or roll the user back unnecessarily.
        if let Ok(rows) = engine.call("listContainers", json!([repo])).await {
            for id in expired(repo, &rows, &policy, transaction.previous_id()) {
                if op.cancel.is_cancelled() {
                    break;
                }
                if engine
                    .call("deleteContainer", json!([id,{"force":false}]))
                    .await
                    .is_ok()
                {
                    self.forget_local(&id).await;
                }
            }
        }
        Ok(())
    }
}
