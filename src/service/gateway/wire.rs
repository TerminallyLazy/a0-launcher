//! The installed CLI is trusted to operate the gateway, but its output is
//! still untrusted input to the Launcher UI.
use super::{Record, Service, auth, error, text};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::fmt;

pub(in crate::service) fn host_url(raw: &str) -> String {
    let Some(mut url) = auth::http(raw) else {
        return String::new();
    };
    url.set_query(None);
    url.set_fragment(None);
    url.as_str().trim_end_matches('/').to_owned()
}

pub(in crate::service) fn launcher_id(id: &str) -> String {
    let id = id.trim();
    if id.is_empty()
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._:-".contains(&b))
    {
        return String::new();
    }
    format!("launcher-{}", &id[..id.len().min(119)])
}

pub(in crate::service) fn supports_launcher(capabilities: &Value) -> bool {
    capabilities["features"].as_array().is_some_and(|features| {
        ["launcher_gateway", "launcher_gateway_file_write"]
            .iter()
            .all(|&feature| features.iter().any(|v| v == feature))
    })
}

pub(super) fn scope_argument(scopes: &Value) -> String {
    let files = scopes["files"] == true;
    let write = files && scopes["file_write"] == true;
    [
        (files, "file_read"),
        (write, "file_write"),
        (write && scopes["code_execution"] == true, "code_execution"),
        (scopes["browser"] == true, "browser"),
        (scopes["computer_use"] == true, "computer_use"),
    ]
    .into_iter()
    .filter_map(|(enabled, name)| enabled.then_some(name))
    .collect::<Vec<_>>()
    .join(",")
}

fn limit(input: &str, mut units: usize) -> String {
    input
        .chars()
        .take_while(|c| {
            if units < c.len_utf16() {
                return false;
            }
            units -= c.len_utf16();
            true
        })
        .collect()
}

fn bounded(value: &Value, depth: usize) -> Value {
    match value {
        Value::String(s) => limit(s, 2048).into(),
        Value::Array(_) | Value::Object(_) if depth >= 6 => Value::Null,
        Value::Array(items) => Value::Array(
            items
                .iter()
                .take(64)
                .map(|v| bounded(v, depth + 1))
                .collect(),
        ),
        Value::Object(entries) => Value::Object(
            entries
                .iter()
                .take(64)
                .filter(|(k, _)| !matches!(k.as_str(), "__proto__" | "constructor" | "prototype"))
                .map(|(k, v)| (limit(k, 80), bounded(v, depth + 1)))
                .collect(),
        ),
        _ => value.clone(),
    }
}

fn field<'a>(value: &'a Value, fallback: &'a str) -> &'a str {
    let raw = text(value).trim();
    if raw.is_empty() { fallback } else { raw }
}

fn metadata(raw: &Value, expected: &str) -> Result<Value> {
    ensure!(
        (raw["version"].as_f64() == Some(1.0) || raw["version"] == "1")
            && raw["kind"] == "launcher"
            && !expected.is_empty()
            && raw["id"] == expected,
        error(
            "GATEWAY_CONTRACT_ERROR",
            "A0 gateway status did not match the requested Launcher gateway identity."
        )
    );
    let state = match text(&raw["state"]) {
        "connecting" | "connected" | "paused" | "needs_action" | "error" | "disconnected" => {
            text(&raw["state"])
        }
        _ => "connected",
    };
    let scopes = &raw["scopes"];
    let files = scopes["files"] == true;
    // Older gateways returned just "files" to mean both read and write.
    let write = files && scopes["file_write"].as_bool().unwrap_or(true);
    let features: Vec<String> = raw["features"]
        .as_array()
        .into_iter()
        .flatten()
        .take(64)
        .filter_map(Value::as_str)
        .filter(|x| !x.is_empty())
        .map(|x| limit(x, 128))
        .collect();
    let status = &raw["status"];
    Ok(json!({
        "version":1, "kind":"launcher", "id":limit(expected,128),
        "host_label":limit(text(&raw["host_label"]),128), "state":state,
        "master_enabled":raw["master_enabled"]!=false, "features":features,
        "scopes":{"files":files, "file_write":write, "code_execution":write && scopes["code_execution"]==true,
            "browser":scopes["browser"]==true, "computer_use":scopes["computer_use"]==true},
        "status":if status.is_array() || status.is_object(){bounded(status,0)}else{json!({})}
    }))
}

pub(in crate::service) fn status(
    state: &str,
    host: &str,
    code: &str,
    message: &str,
    retryable: bool,
) -> Value {
    let mut out = json!({
        "state":state,"connected":matches!(state,"connected"|"paused"|"needs_action"),
        "hostLabel":limit(host,128),"message":limit(message,2048),"code":limit(code,128),
        "retryable":retryable,"suppressed":false
    });
    if state == "disconnected" {
        out["gateway"] = Value::Null;
    }
    out
}

// Preserve the structured result for internal callers through downcast_ref.
// It must never become an error message or appear in the public envelope.
pub(in crate::service) struct CommandResult(pub Value, String);
impl fmt::Debug for CommandResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CommandResult")
            .field("has_result", &!self.0.is_null())
            .finish_non_exhaustive()
    }
}
impl fmt::Display for CommandResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.1)
    }
}

impl Record {
    fn settle(&self, app: &Service, event: &Value) {
        let id = text(&event["request_id"]).trim();
        let request = self.pending.borrow_mut().remove(id);
        // An uncorrelated command failure is a connector notification. A
        // nonempty, unknown ID is a stale response, including after timeout.
        if request.is_none() && !id.is_empty() {
            return;
        }
        let result = bounded(&event["result"], 0);
        if event["ok"] == true {
            if let Some(p) = request {
                let _ = p.reply.send(Ok(result));
            }
            return;
        }
        let code = limit(field(&event["code"], "GATEWAY_COMMAND_FAILED"), 128);
        let message = limit(field(&event["error"], "Host access command failed."), 2048);
        if let Some(p) = request {
            let failure = error(&code, message.clone()).context(CommandResult(result, message));
            let _ = p.reply.send(Err(failure));
            if !p.status_on_error {
                return;
            }
        }
        if event["ok"] == false {
            self.change(
                app,
                "needs_action",
                &code,
                field(&event["error"], "Host access needs attention."),
                false,
            );
        }
    }

    /// Only a valid, matching versioned status satisfies the startup timer.
    pub(super) fn event(&self, app: &Service, event: &Value) -> Result<bool> {
        ensure!(
            event.is_object(),
            error(
                "GATEWAY_CONTRACT_ERROR",
                "A0 gateway emitted a non-object JSONL message."
            )
        );
        if self.io.borrow().is_none() || self.suppressed() {
            return Ok(false);
        }
        match text(&event["type"]) {
            "status" => {
                let gateway = metadata(&event["gateway"], &self.identity)?;
                let state = text(&gateway["state"]);
                let mut out = status(
                    state,
                    field(&gateway["host_label"], &self.label),
                    "",
                    "",
                    false,
                );
                if state == "disconnected" {
                    self.reject(
                        "GATEWAY_STOPPED",
                        "Host gateway disconnected before the command completed.",
                    );
                    out["suppressed"] = true.into();
                } else {
                    out["gateway"] = gateway.clone();
                }
                self.publish(app, out);
                if self.io.borrow().is_some() {
                    app.gateway_config(&self.key, gateway);
                }
                return Ok(true);
            }
            "stage" => self.change(app, "connecting", "", text(&event["message"]), false),
            "error" => {
                let code = limit(field(&event["code"], "GATEWAY_ERROR"), 128);
                let stage = limit(text(&event["stage"]).trim(), 128);
                let fallback = if stage.is_empty() {
                    format!("Host gateway failed: {code}.")
                } else {
                    format!("Host gateway failed: {code} ({stage}).")
                };
                let state = match code.as_str() {
                    "AUTH_REQUIRED"
                    | "CONTRACT_MISMATCH"
                    | "INVALID_WORKSPACE"
                    | "PLUGIN_MISSING"
                    | "CLI_UPDATE_REQUIRED"
                    | "CORE_UPDATE_REQUIRED" => "needs_action",
                    _ => "error",
                };
                self.change(
                    app,
                    state,
                    &code,
                    field(&event["message"], &fallback),
                    event["fatal"] == true,
                );
            }
            "result" => self.settle(app, event),
            _ => {}
        }
        Ok(false)
    }
}
