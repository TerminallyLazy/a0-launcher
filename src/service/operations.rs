//! The blocking foreground operation and per-Instance queues are independent.
//! Each callback carries its own id. Late updates cannot mutate the next job.
use super::{Service, State, code, error, now, public_error, text};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    future::Future,
    rc::{Rc, Weak},
    time::Duration,
};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

#[derive(Default)]
pub(super) struct Operations {
    current: Option<Job>,
    background: Vec<Job>,
    tails: HashMap<String, oneshot::Receiver<()>>,
}
struct Job {
    last_sample: Option<std::time::Instant>,
    data: Value,
    cancel: CancellationToken,
}
#[derive(Clone)]
pub(super) struct Operation {
    pub id: String,
    pub cancel: CancellationToken,
    service: Weak<State>,
    background: bool,
}

pub(super) fn container_id(id: &str) -> Result<&str> {
    let id = id.trim();
    ensure!(
        !id.is_empty() && id.len() <= 128 && id.bytes().all(|b| b.is_ascii_hexdigit()),
        error("INVALID_CONTAINER_ID", "Invalid Instance ID.")
    );
    Ok(id)
}
pub(super) fn ack(value: &Value) -> Result<()> {
    ensure!(
        matches!(text(value).trim(), "has_backup" | "proceed_without_backup"),
        error(
            "INVALID_DATA_LOSS_ACK",
            "Please confirm the warning to continue."
        )
    );
    Ok(())
}

impl Operation {
    fn new(service: &Service, background: bool) -> Self {
        let prefix = if background { "bg" } else { "op" };
        Self {
            id: format!("{prefix}_{}", uuid::Uuid::new_v4().simple()),
            cancel: service.closing.child_token(),
            service: Rc::downgrade(&service.0),
            background,
        }
    }
    #[cfg(test)]
    pub(super) fn fixture(service: &Service) -> Self {
        let op = Self::new(service, false);
        service.operations.borrow_mut().current = Some(Job {
            last_sample: None,
            data: json!({"opId":op.id,"status":"running"}),
            cancel: op.cancel.clone(),
        });
        op
    }

    pub fn progress(&self, patch: Value) {
        let Some(svc) = self.service.upgrade().map(Service) else {
            return;
        };
        let payload = {
            let mut operations = svc.operations.borrow_mut();
            let Some(job) = operations.job_mut(&self.id, self.background) else {
                return;
            };
            if !matches!(text(&job.data["status"]), "running" | "queued") {
                return;
            }
            // Docker can report thousands of individual layer samples in one
            // HTTP chunk. Always retain the latest values and publish phase,
            // cancellation, and completion changes immediately.
            let sample = !self.background
                && patch.get("progress").is_some()
                && [
                    "status",
                    "message",
                    "phase",
                    "canCancel",
                    "uiReady",
                    "error",
                ]
                .iter()
                .all(|&key| patch.get(key).is_none_or(|v| job.data.get(key) == Some(v)));
            if let Some(fields) = patch.as_object() {
                for (key, value) in fields {
                    if matches!(
                        key.as_str(),
                        "message"
                            | "progress"
                            | "downloadProgress"
                            | "extractProgress"
                            | "progressStartedAt"
                            | "progressStartValue"
                            | "finishedAt"
                            | "headline"
                            | "detail"
                            | "phase"
                            | "steps"
                            | "canCancel"
                            | "indeterminate"
                            | "uiReady"
                            | "workspaceMigration"
                            | "status"
                            | "error"
                            | "errorCode"
                            | "startedAt"
                            | "developerOutput"
                            | "targetTag"
                    ) {
                        job.data[key] = value.clone();
                    }
                }
            }
            if sample
                && job
                    .last_sample
                    .is_some_and(|t| t.elapsed() < Duration::from_millis(50))
            {
                return;
            }
            job.last_sample = Some(std::time::Instant::now());
            job.data.clone()
        };
        if self.background {
            svc.emit_cached();
        } else {
            svc.publish("docker-manager:progress", payload);
        }
    }
    pub fn snapshot(&self) -> Value {
        self.service
            .upgrade()
            .and_then(|state| {
                state
                    .operations
                    .borrow_mut()
                    .job_mut(&self.id, self.background)
                    .map(|job| job.data.clone())
            })
            .unwrap_or_default()
    }
    fn finish(&self, result: Result<()>) {
        let mut data = json!({"finishedAt":now(),"status":"completed","canCancel":false,"indeterminate":false});
        if self.background {
            data["message"] = "".into();
        }
        if let Err(e) = result {
            let failure = public_error(&e);
            data["status"] = if code(&e) == "OP_CANCELED" {
                "canceled"
            } else {
                "failed"
            }
            .into();
            data["error"] = failure["message"].clone();
            data["errorCode"] = failure["code"].clone();
            if self.background {
                data["message"] = failure["message"].clone();
            }
        }
        self.progress(data);
    }
}
impl Operations {
    fn job_mut(&mut self, id: &str, background: bool) -> Option<&mut Job> {
        if background {
            self.background.iter_mut().find(|op| op.data["opId"] == id)
        } else {
            self.current.as_mut().filter(|op| op.data["opId"] == id)
        }
    }
}

impl Service {
    pub(super) fn current_operation(&self) -> Value {
        self.operations
            .borrow()
            .current
            .as_ref()
            .map(|op| op.data.clone())
            .unwrap_or_default()
    }
    pub(super) fn background_operations(&self) -> Value {
        Value::Array(
            self.operations
                .borrow()
                .background
                .iter()
                .map(|op| op.data.clone())
                .collect(),
        )
    }
    async fn refresh_after_operation(&self) {
        tokio::select! {
            biased;
            _=self.closing.cancelled()=>{},
            _=Box::pin(self.refresh_state(false))=>{}
        }
    }

    pub(super) async fn drain_operations(&self) {
        self.jobs.close();
        let op = self.current_operation();
        let grace = if op["status"] == "running"
            && matches!(
                text(&op["type"]),
                "migrate_workspace" | "rollback" | "update" | "activate"
            ) {
            super::ROLLBACK_GRACE
        } else {
            Duration::from_secs(6)
        };
        let _ = tokio::time::timeout(grace, self.jobs.wait()).await;
    }
    pub(super) fn require_idle(&self) -> Result<()> {
        ensure!(
            self.current_operation()["status"] != "running",
            error(
                "OP_IN_PROGRESS",
                "Another operation is already running. Please wait for it to finish."
            )
        );
        Ok(())
    }
    pub(super) fn operation<F, Fut>(
        &self,
        kind: &str,
        target: &str,
        presentation: &str,
        work: F,
    ) -> Result<Value>
    where
        F: FnOnce(Service, Operation) -> Fut + 'static,
        Fut: Future<Output = Result<()>> + 'static,
    {
        self.require_idle()?;
        let op = Operation::new(self, false);
        let migration = kind == "migrate_workspace";
        let mut data = json!({
            "opId":op.id,"type":kind,"status":"running","startedAt":now(),
            "targetTag":(!migration && !target.is_empty()).then_some(target),
            "presentation":if presentation=="toast"{"toast"}else{"modal"},
            "canCancel":false,"indeterminate":false,"phase":null
        });
        if migration {
            data["containerId"] = container_id(target)?.into();
        }
        self.operations.borrow_mut().current = Some(Job {
            data: data.clone(),
            last_sample: None,
            cancel: op.cancel.clone(),
        });
        self.publish("docker-manager:progress", data);
        let app = self.clone();
        let reply = json!({"opId":op.id});
        self.jobs.spawn_local(async move {
            if app.closing.is_cancelled() {
                return;
            }
            let result = Box::pin(work(app.clone(), op.clone())).await;
            op.finish(result);
            app.refresh_after_operation().await;
        });
        Ok(reply)
    }

    pub(super) fn enqueue_instance<F, Fut>(
        &self,
        kind: &str,
        id: &str,
        message: &str,
        work: F,
    ) -> Result<Value>
    where
        F: FnOnce(Service, Operation) -> Fut + 'static,
        Fut: Future<Output = Result<()>> + 'static,
    {
        let id = container_id(id)?.to_owned();
        let op = Operation::new(self, true);
        let (done, tail) = oneshot::channel();
        let previous = {
            let mut ops = self.operations.borrow_mut();
            ensure!(
                !ops.current.as_ref().is_some_and(|job| {
                    job.data["type"] == "migrate_workspace"
                        && job.data["status"] == "running"
                        && job.data["containerId"] == id
                }),
                error(
                    "OP_IN_PROGRESS",
                    "Wait for this Instance's storage migration to finish."
                )
            );
            if kind == "stop" {
                for queued in ops
                    .background
                    .iter_mut()
                    .filter(|job| job.data["containerId"] == id)
                {
                    let status = text(&queued.data["status"]);
                    if !matches!(status, "queued" | "running") {
                        continue;
                    }
                    if queued.data["type"] == "stop" {
                        return Ok(
                            json!({"opId":queued.data["opId"],"queued":status=="queued","background":true}),
                        );
                    }
                    if status == "running"
                        && matches!(text(&queued.data["type"]), "start" | "restart")
                    {
                        queued.data["message"] = "Stopping".into();
                        queued.cancel.cancel();
                    }
                }
            }
            let data = json!({
                "opId":op.id,"type":kind,"status":"queued","queuedAt":now(),"containerId":id,
                "startedAt":null,"finishedAt":null,"message":message,"error":null,"errorCode":null
            });
            ops.background.push(Job {
                data,
                last_sample: None,
                cancel: op.cancel.clone(),
            });
            ops.tails.insert(id.clone(), tail)
        };
        self.emit_cached();
        let reply = json!({"opId":op.id,"queued":true,"background":true});
        let app = self.clone();
        self.jobs.spawn_local(async move {
            if let Some(previous) = previous {
                let _ = previous.await;
            }
            if app.closing.is_cancelled() {
                return;
            }
            op.progress(json!({"status":"running","startedAt":now()}));
            let result = Box::pin(work(app.clone(), op.clone())).await;
            app.refresh_after_operation().await;
            op.finish(result);
            let _ = done.send(());
            {
                let mut ops = app.operations.borrow_mut();
                if ops
                    .tails
                    .get_mut(&id)
                    .is_some_and(|rx| rx.try_recv().is_ok())
                {
                    ops.tails.remove(&id);
                }
            }
            tokio::select! {
                _=app.closing.cancelled()=>return,
                _=tokio::time::sleep(Duration::from_secs(2))=>{}
            }
            app.operations
                .borrow_mut()
                .background
                .retain(|job| job.data["opId"] != op.id);
            app.emit_cached();
        });
        Ok(reply)
    }

    pub(super) fn cancel_operation(&self, id: &str) -> Result<Value> {
        ensure!(
            !id.is_empty(),
            error("INVALID_OP_ID", "Invalid operation ID.")
        );
        let (cancel, developer) = {
            let ops = self.operations.borrow();
            let job = ops
                .current
                .as_ref()
                .filter(|job| job.data["opId"] == id)
                .ok_or_else(|| error("OP_NOT_FOUND", "No operation is currently running."))?;
            if job.data["status"] != "running"
                || job.data["canCancel"] != true
                || job.cancel.is_cancelled()
            {
                return Ok(json!({"canceled":false}));
            }
            (job.cancel.clone(), job.data["type"] == "developer_project")
        };
        let op = Operation {
            id: id.into(),
            cancel,
            background: false,
            service: Rc::downgrade(&self.0),
        };
        op.progress(json!({
            "message":"Canceling","detail":if developer{"Canceling Docker action..."}else{"Canceling download..."},
            "progress":null,"indeterminate":true,"canCancel":false
        }));
        op.cancel.cancel();
        Ok(json!({"canceled":true}))
    }

    pub(super) async fn require_local(&self, id: &str) -> Result<Value> {
        Ok(self.local_target(id).await?.1)
    }
    pub(super) async fn local_target(&self, id: &str) -> Result<(super::engine::Engine, Value)> {
        let id = container_id(id)?;
        let engine = self.engine().await?;
        let records = engine
            .call("listContainers", json!([self.image_repo]))
            .await?;
        records
            .as_array()
            .and_then(|items| items.iter().find(|row| row["containerId"] == id))
            .cloned()
            .map(|target| (engine, target))
            .ok_or_else(|| error("INSTANCE_NOT_FOUND", "Instance not found."))
    }
}

impl Service {
    pub(super) async fn wait_with_progress(
        &self,
        engine: &super::engine::Engine,
        id: &str,
        message: &str,
        op: &Operation,
    ) -> Result<String> {
        op.progress(json!({"message":message,"progress":null,"canCancel":false}));
        let wait = self.wait_for_ui(engine, id, 300_000, &op.cancel);
        tokio::pin!(wait);
        let started = tokio::time::Instant::now();
        loop {
            tokio::select! {
                result=&mut wait=>return result,
                _=tokio::time::sleep(Duration::from_secs(1))=>{
                    op.progress(json!({"message":format!("{message} - {}s",started.elapsed().as_secs()),"progress":null}));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use tokio::{task::LocalSet, time::timeout};

    fn offline(path: &std::path::Path) -> Service {
        let mut app = Service::fixture(path);
        // Exercise the real scheduler and shutdown. The smoke profile
        // disables discovery on the post-operation refresh.
        Rc::get_mut(&mut app.0).unwrap().smoke = true;
        app
    }

    #[tokio::test(flavor = "current_thread")]
    async fn stop_is_serialized_deduplicated_and_cancels_the_current_start() {
        let temp = tempfile::tempdir().unwrap();
        let app = offline(temp.path());
        LocalSet::new()
            .run_until(async {
                let (started, ready) = oneshot::channel();
                let (stopped, finished) = oneshot::channel();
                let first = app
                    .enqueue_instance("start", "ab", "Starting", move |_, op| async move {
                        started.send(()).unwrap();
                        op.cancel.cancelled().await;
                        Err(error("OP_CANCELED", "Canceled"))
                    })
                    .unwrap();
                ready.await.unwrap();
                let next = app
                    .enqueue_instance("stop", "ab", "Stopping", move |app, _| async move {
                        let before = app.background_operations();
                        stopped
                            .send((before[0].clone(), before[1].clone()))
                            .unwrap();
                        Ok(())
                    })
                    .unwrap();
                let duplicate = app
                    .enqueue_instance("stop", "ab", "Stopping", |_, _| async {
                        panic!("duplicate stop")
                    })
                    .unwrap();
                assert_eq!(next["opId"], duplicate["opId"]);
                let (start, stop) = timeout(Duration::from_secs(2), finished)
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(start["opId"], first["opId"]);
                assert_eq!(start["status"], "canceled");
                assert_eq!(stop["status"], "running");
                app.closing.cancel();
                app.drain_operations().await;
                assert!(app.operations.borrow().tails.is_empty());
            })
            .await
    }

    #[tokio::test(flavor = "current_thread")]
    async fn migration_reserves_the_source_before_its_first_await() {
        let temp = tempfile::tempdir().unwrap();
        let app = offline(temp.path());
        LocalSet::new()
            .run_until(async {
                app.operation("migrate_workspace", "ab", "", |_, _| async { Ok(()) })
                    .unwrap();
                let result =
                    app.enqueue_instance("stop", "ab", "Stopping", |_, _| async { Ok(()) });
                assert_eq!(code(&result.unwrap_err()), "OP_IN_PROGRESS");
                assert!(
                    app.enqueue_instance("stop", "cd", "Stopping", |_, _| async { Ok(()) })
                        .is_ok()
                );
                app.closing.cancel();
                app.drain_operations().await;
            })
            .await;
    }

    #[tokio::test(flavor = "current_thread")]
    async fn foreground_cancel_requires_the_live_id_and_shutdown_waits_for_rollback() {
        let temp = tempfile::tempdir().unwrap();
        let app = offline(temp.path());
        LocalSet::new()
            .run_until(async {
                let (started, ready) = oneshot::channel();
                let rollback = Rc::new(Cell::new(false));
                let done = rollback.clone();
                let request = app
                    .operation("switch", "v1", "", move |_, op| async move {
                        op.progress(json!({"canCancel":true}));
                        started.send(()).unwrap();
                        op.cancel.cancelled().await;
                        tokio::task::yield_now().await;
                        done.set(true);
                        Err(error("OP_CANCELED", "Canceled"))
                    })
                    .unwrap();
                let id = text(&request["opId"]);
                assert_eq!(app.cancel_operation(id).unwrap()["canceled"], false);
                ready.await.unwrap();
                assert_eq!(code(&app.require_idle().unwrap_err()), "OP_IN_PROGRESS");
                assert_eq!(
                    code(&app.cancel_operation("stale").unwrap_err()),
                    "OP_NOT_FOUND"
                );
                assert_eq!(app.cancel_operation(id).unwrap()["canceled"], true);
                assert_eq!(app.cancel_operation(id).unwrap()["canceled"], false);
                app.closing.cancel();
                app.drain_operations().await;
                assert!(rollback.get());
                assert_eq!(app.current_operation()["status"], "canceled");
            })
            .await
    }
}
