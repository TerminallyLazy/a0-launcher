//! Copy the selected /a0/usr categories between two Instances. Only a full
//! selection copies the whole tree. Shared settings and plugin state have
//! their own allowlists so an ordinary plugin copy never includes OAuth.
#[cfg(test)]
mod tests;

use super::{Operation, engine::Engine, error, replacement::CATEGORIES, text, workspace::TARGET};
use anyhow::{Result, ensure};
use serde::Serialize;
use serde_json::{Value, json};

const SETTINGS_FIELDS: &[(&str, &[&str])] = &[
    (
        "auth",
        &[
            "auth_login",
            "auth_password",
            "root_password",
            "rfc_password",
        ],
    ),
    ("secrets", &["api_keys", "secrets", "mcp_server_token"]),
    ("providers", &["litellm_global_kwargs"]),
    (
        "mcp",
        &[
            "mcp_servers",
            "mcp_client_init_timeout",
            "mcp_client_tool_timeout",
            "mcp_server_enabled",
            "a2a_server_enabled",
        ],
    ),
    (
        "settings",
        &[
            "agent_profile",
            "agent_knowledge_subdir",
            "timezone",
            "time_format",
            "workdir_path",
            "workdir_show",
            "workdir_max_depth",
            "workdir_max_files",
            "workdir_max_folders",
            "workdir_max_lines",
            "workdir_gitignore",
            "file_browser_remember_last_directory",
            "rfc_auto_docker",
            "rfc_url",
            "rfc_port_http",
            "websocket_server_restart_enabled",
            "uvicorn_access_logs_enabled",
            "update_check_enabled",
            "chat_inherit_project",
            "variables",
        ],
    ),
];
const PLUGIN_ROOT: &str = "/a0/usr/plugins";
const RESERVED: &[(&str, &str)] = &[("providers", "_model_config"), ("secrets", "_oauth")];
const TREE_GROUPS: &[(&str, &[&str])] = &[
    ("agents", &["agents"]),
    ("chats", &["chats"]),
    ("skills", &["skills"]),
    ("projects", &["projects"]),
    (
        "memory",
        &["memory", "knowledge", "scheduler", ".time_travel"],
    ),
    ("files", &["workdir", "uploads", "downloads", "api"]),
];

// Launcher writes these fields into Docker's environment. If the same
// keys appear in /a0/usr/.env, use the very same category for both copies.
pub(super) fn launcher_env_category(key: &str) -> Option<&'static str> {
    match key {
        "AUTH_LOGIN" | "AUTH_PASSWORD" | "ROOT_PASSWORD" | "RFC_PASSWORD" => Some("auth"),
        _ if key.starts_with("API_KEY_") => Some("secrets"),
        _ if key.starts_with("A0_SET__model_config__")
            && (key.ends_with("__provider") || key.ends_with("__name")) =>
        {
            Some("providers")
        }
        _ => None,
    }
}

fn selected_env(key: &str, categories: &[&str]) -> bool {
    if let Some(category) = launcher_env_category(key) {
        return categories.contains(&category);
    }
    if categories.contains(&"settings")
        && (matches!(
            key,
            "DEFAULT_USER_TIMEZONE" | "DEFAULT_USER_UTC_OFFSET_MINUTES"
        ) || key.starts_with("A0_SET_"))
    {
        return true;
    }
    if !categories.contains(&"secrets") {
        return false;
    }
    let upper = key.to_ascii_uppercase();
    upper.ends_with("KEY")
        || ["TOKEN", "SECRET", "API_KEY", "PAT"]
            .iter()
            .any(|part| upper.contains(part))
}

fn filter_env(input: &str, categories: &[&str]) -> String {
    let mut output = String::new();
    for line in input.lines() {
        let Some((raw, _)) = line.split_once('=') else {
            continue;
        };
        let raw = raw.trim();
        let key = raw
            .strip_prefix("export")
            .filter(|rest| rest.starts_with(char::is_whitespace))
            .map(str::trim_start)
            .unwrap_or(raw);
        if key.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            && selected_env(key, categories)
        {
            output.push_str(line);
            output.push('\n');
        }
    }
    output
}

fn has_settings(categories: &[&str]) -> bool {
    SETTINGS_FIELDS
        .iter()
        .any(|(key, _)| categories.contains(key))
}

fn filter_settings(input: &str, categories: &[&str]) -> Result<String> {
    if !has_settings(categories) {
        return Ok(String::new());
    }
    let Ok(Value::Object(mut data)) = serde_json::from_str(input) else {
        return Ok(String::new());
    };
    let mut output = serde_json::Map::new();
    if let Some(version) = data.remove("version") {
        output.insert("version".into(), version);
    }
    for &(category, fields) in SETTINGS_FIELDS {
        if !categories.contains(&category) {
            continue;
        }
        for &field in fields {
            if let Some(value) = data.remove(field) {
                output.insert(field.into(), value);
            }
        }
    }
    if output.is_empty() {
        return Ok(String::new());
    }
    let format = serde_json::ser::PrettyFormatter::with_indent(b"    ");
    let mut bytes = Vec::new();
    output.serialize(&mut serde_json::Serializer::with_formatter(
        &mut bytes, format,
    ))?;
    bytes.push(b'\n');
    Ok(String::from_utf8(bytes)?)
}

fn ordinary_plugin(name: &str) -> bool {
    !matches!(name, "" | "." | "..")
        && name.trim() == name
        && !name.contains(['/', '\\'])
        && !name.contains(char::is_control)
        && !RESERVED
            .iter()
            .any(|(_, reserved)| name.eq_ignore_ascii_case(reserved))
}

struct Transfer<'a> {
    engine: &'a Engine,
    source: &'a str,
    destination: &'a str,
    categories: &'a [&'a str],
    op: &'a Operation,
}

impl Transfer<'_> {
    async fn item(&self, path: &str, parent: &str) -> Result<()> {
        // Missing source items are normal on a new Instance. Transport and
        // destination failures propagate so the caller can remove the clone.
        self.engine
            .call(
                "copyContainerPathToContainer",
                json!([self.source, path, self.destination, parent]),
            )
            .await?;
        Ok(())
    }

    async fn shared_settings(&self) -> Result<()> {
        if !has_settings(self.categories) {
            return Ok(());
        }
        let credentials = self.categories.contains(&"auth") || self.categories.contains(&"secrets");
        self.op.progress(json!({"message":if credentials{"Copying credentials and settings"}else{"Copying settings"}}));
        for path in ["/a0/usr/.env", "/a0/usr/settings.json"] {
            let is_env = path.ends_with(".env");
            if is_env
                && !credentials
                && !self.categories.contains(&"settings")
                && !self.categories.contains(&"providers")
            {
                continue;
            }
            let source = self
                .engine
                .call(
                    "readContainerTextFile",
                    json!([self.source,path,{"maxBytes":1024*1024}]),
                )
                .await?;
            let Some(input) = source.as_str() else {
                continue;
            };
            let filtered = if is_env {
                filter_env(input, self.categories)
            } else {
                filter_settings(input, self.categories)?
            };
            if !filtered.is_empty() {
                self.engine
                    .call(
                        "writeContainerTextFile",
                        json!([self.destination, path, filtered]),
                    )
                    .await?;
            }
        }
        if self.categories.contains(&"secrets") {
            self.item("/a0/usr/secrets.env", TARGET).await?;
        }
        Ok(())
    }

    async fn plugins(&self) -> Result<()> {
        let ordinary = self.categories.contains(&"plugins");
        if !ordinary
            && !RESERVED
                .iter()
                .any(|(group, _)| self.categories.contains(group))
        {
            return Ok(());
        }
        self.op.progress(json!({"message":"Copying plugin data"}));
        self.engine
            .call(
                "ensureContainerDirectory",
                json!([self.destination, PLUGIN_ROOT]),
            )
            .await?;
        for &(category, name) in RESERVED {
            if self.categories.contains(&category) {
                self.item(&format!("{PLUGIN_ROOT}/{name}"), PLUGIN_ROOT)
                    .await?;
            }
        }
        if ordinary {
            let list = self
                .engine
                .call("listContainerDirectory", json!([self.source, PLUGIN_ROOT]))
                .await?;
            for entry in list.as_array().into_iter().flatten() {
                let name = text(&entry["name"]);
                if ordinary_plugin(name) {
                    self.item(&format!("{PLUGIN_ROOT}/{name}"), PLUGIN_ROOT)
                        .await?;
                }
            }
        }
        Ok(())
    }

    async fn run(&self) -> Result<()> {
        if CATEGORIES.iter().all(|key| self.categories.contains(key)) {
            self.op
                .progress(json!({"message":"Copying all /a0/usr data"}));
            return self.item(TARGET, "/a0").await;
        }
        self.shared_settings().await?;
        self.plugins().await?;
        for &(category, names) in TREE_GROUPS {
            if !self.categories.contains(&category) {
                continue;
            }
            self.op
                .progress(json!({"message":format!("Copying {category} data")}));
            for name in names {
                self.item(&format!("{TARGET}/{name}"), TARGET).await?;
            }
        }
        Ok(())
    }
}

pub(super) async fn copy(
    engine: &Engine,
    source: &str,
    destination: &str,
    categories: &[&str],
    op: &Operation,
) -> Result<()> {
    if categories.is_empty() {
        return Ok(());
    }
    ensure!(
        source != destination,
        error(
            "INVALID_CONTAINER_ID",
            "The clone needs a new destination Instance."
        )
    );
    let transfer = Transfer {
        engine,
        source,
        destination,
        categories,
        op,
    };
    tokio::select! {
        biased;
        _=op.cancel.cancelled()=>Err(error("OP_CANCELED","Canceled")),
        result=transfer.run()=>result,
    }
}
