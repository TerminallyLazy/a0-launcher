//! A Tag request belongs to one live tab, its current Host access lease, and
//! its explicitly permitted Computer Use backend. Neither the overlaid UI nor
//! a connected Instance can redirect the CLI or choose a local program.
use super::{Service, cli, command, dashboard::array, error, gateway, text};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::process::Stdio;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader};

const MAX_LINE: usize = 1024 * 1024;
const MAX_OUTPUT: usize = 4 * MAX_LINE;
const MAX_RESULT: usize = 16_384;

pub(super) fn bounded(s: &str, max: usize) -> String {
    s.chars().filter(|ch| *ch != '\0').take(max).collect()
}
pub(super) fn valid_profile(profile: &str) -> bool {
    profile.len() <= 64
        && profile
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        && profile
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}
pub(super) fn attachment_refs(input: &Value) -> Result<Vec<String>> {
    let items = array(input);
    ensure!(
        items.len() <= 129,
        error(
            "A0_TAG_ATTACHMENTS_INVALID",
            "A0 Tag received too many attachment references."
        )
    );
    let mut refs = Vec::new();
    for item in items {
        let path = text(item).trim();
        let name = path.strip_prefix("/a0/usr/uploads/").unwrap_or_default();
        ensure!(
            name.len() <= 255
                && name
                    .as_bytes()
                    .first()
                    .is_some_and(u8::is_ascii_alphanumeric)
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)),
            error(
                "A0_TAG_ATTACHMENT_INVALID",
                "A0 Tag received an invalid attachment reference."
            )
        );
        if !refs.iter().any(|s| s == path) {
            refs.push(path.to_owned());
        }
    }
    Ok(refs)
}

fn readiness(tab: &Value) -> Value {
    let no = |status: &str, code: &str, message: &str| json!({"ready":false,"status":status,"code":code,"message":message});
    let needs_permission = || {
        no(
            "needs_computer_use",
            "COMPUTER_USE_DISABLED",
            "Allow Computer Use for the selected Instance to capture and use A0 Tag.",
        )
    };
    if tab.is_null() {
        return no(
            "waiting_for_instance",
            "A0_TAG_INSTANCE_CLOSED",
            "Open the selected Agent Zero Instance in a Launcher tab or detached window.",
        );
    }
    let config = &tab["hostAccessConfig"];
    if config["configured"] != true || config["masterEnabled"] == false {
        return no(
            "waiting_for_gateway",
            "A0_TAG_HOST_ACCESS_REQUIRED",
            "Turn on Host access for the selected Instance.",
        );
    }
    if config["scopes"]["computer_use"] != true {
        return needs_permission();
    }
    let host = &tab["hostAccess"];
    let gateway = &host["gateway"];
    if host["state"] != "connected" || gateway["state"] != "connected" {
        let code = host["code"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or("A0_TAG_GATEWAY_NOT_READY");
        let message = host["message"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or("Waiting for the selected Instance Host access connection.");
        return no(
            if matches!(code, "CLI_UPDATE_REQUIRED" | "CORE_UPDATE_REQUIRED") {
                "needs_cli_update"
            } else {
                "waiting_for_gateway"
            },
            code,
            message,
        );
    }
    if gateway["master_enabled"] == false || gateway["scopes"]["computer_use"] != true {
        return needs_permission();
    }
    if !array(&gateway["features"]).iter().any(|v| v == "a0_tag_v1") {
        return no(
            "needs_computer_use",
            "A0_TAG_BACKEND_UNSUPPORTED",
            if cfg!(target_os = "linux") {
                "A0 Tag requires the supported Wayland Computer Use backend and current A0 CLI."
            } else {
                "A0 Tag is not available for this Computer Use backend yet."
            },
        );
    }
    json!({"ready":true,"status":"ready","code":"","message":"Ready"})
}

fn unchanged(expected: &Value, current: &Value) -> Result<()> {
    ensure!(
        expected["ready"] == true
            && current["ready"] == true
            && expected["leaseToken"].is_string()
            && expected["leaseToken"] == current["leaseToken"],
        error(
            "A0_TAG_LEASE_CHANGED",
            "The selected Instance connection changed during the request."
        )
    );
    Ok(())
}

impl Service {
    pub(super) fn tag_lease(&self, key: &str) -> Value {
        let key = key.trim();
        let tab = self
            .open_tabs()
            .into_iter()
            .find(|t| t["key"] == key)
            .unwrap_or_default();
        let mut state = readiness(&tab);
        if state["ready"] == true {
            state["leaseKey"] = key.into();
            state["leaseToken"] = format!(
                "{}:{}:{}:{}",
                key,
                text(&tab["id"]),
                self.gateway_epoch(key),
                text(&tab["hostAccess"]["gateway"]["id"])
            )
            .into();
            state["tab"] = tab;
        }
        state
    }
    pub(super) fn check_tag_lease(&self, lease: &Value) -> Result<Value> {
        let mut current = self.tag_lease(text(&lease["leaseKey"]));
        unchanged(lease, &current)?;
        Ok(current["tab"].take())
    }
    pub(super) async fn tag_request(
        &self,
        lease: &Value,
        payload: Value,
        timeout_ms: u64,
    ) -> Result<Value> {
        self.check_tag_lease(lease)?;
        let result = self
            .gateway_request(text(&lease["leaseKey"]), payload, timeout_ms, false)
            .await;
        self.check_tag_lease(lease)?;
        result
    }
    pub(super) async fn run_tag(
        &self,
        lease: &Value,
        profile: &str,
        capture: &Value,
        prompt: &str,
    ) -> Result<Value> {
        let mut tab = self.check_tag_lease(lease)?;
        let cli = self.find_cli(true).await?;
        let help = cli::probe_cli(&cli, &["headless", "--help"])
            .await
            .unwrap_or_default();
        ensure!(
            ["--launcher-tag", "--agent-profile", "--attachment-ref"]
                .iter()
                .all(|flag| help.contains(flag)),
            error("CLI_UPDATE_REQUIRED", "Update A0 CLI to use A0 Tag.")
        );
        let workspace = self.tag_workspace(&tab).await?;
        tab["url"] = tab["gatewayHost"].clone();
        let credentials = self.instance_credentials(&tab).await?;
        self.check_tag_lease(lease)?;
        let host = gateway::host_url(text(&tab["gatewayHost"]));
        ensure!(
            valid_profile(profile) && !host.is_empty() && workspace.is_absolute(),
            error(
                "A0_TAG_LAUNCH_INVALID",
                "A0 Tag could not prepare the selected Instance."
            )
        );
        let mut refs = Vec::new();
        if !text(&capture["attachment_ref"]).is_empty() {
            refs.push(capture["attachment_ref"].clone());
        }
        refs.extend_from_slice(array(&capture["attachment_refs"]));
        let refs = attachment_refs(&Value::Array(refs))?;
        let mut cmd = command(cli);
        cmd.current_dir(&workspace)
            .env("AGENT_ZERO_HOST", &host)
            .env_remove("A0_USERNAME")
            .env_remove("A0_PASSWORD")
            .args([
                "headless",
                "--host",
                &host,
                "--new-chat",
                "--no-docker-discovery",
                "--output",
                "jsonl",
                "--print",
                "--workspace",
            ])
            .arg(&workspace)
            .args(["--launcher-tag", "--agent-profile", profile]);
        for path in &refs {
            cmd.arg("--attachment-ref").arg(path);
        }
        let username = text(&credentials["username"]).trim();
        let password = text(&credentials["password"]);
        if !username.is_empty() && !password.is_empty() {
            cmd.env("A0_USERNAME", username)
                .env("A0_PASSWORD", password);
        }
        let result = execute(&mut cmd, prompt).await?;
        self.check_tag_lease(lease)?;
        Ok(result)
    }
}

fn contract(message: &str) -> anyhow::Error {
    error("A0_TAG_CLI_CONTRACT", message)
}
fn result_record(event: &Value) -> Result<Value> {
    let valid = event["valid"] == true;
    let mode = if valid {
        text(&event["mode"])
    } else {
        "overlay"
    };
    let plain = text(&event["text"]);
    let mut value = bounded(plain, MAX_RESULT);
    value.retain(|ch| matches!(ch, '\t' | '\n' | '\r') || !matches!(ch, '\x01'..='\x1f' | '\x7f'));
    ensure!(
        !valid || (matches!(mode, "replace" | "action") && !value.trim().is_empty()),
        contract("A0 CLI emitted an invalid tag result.")
    );
    if mode == "replace"
        && plain
            .chars()
            .filter(|ch| *ch != '\0')
            .nth(MAX_RESULT)
            .is_some()
    {
        return Ok(
            json!({"valid":false,"mode":"overlay","text":value,"error":"A0_TAG_RESULT_TOO_LONG"}),
        );
    }
    Ok(json!({"valid":valid,"mode":mode,"text":value,"error":bounded(text(&event["error"]),128)}))
}
async fn collect(output: impl AsyncRead + Unpin) -> Result<Value> {
    let mut output = BufReader::new(output);
    let mut total = 0;
    let mut result = None;
    let mut complete = false;
    let mut line = Vec::new();
    loop {
        line.clear();
        let n = (&mut output)
            .take((MAX_LINE + 2) as u64)
            .read_until(b'\n', &mut line)
            .await?;
        if n == 0 {
            break;
        }
        total += n;
        ensure!(
            total <= MAX_OUTPUT,
            contract("A0 CLI emitted too much output.")
        );
        let row = line.trim_ascii();
        ensure!(
            n <= MAX_LINE + 1 && row.len() <= MAX_LINE,
            contract("A0 CLI emitted an oversized JSONL message.")
        );
        if row.is_empty() {
            continue;
        }
        let event: Value = serde_json::from_slice(row)
            .map_err(|_| contract("A0 CLI emitted invalid JSONL output."))?;
        ensure!(
            event.is_object(),
            contract("A0 CLI emitted an invalid JSONL record.")
        );
        match text(&event["type"]) {
            "tag_result" => {
                ensure!(
                    result.is_none(),
                    contract("A0 CLI emitted more than one tag result.")
                );
                result = Some(result_record(&event)?);
            }
            "complete" => complete = true,
            "error" => return Err(failed()),
            _ => {}
        }
    }
    result.filter(|_| complete).ok_or_else(failed)
}
fn failed() -> anyhow::Error {
    error(
        "A0_TAG_CLI_FAILED",
        "A0 CLI did not finish the A0 Tag request. Check the selected Instance and try again.",
    )
}
async fn execute(cmd: &mut tokio::process::Command, prompt: &str) -> Result<Value> {
    // Drain output concurrently with stdin. Neither prompts nor raw CLI diagnostics
    // belong in argv, the application log, or an error sent to the dashboard.
    let mut child = cmd
        .stdin(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| error("A0_TAG_CLI_START_FAILED", "A0 Tag could not start A0 CLI."))?;
    let mut input = child.stdin.take().context("Missing CLI input")?;
    let output = child.stdout.take().context("Missing CLI output")?;
    let send = async move {
        input.write_all(prompt.as_bytes()).await.map_err(|_| {
            error(
                "A0_TAG_CLI_INPUT_FAILED",
                "A0 Tag could not send its request.",
            )
        })?;
        drop(input);
        Ok::<_, anyhow::Error>(())
    };
    let (_, result, status) = tokio::try_join!(send, collect(output), async {
        Ok::<_, anyhow::Error>(child.wait().await?)
    })?;
    ensure!(status.success(), failed());
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::code;

    #[test]
    fn readiness_needs_current_config_and_matching_backend_capability() {
        assert_eq!(readiness(&Value::Null)["status"], "waiting_for_instance");
        let mut tab = json!({"hostAccessConfig":{"masterEnabled":true,"configured":true,"scopes":{"computer_use":true}},"hostAccess":{"state":"connected","gateway":{"id":"example","state":"connected","master_enabled":true,"scopes":{"computer_use":true},"features":["a0_tag_v1"]}}});
        assert_eq!(readiness(&tab)["ready"], true);
        for path in [
            "/hostAccessConfig/masterEnabled",
            "/hostAccessConfig/configured",
            "/hostAccessConfig/scopes/computer_use",
            "/hostAccess/gateway/master_enabled",
            "/hostAccess/gateway/scopes/computer_use",
        ] {
            let previous = std::mem::replace(tab.pointer_mut(path).unwrap(), json!(false));
            assert_eq!(readiness(&tab)["ready"], false, "{path}");
            *tab.pointer_mut(path).unwrap() = previous;
        }
        tab["hostAccess"]["gateway"]["features"] = json!([]);
        assert_eq!(readiness(&tab)["code"], "A0_TAG_BACKEND_UNSUPPORTED");
        let start = json!({"ready":true,"leaseToken":"same-tab:1"});
        let again = json!({"ready":true,"leaseToken":"same-tab:2"});
        assert_eq!(
            code(&unchanged(&start, &again).unwrap_err()),
            "A0_TAG_LEASE_CHANGED"
        );
        assert!(unchanged(&start, &start).is_ok());
        assert!(unchanged(&start, &json!({"ready":false,"leaseToken":"same-tab:1"})).is_err());
    }

    #[tokio::test]
    async fn headless_output_requires_one_result_and_a_completed_chat() {
        let row = r#"{"type":"tag_result","valid":true,"mode":"replace","text":"ok\u0000中"}"#;
        let done = r#"{"type":"complete"}"#;
        let output = format!("{row}\n{done}\n");
        let result = collect(output.as_bytes()).await.unwrap();
        assert_eq!(result["mode"], "replace");
        assert_eq!(result["text"], "ok中");
        assert!(collect(row.as_bytes()).await.is_err());
        let duplicate = format!("{row}\n{output}");
        assert_eq!(
            code(&collect(duplicate.as_bytes()).await.unwrap_err()),
            "A0_TAG_CLI_CONTRACT"
        );
        assert!(collect(vec![b' '; MAX_LINE + 2].as_slice()).await.is_err());
        let long=result_record(&json!({"type":"tag_result","valid":true,"mode":"replace","text":"中".repeat(MAX_RESULT+1)})).unwrap();
        assert_eq!(long["valid"], false);
        assert_eq!(long["mode"], "overlay");
        assert_eq!(text(&long["text"]).chars().count(), MAX_RESULT);
        assert!(valid_profile("Team_A-1"));
        assert!(!valid_profile("--profile"));
        let path = "/a0/usr/uploads/fixture.png";
        assert_eq!(attachment_refs(&json!([path, path])).unwrap(), vec![path]);
        assert!(attachment_refs(&json!(["/a0/usr/uploads/../fixture.png"])).is_err());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn headless_prompt_uses_only_stdin_and_failure_cannot_apply_replacement() {
        let mut cmd = command("/bin/sh");
        cmd.arg("-c").arg(r#"test "$#" = 0 && test "$(cat)" = 'example input' || exit 9
printf '%s\n' '{"type":"tag_result","valid":true,"mode":"replace","text":"updated"}' '{"type":"complete"}'"#);
        assert_eq!(
            execute(&mut cmd, "example input").await.unwrap()["text"],
            "updated"
        );
        let mut cmd = command("/bin/sh");
        cmd.arg("-c").arg(r#"cat >/dev/null
printf '%s\n' '{"type":"tag_result","valid":true,"mode":"replace","text":"updated"}' '{"type":"complete"}'
exit 1"#);
        assert_eq!(
            code(&execute(&mut cmd, "example input").await.unwrap_err()),
            "A0_TAG_CLI_FAILED"
        );
    }
}
