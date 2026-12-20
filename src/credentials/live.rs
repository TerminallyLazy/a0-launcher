//! Explicit CI acceptance for the OS-backed parent side of the worker pipe.
//! All test builds use a per-process namespace, including on failed runs.
use super::{SERVICE, handle, json};
use anyhow::{Result, ensure};
use std::{env, sync::LazyLock};
use uuid::Uuid;

pub(super) fn service_name() -> &'static str {
    static NAME: LazyLock<String> =
        LazyLock::new(|| format!("{SERVICE}.fixture.{}", Uuid::new_v4()));
    &NAME
}

fn require_hosted_fixture() -> Result<()> {
    for (key, expected) in [
        ("A0_RUN_CREDENTIAL_FIXTURE", "1"),
        ("GITHUB_ACTIONS", "true"),
        ("RUNNER_ENVIRONMENT", "github-hosted"),
        ("GITHUB_REPOSITORY", "TerminallyLazy/a0-launcher"),
        ("GITHUB_EVENT_NAME", "push"),
        ("GITHUB_REF", "refs/heads/codex/migrate-to-rune"),
    ] {
        ensure!(
            env::var(key).as_deref() == Ok(expected),
            "Requires the opt-in hosted runner."
        );
    }
    #[cfg(target_os = "linux")]
    {
        let home = std::fs::canonicalize(env::var("HOME")?)?;
        let temp = std::fs::canonicalize(env::var("RUNNER_TEMP")?)?;
        ensure!(
            home.parent() == Some(temp.as_path())
                && home
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with("launcher-credentials-"))
                && std::fs::canonicalize(env::var("XDG_RUNTIME_DIR")?)? == home.join("run")
                && env::var("DBUS_SESSION_BUS_ADDRESS")?.starts_with("unix:"),
            "Requires an isolated Secret Service session."
        );
    }
    Ok(())
}

struct Account(Uuid);

impl Account {
    fn check(&self, expected: Option<&str>) -> Result<()> {
        let reply = handle("credentialRead", &json!({"id":self.0.to_string()}))
            .map_err(anyhow::Error::msg)?;
        ensure!(
            reply == json!({"secret":expected}),
            "Unexpected credential read."
        );
        Ok(())
    }

    fn write(&self, value: &str) -> Result<()> {
        let reply = handle(
            "credentialWrite",
            &json!({"id":self.0.to_string(),"secret":value}),
        )
        .map_err(anyhow::Error::msg)?;
        ensure!(reply["ok"] == true, "Credential write failed.");
        Ok(())
    }

    fn remove(&self) -> Result<()> {
        let reply = handle("credentialDelete", &json!({"id":self.0.to_string()}))
            .map_err(anyhow::Error::msg)?;
        ensure!(reply["ok"] == true, "Credential removal failed.");
        Ok(())
    }
}

impl Drop for Account {
    fn drop(&mut self) {
        let _ = self.remove();
    }
}

#[test]
#[ignore = "requires a disposable hosted runner with an unlocked credential store"]
fn hosted_credential_store() -> Result<()> {
    require_hosted_fixture()?;
    let first = Account(Uuid::new_v4());
    let other = Account(Uuid::new_v4());
    first.check(None)?;
    first.write("  fixture café 🔑  ")?;
    other.write("independent")?;
    first.check(Some("  fixture café 🔑  "))?;
    first.write("replacement")?;
    first.check(Some("replacement"))?;
    first.remove()?;
    first.remove()?;
    first.check(None)?;
    other.check(Some("independent"))?;
    other.remove()?;
    other.check(None)
}
