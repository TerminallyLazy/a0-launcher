//! The main Launcher document owns one project capability. Browser input can
//! name an allowed file in that project, never a directory or an executable.
mod cli;
pub(super) use cli::credential_helper;
mod files;
pub(crate) use files::MAX_BYTES;
mod output;
#[cfg(test)]
mod tests;

use super::{Operation, Service, command, error, public_error, specs, text};
use anyhow::{Result, ensure};
use files::{FileKind, Project, Target};
use serde_json::{Value, json};
use std::{cell::RefCell, path::PathBuf};
use tokio::task::spawn_blocking;
use tokio_util::sync::CancellationToken;

#[derive(Default)]
pub(super) struct Projects {
    current: RefCell<Option<Project>>,
    document: RefCell<CancellationToken>,
}

impl Projects {
    fn replace(&self, next: Option<Project>) {
        if let Some(previous) = self.current.replace(next) {
            previous.cancel.cancel();
        }
    }

    fn target(&self, body: &Value, save: bool) -> Result<Target> {
        let current = self.current.borrow();
        let project = current
            .as_ref()
            .filter(|p| p.token == text(&body["projectToken"]))
            .ok_or_else(expired)?;
        project.target(text(&body["fileName"]), save)
    }
}

fn expired() -> anyhow::Error {
    error("PROJECT_EXPIRED", "Open the developer project again.")
}

fn canceled() -> anyhow::Error {
    error("OP_CANCELED", "Canceled")
}

impl Service {
    pub(super) fn close_projects(&self) {
        self.projects.document.take().cancel();
        self.projects.replace(None);
    }

    pub(super) async fn project_action(
        &self,
        surface: &str,
        action: &str,
        body: &Value,
    ) -> Result<Value> {
        ensure!(
            surface == "main" && body.is_object() && !self.closing.is_cancelled(),
            error("INVALID_INPUT", "Invalid request")
        );
        match action {
            "openDeveloperProject" => self.choose_project(body["mode"] == "file").await,
            "exportDeveloperFile" => self.export_file(body).await,
            "saveDeveloperProjectFile" => self.save_file(body).await,
            "inspectDeveloperProject" | "runDeveloperProject" => {
                let inspect = action == "inspectDeveloperProject";
                let name = text(&body["action"]);
                let action = cli::Action::parse(name, inspect)?;
                let target = self.projects.target(body, false)?;
                let request = cli::Request::new(target, action, text(&body["imageTag"]))?;
                request.target.check().await?;
                if inspect {
                    let mut output = self.execute_project(&request, None).await?;
                    if output.is_empty() {
                        output = if name == "logs" {
                            "No project logs.".into()
                        } else {
                            format!("{} is valid.", request.target.name)
                        };
                    }
                    return Ok(json!({"ok":true,"action":name,"output":output}));
                }
                self.operation("developer_project", name, "", move |app, op| async move {
                    let (running, complete) = action.labels();
                    op.progress(json!({
                        "headline":running, "message":running,
                        "detail":format!("Using {}",request.target.name),
                        "developerOutput":"", "progress":null, "indeterminate":true, "canCancel":true
                    }));
                    match app.execute_project(&request, Some(&op)).await {
                        Ok(output) => {
                            let output = if output.is_empty() { complete } else { &output };
                            op.progress(json!({
                                "progress":100, "message":complete, "detail":cli::last_line(output,240),
                                "developerOutput":output
                            }));
                            Ok(())
                        }
                        Err(e) => {
                            if text(&op.snapshot()["developerOutput"]).trim().is_empty() {
                                op.progress(json!({"developerOutput":public_error(&e)["message"]}));
                            }
                            Err(e)
                        }
                    }
                })
            }
            _ => Err(error("INVALID_INPUT", "Invalid developer project action")),
        }
    }

    async fn choose_project(&self, file: bool) -> Result<Value> {
        let document = self.projects.document.borrow().clone();
        let result = self.native("dialog", json!({
            "owner":"main","save":false,
            "title":if file {"Open Docker Project File"} else {"Open Docker Project"},
            "buttonLabel":if file {"Open File"} else {"Open Project"},
            "defaultPath":dirs::home_dir(),
            "properties":if file {json!(["openFile"])} else {json!(["openDirectory","createDirectory"])}
        })).await?;
        let selected = text(&result["filePaths"][0]);
        if result["canceled"] == true || selected.is_empty() {
            return Ok(json!({"canceled":true}));
        }
        ensure!(!document.is_cancelled(), expired());
        let path = PathBuf::from(selected);
        let cancel = document.child_token();
        let (project, reply) = spawn_blocking(move || files::load(&path, file, cancel)).await??;
        ensure!(!document.is_cancelled(), expired());
        self.projects.replace(Some(project));
        Ok(reply)
    }

    async fn save_file(&self, body: &Value) -> Result<Value> {
        let target = self.projects.target(body, true)?;
        let name = target.name.clone();
        let content = files::content(body)?;
        let reply = spawn_blocking(move || target.save(content)).await??;
        let mut current = self.projects.current.borrow_mut();
        let project = current
            .as_mut()
            .filter(|p| p.token == text(&body["projectToken"]))
            .ok_or_else(expired)?;
        project.files.insert(name);
        Ok(reply)
    }

    async fn export_file(&self, body: &Value) -> Result<Value> {
        let document = self.projects.document.borrow().clone();
        let content = files::content(body)?;
        let name = text(&body["fileName"]).trim();
        let suggested = if FileKind::parse(name).is_some() {
            name
        } else {
            "compose.yaml"
        };
        let result = self.native("dialog", json!({
            "owner":"main","save":true, "title":"Export Docker Project File", "buttonLabel":"Export",
            "defaultPath":self.downloads.join(suggested),
            "properties":["createDirectory","showOverwriteConfirmation"]
        })).await?;
        let selected = text(&result["filePath"]);
        if result["canceled"] == true || selected.is_empty() {
            return Ok(json!({"canceled":true}));
        }
        let path = PathBuf::from(selected);
        spawn_blocking(move || files::export(&path, &content, &document)).await?
    }
}
