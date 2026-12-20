//! A0 CLI discovery, version checks and supervised maintenance. Finding a
//! compatible executable never authorizes or starts a Host access lease.
mod discovery;
mod maintenance;

use super::{Service, command, error, run};
use anyhow::Result;
use discovery::{compatible, executable};
use serde_json::{Value, json};
use std::{
    cell::{Cell, RefCell},
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::sync::watch;

const PROBE_WAIT: Duration = Duration::from_secs(5);
const MAINTENANCE_WAIT: Duration = Duration::from_secs(180);
type Pending = watch::Receiver<Option<Outcome>>;

#[derive(Default)]
pub(super) struct Cli {
    installed: Cell<bool>,
    ready: RefCell<Option<PathBuf>>,
    pending: RefCell<Option<Pending>>,
}

#[derive(Clone)]
enum Outcome {
    Current(PathBuf),
    Maintained(PathBuf),
    Failed {
        code: &'static str,
        message: &'static str,
        fallback: Option<PathBuf>,
    },
    TimedOut,
}

pub(super) async fn probe_cli(binary: &Path, args: &[&str]) -> Option<String> {
    let output = run(
        command(binary)
            .args(args)
            .env("TERM", "dumb")
            .env("NO_COLOR", "1"),
        PROBE_WAIT,
        1024 * 1024,
    )
    .await
    .ok()?;
    output.status.success().then(|| {
        format!(
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

fn missing(require_gateway: bool) -> anyhow::Error {
    if require_gateway {
        error(
            "CLI_UPDATE_REQUIRED",
            "A0 CLI with Launcher gateway support was not found.",
        )
    } else {
        error(
            "TERMINAL_UNAVAILABLE",
            "A0 CLI was not found. Install a0-connector or add the a0 command to PATH.",
        )
    }
}

impl Service {
    pub(super) async fn find_cli(&self, require_gateway: bool) -> Result<PathBuf> {
        if self.smoke {
            return Err(missing(require_gateway));
        }
        self.locate_cli(require_gateway)
            .await
            .ok_or_else(|| missing(require_gateway))
    }

    pub(super) fn cli_status(&self) -> Value {
        if self.smoke {
            return json!({"installed":false,"status":"idle"});
        }
        let installed = self.cli.installed.get();
        json!({
            "installed": installed,
            "installing": self.cli.pending.borrow().is_some(),
            "command": if installed { "a0" } else { "" },
        })
    }

    pub(super) fn maintain_cli(&self) {
        let app = self.clone();
        self.spawn(async move {
            // Startup and the rest of Launcher remain available while this runs.
            let _ = app.ensure_cli().await;
        });
    }

    pub(super) async fn ensure_cli(&self) -> Result<PathBuf> {
        self.maintain(false).await
    }

    // Called with gateway leases paused. The Launcher updater owns their
    // resumption if the platform installation is cancelled or fails.
    pub(super) async fn update_cli(&self) -> Result<()> {
        self.maintain(true).await.map(drop)
    }

    pub(super) async fn install_cli(&self) -> Result<Value> {
        self.pause_gateways().await?;
        let result = self.update_cli().await;
        self.resume_gateways(true);
        result?;
        Ok(json!({"installed":true, "command":"a0"}))
    }

    async fn maintain(&self, force: bool) -> Result<PathBuf> {
        if self.smoke {
            return Err(missing(false));
        }
        if !force {
            let cached = self.cli.ready.borrow().clone();
            if let Some(path) = cached
                && executable(&path).await
                && self.cli.pending.borrow().is_none()
                && self.cli.ready.borrow().as_ref() == Some(&path)
            {
                return Ok(path);
            }
        }
        loop {
            let pending = self.cli.pending.borrow().clone();
            let receiver = pending.unwrap_or_else(|| {
                let app = self.clone();
                self.supervise_cli(async move { app.check_cli(force).await }, MAINTENANCE_WAIT)
            });
            match wait_cli(receiver).await? {
                // A forced request that joined a startup check still needs to
                // run 'a0 update' if that check did no maintenance.
                Outcome::Current(_) if force => continue,
                Outcome::Current(path) | Outcome::Maintained(path) => return Ok(path),
                Outcome::Failed {
                    fallback: Some(path),
                    ..
                } if !force => return Ok(path),
                Outcome::Failed { code, message, .. } => return Err(error(code, message)),
                Outcome::TimedOut => {
                    return Err(error(
                        "CLI_MAINTENANCE_TIMEOUT",
                        "A0 CLI maintenance timed out. It may still be running.",
                    ));
                }
            }
        }
    }

    fn supervise_cli(
        &self,
        job: impl Future<Output = Outcome> + 'static,
        wait: Duration,
    ) -> Pending {
        let (result, receiver) = watch::channel(None);
        self.cli.pending.replace(Some(receiver.clone()));
        self.emit_cached();
        let app = self.clone();
        self.spawn(async move {
            // Time out the callers, never the updater's inherited pipes or
            // the temporary installer. Hold the slot until actual completion.
            let mut job = std::pin::pin!(job);
            let completed = match tokio::time::timeout(wait, &mut job).await {
                Ok(outcome) => outcome,
                Err(_) => {
                    result.send_replace(Some(Outcome::TimedOut));
                    job.await
                }
            };
            let ready = match &completed {
                Outcome::Current(path) | Outcome::Maintained(path) => Some(path.clone()),
                Outcome::Failed { fallback, .. } => fallback.clone(),
                Outcome::TimedOut => None,
            };
            app.cli.ready.replace(ready);
            app.cli.pending.take();
            app.emit_cached();
            if result.borrow().is_none() {
                result.send_replace(Some(completed));
            }
        });
        receiver
    }

    async fn check_cli(&self, force: bool) -> Outcome {
        let failure = if let Some(path) = self.system_cli().await
            && compatible(&path).await
        {
            if !force && !maintenance::outdated(&path).await {
                return Outcome::Current(path);
            }
            maintenance::update(&path)
                .await
                .err()
                .map(|_| ("CLI_UPDATE_FAILED", "A0 CLI update did not complete."))
        } else {
            maintenance::install(&self.scratch)
                .await
                .err()
                .map(|_| ("CLI_INSTALL_FAILED", "Could not install A0 CLI."))
        };

        if failure.is_none()
            && let Some(path) = self.system_cli().await
            && compatible(&path).await
        {
            return Outcome::Maintained(path);
        }
        // Keep a working installation or sibling even when offline. A manual
        // request must still report failure, and never fall back to installing
        // over a compatible CLI after a failed update.
        let (code, message) = failure.unwrap_or((
            "CLI_INSTALL_FAILED",
            "The installed A0 CLI does not provide Launcher Host access.",
        ));
        Outcome::Failed {
            code,
            message,
            fallback: self.find_cli(true).await.ok(),
        }
    }
}

async fn wait_cli(mut receiver: Pending) -> Result<Outcome> {
    if receiver.borrow().is_some() {
        return Err(error(
            "CLI_MAINTENANCE_BUSY",
            "A0 CLI maintenance is still running.",
        ));
    }
    receiver.changed().await?;
    let outcome = receiver
        .borrow_and_update()
        .clone()
        .expect("CLI completion");
    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::code;

    #[cfg(unix)]
    pub(super) fn script(directory: &Path, name: &str, commands: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = directory.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{commands}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        path
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn updater_requires_its_success_line_and_a_successful_exit() {
        let dir = tempfile::tempdir().unwrap();
        let update = |cmd: &str| script(dir.path(), "a0", cmd);
        let binary = update(
            r#"
            [ "$*" = "update" ] || exit 1
            ( sleep 0.03; printf 'Update complete. Run a0.\r\n' ) &
            exit 0"#,
        );
        maintenance::update(&binary).await.unwrap();
        for command in [
            "echo 'Handing off update to a separate process.'",
            "echo 'not Update complete. Run a0.'",
            "echo 'Update complete. Run a0.'; exit 7",
            "echo 'Update complete. Run a0.' >&2",
        ] {
            assert!(maintenance::update(&update(command)).await.is_err());
        }
    }

    #[tokio::test]
    async fn one_failed_update_keeps_a_compatible_cli_but_informs_manual_callers() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let dir = tempfile::tempdir().unwrap();
                let app = Service::fixture(dir.path());
                app.cli.installed.set(true);
                app.supervise_cli(
                    async {
                        Outcome::Failed {
                            code: "CLI_UPDATE_FAILED",
                            message: "A0 CLI update did not complete.",
                            fallback: Some("compatible".into()),
                        }
                    },
                    MAINTENANCE_WAIT,
                );
                assert_eq!(app.cli_status()["command"], "a0");
                let (automatic, manual) = tokio::join!(app.ensure_cli(), app.update_cli());
                assert_eq!(automatic.unwrap(), Path::new("compatible"));
                assert_eq!(code(&manual.unwrap_err()), "CLI_UPDATE_FAILED");
                assert_eq!(app.cli_status()["installing"], false);
            })
            .await;
    }

    #[tokio::test]
    async fn timed_out_callers_leave_one_supervised_job_until_completion() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let dir = tempfile::tempdir().unwrap();
                let app = Service::fixture(dir.path());
                let (release, exited) = tokio::sync::oneshot::channel();
                let mut slot = app.supervise_cli(
                    async move {
                        exited.await.unwrap();
                        Outcome::Maintained("finished".into())
                    },
                    Duration::ZERO,
                );
                assert_eq!(
                    app.cli_status(),
                    json!({"installed":false,"installing":true,"command":""})
                );
                let error = app.ensure_cli().await.unwrap_err();
                assert_eq!(code(&error), "CLI_MAINTENANCE_TIMEOUT");
                let busy = app.update_cli().await.unwrap_err();
                assert_eq!(code(&busy), "CLI_MAINTENANCE_BUSY");
                assert_eq!(app.cli_status()["installing"], true);
                slot.changed().await.unwrap();
                release.send(()).unwrap();
                assert!(slot.changed().await.is_err());
                assert_eq!(app.cli_status()["installing"], false);
                assert_eq!(
                    app.cli.ready.borrow().as_deref(),
                    Some(Path::new("finished"))
                );
            })
            .await;
    }
}
