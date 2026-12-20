//! Native file consent and the two foreground /a0/usr operations. No host
//! path comes from the renderer or goes into its progress events.
mod archive;
#[cfg(test)]
mod tests;

use super::{Operation, Service, container_id, engine::Engine, error, text, workspace::TARGET};
use anyhow::{Result, ensure};
use futures_util::StreamExt;
use serde_json::{Value, json};
use std::{
    fs::File,
    path::{Path, PathBuf},
};
use tokio::{sync::watch, task::spawn_blocking};
use tokio_util::io::{ReaderStream, StreamReader, SyncIoBridge};

const ROOT: &str = "/a0";

struct Destination {
    path: PathBuf,
    // The native overwrite confirmation covers only the exact chosen name.
    overwrite: bool,
}

fn picker(owner: &str, downloads: &Path, save: bool) -> Value {
    let (title, label, default, properties) = if save {
        let date = chrono::Utc::now().format("%Y-%m-%d");
        (
            "Backup Instance /a0/usr",
            "Backup",
            downloads.join(format!("agent-zero-backup-{date}.zip")),
            json!(["createDirectory", "showOverwriteConfirmation"]),
        )
    } else {
        (
            "Restore Instance /a0/usr",
            "Restore",
            downloads.to_owned(),
            json!(["openFile"]),
        )
    };
    json!({
        "owner":owner, "save":save, "title":title, "buttonLabel":label,
        "defaultPath":default, "properties":properties,
        "filters":[{"name":"Agent Zero backup","extensions":["zip"]}]
    })
}

fn selection(result: &Value, save: bool) -> Result<Option<Destination>> {
    let name = if save {
        text(&result["filePath"])
    } else {
        text(&result["filePaths"][0])
    };
    if result["canceled"] == true || name.trim().is_empty() {
        return Ok(None);
    }
    let mut path = PathBuf::from(name);
    let zip = name.to_ascii_lowercase().ends_with(".zip");
    ensure!(
        save || zip,
        error("INVALID_BACKUP_PATH", "Backup path must be a .zip file")
    );
    if !zip {
        path.as_mut_os_string().push(".zip");
    }
    ensure!(
        path.is_absolute()
            && path.file_name().is_some()
            && !name.contains(['\0', '\r', '\n'])
            && path.to_string_lossy().encode_utf16().count() <= 4096,
        error("INVALID_BACKUP_PATH", "Invalid backup path")
    );
    Ok(Some(Destination {
        path,
        overwrite: save && zip,
    }))
}

impl Service {
    pub(super) async fn backup_action(
        &self,
        surface: &str,
        action: &str,
        body: &Value,
    ) -> Result<Value> {
        ensure!(body.is_object(), error("INVALID_INPUT", "Invalid request"));
        let save = match action {
            "backupLocalInstance" => true,
            "restoreLocalInstance" => false,
            _ => return Err(error("INVALID_INPUT", "Invalid backup action.")),
        };
        let id = container_id(text(&body["containerId"]))?.to_owned();
        let result = self
            .native("dialog", picker(surface, &self.downloads, save))
            .await?;
        let Some(choice) = selection(&result, save)? else {
            return Ok(json!({"canceled":true}));
        };
        // Open the exact picker selection once. A later rename cannot swap
        // the archive between metadata validation and reading the entries.
        let input = if save {
            None
        } else {
            let missing = || error("BACKUP_NOT_FOUND", "Backup file was not found");
            ensure!(
                tokio::fs::metadata(&choice.path)
                    .await
                    .is_ok_and(|m| m.is_file()),
                missing()
            );
            let file = tokio::fs::File::open(&choice.path)
                .await
                .map_err(|_| missing())?;
            ensure!(file.metadata().await.is_ok_and(|m| m.is_file()), missing());
            Some(file.into_std().await)
        };
        let (kind, verb, preparing) = if save {
            ("backup_workspace", "Backing up", "Preparing backup")
        } else {
            ("restore_workspace", "Restoring", "Preparing restore")
        };
        self.operation(kind, "", "", move |app, op| async move {
            op.progress(
                json!({"headline":format!("{verb} {TARGET}"),"message":preparing,"progress":null}),
            );
            let (engine, row) = app.local_target(&id).await?;
            let name = [text(&row["instanceName"]), text(&row["containerName"])]
                .into_iter()
                .find(|s| !s.is_empty())
                .unwrap_or(&id[..id.len().min(12)]);
            op.progress(json!({"headline":format!("{verb} {name}"),"progress":null}));
            let (done, message, count) = match input {
                Some(file) => (
                    "Restored",
                    "Restored",
                    restore(&engine, &id, file, &app.scratch, &op).await?,
                ),
                None => (
                    "Backed up",
                    "Saved",
                    backup(&engine, &id, choice, name, &op).await?,
                ),
            };
            let plural = if count == 1 { "" } else { "s" };
            op.progress(json!({"headline":format!("{done} {name}"),
                "message":format!("{message} {count} file{plural}"),"progress":100}));
            Ok(())
        })
    }
}

async fn backup(
    engine: &Engine,
    id: &str,
    target: Destination,
    name: &str,
    op: &Operation,
) -> Result<usize> {
    op.progress(json!({"message":"Reading /a0/usr data","progress":null}));
    let source = engine.get_archive(id, TARGET).await?;
    let stop = op.cancel.clone();
    // Wake a blocked read as well as stopping compression on shutdown.
    let chunks =
        ReaderStream::with_capacity(source, 64 << 10).take_until(stop.clone().cancelled_owned());
    let reader = SyncIoBridge::new(StreamReader::new(Box::pin(chunks)));
    let name = name.to_owned();
    spawn_blocking(move || archive::write_zip(reader, target, &name, &stop)).await?
}

async fn restore(
    engine: &Engine,
    id: &str,
    file: File,
    scratch: &Path,
    op: &Operation,
) -> Result<usize> {
    op.progress(json!({"message":"Checking backup","progress":null}));
    let scratch = scratch.to_owned();
    let stop = op.cancel.clone();
    let (updates, mut counts) = watch::channel(0);
    let prepared = spawn_blocking(move || archive::read_zip(file, &scratch, &stop, updates));
    while counts.changed().await.is_ok() {
        let count = *counts.borrow_and_update();
        op.progress(
            json!({"message":format!("Restoring /a0/usr files ({count})"), "progress":null}),
        );
    }
    // The anonymous TAR is fully validated before either Docker write. It
    // disappears on close, including a failed or canceled upload.
    let (tar, count) = prepared.await??;
    ensure!(
        !op.cancel.is_cancelled(),
        error("OP_CANCELED", "Restore canceled.")
    );
    op.progress(json!({"message":"Ensuring /a0/usr exists","progress":null}));
    engine
        .call("ensureContainerDirectory", json!([id, TARGET]))
        .await?;
    ensure!(
        !op.cancel.is_cancelled(),
        error("OP_CANCELED", "Restore canceled.")
    );
    op.progress(json!({"message":"Writing /a0/usr data","progress":null}));
    engine
        .put_archive(id, ROOT, tokio::fs::File::from_std(tar))
        .await?;
    Ok(count)
}
