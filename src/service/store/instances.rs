use super::{error, now, text};
use anyhow::{Error, Result};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, STANDARD_NO_PAD},
};
use serde_json::{Map, Value, json};
use url::Url;
use uuid::Uuid;

const MAX_REMOTE_INSTANCES: usize = 64;
const MAX_LOCAL_OVERRIDES: usize = 256;

pub fn normalize_instance_color(value: &str) -> String {
    let id = value.trim().to_ascii_lowercase();
    if matches!(
        id.as_str(),
        "blue" | "green" | "rose" | "amber" | "violet" | "cyan" | "coral"
    ) || id.len() == 7 && id.starts_with('#') && id[1..].bytes().all(|c| c.is_ascii_hexdigit())
    {
        id
    } else {
        String::new()
    }
}

pub fn normalize_instance_favicon(value: &str) -> String {
    if value.len() > 96 * 1024 {
        return String::new();
    }
    let Some((mime, bytes)) = value
        .strip_prefix("data:")
        .and_then(|s| s.split_once(";base64,"))
    else {
        return String::new();
    };
    if !matches!(
        mime,
        "image/png"
            | "image/jpeg"
            | "image/gif"
            | "image/webp"
            | "image/svg+xml"
            | "image/x-icon"
            | "image/vnd.microsoft.icon"
    ) || bytes.is_empty()
    {
        return String::new();
    }
    let decoder = if bytes.ends_with('=') {
        STANDARD
    } else {
        STANDARD_NO_PAD
    };
    if decoder
        .decode(bytes)
        .is_ok_and(|data| data.len() <= 64 * 1024)
    {
        value.into()
    } else {
        String::new()
    }
}

pub fn normalize_instance_icon(value: &str) -> String {
    if value.starts_with("data:") {
        return normalize_instance_favicon(value);
    }
    let id = value.trim().to_ascii_lowercase();
    if matches!(
        id.as_str(),
        "language"
            | "smart_toy"
            | "psychology"
            | "terminal"
            | "rocket_launch"
            | "hub"
            | "science"
            | "code"
            | "memory"
            | "explore"
            | "bolt"
            | "shield"
            | "auto_awesome"
            | "favorite"
    ) {
        id
    } else {
        String::new()
    }
}

pub(super) fn instance_id(value: &str, remote: bool) -> Option<&str> {
    let id = value.trim();
    let valid = if remote {
        id.len() <= 96
            && id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"_.:-".contains(&c))
    } else {
        id.len() <= 128 && id.bytes().all(|c| c.is_ascii_hexdigit())
    };
    (!id.is_empty() && valid).then_some(id)
}

fn display_name(value: &str) -> String {
    let clean: String = value
        .trim()
        .chars()
        .filter(|c| (' '..='~').contains(c))
        .collect();
    clean
        .split_ascii_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(80)
        .collect()
}

pub(super) fn local_map(source: &Value, normalize: fn(&str) -> String) -> Value {
    let mut result = Map::new();
    if let Some(entries) = source.as_object() {
        for (id, value) in entries {
            if let Some(id) = instance_id(id, false) {
                let entry = normalize(text(value));
                if !entry.is_empty() {
                    result.insert(id.into(), entry.into());
                    if result.len() == MAX_LOCAL_OVERRIDES {
                        break;
                    }
                }
            }
        }
    }
    Value::Object(result)
}

pub(super) fn names(state: &Value) -> Value {
    local_map(&state["localInstanceNames"], display_name)
}

pub(super) fn colors(state: &Value) -> Value {
    local_map(&state["localInstanceColors"], normalize_instance_color)
}

pub(super) fn icons(state: &Value) -> Value {
    local_map(&state["localInstanceIcons"], normalize_instance_icon)
}

fn set_override(map: &mut Value, id: &str, value: &str) -> Result<()> {
    if let Some(entries) = map.as_object_mut() {
        if value.is_empty() {
            entries.remove(id);
        } else {
            if !entries.contains_key(id) && entries.len() >= MAX_LOCAL_OVERRIDES {
                return Err(error(
                    "INVALID_INSTANCE_NAME",
                    "Too many saved Instance customizations.",
                ));
            }
            entries.insert(id.into(), value.into());
        }
    }
    Ok(())
}

pub(super) fn set_local(state: &mut Value, action: &str, args: &Value) -> Result<Value> {
    let delete = action.starts_with("delete");
    let Some(id) = instance_id(text(&args[0]), false) else {
        if delete {
            return Ok(false.into());
        }
        return Err(error("INVALID_INSTANCE_NAME", "Invalid instance"));
    };
    if action.ends_with("Name") {
        let name = if delete {
            String::new()
        } else {
            display_name(text(&args[1]))
        };
        if !delete && name.is_empty() {
            return Err(error("INVALID_INSTANCE_NAME", "Instance name is required"));
        }
        let mut current = names(state);
        if delete && current.get(id).is_none() {
            return Ok(false.into());
        }
        set_override(&mut current, id, &name)?;
        state["localInstanceNames"] = current;
        return Ok(if delete {
            true.into()
        } else {
            json!({"containerId":id,"name":name})
        });
    }
    let mut colors = colors(state);
    let mut icons = icons(state);
    if delete && colors.get(id).is_none() && icons.get(id).is_none() {
        return Ok(false.into());
    }
    if delete || args[1].get("color").is_some() {
        let color = if delete {
            String::new()
        } else {
            normalize_instance_color(text(&args[1]["color"]))
        };
        set_override(&mut colors, id, &color)?;
    }
    if delete || args[1].get("icon").is_some() {
        let icon = if delete {
            String::new()
        } else {
            normalize_instance_icon(text(&args[1]["icon"]))
        };
        set_override(&mut icons, id, &icon)?;
    }
    let result = if delete {
        true.into()
    } else {
        json!({"containerId":id,"color":text(&colors[id]),"icon":text(&icons[id])})
    };
    state["localInstanceColors"] = colors;
    state["localInstanceIcons"] = icons;
    Ok(result)
}

fn invalid(message: &str) -> Error {
    error("INVALID_REMOTE_INSTANCE", message.to_owned())
}

pub fn normalize_remote_instance_url(value: &str) -> Result<String> {
    let raw = value.trim();
    if raw.is_empty() {
        return Err(invalid("Missing remote instance URL"));
    }
    if raw.encode_utf16().count() > 2048 {
        return Err(invalid("Remote instance URL is too long"));
    }
    let has_scheme = raw.split_once("://").is_some_and(|(scheme, _)| {
        scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"+.-".contains(&b))
    });
    let parsed = if has_scheme {
        Url::parse(raw)
    } else {
        Url::parse(&format!("http://{raw}"))
    }
    .map_err(|_| invalid("Invalid remote instance URL"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(invalid("Unsupported remote instance URL"));
    }
    if parsed.host_str().is_none() || !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(invalid("Invalid remote instance URL"));
    }
    Ok(parsed.to_string())
}

fn remote(input: &Value, existing: &Value, touch: bool) -> Result<Value> {
    let url = normalize_remote_instance_url(text(&input["url"]))?;
    let id = instance_id(text(&existing["id"]), true)
        .or_else(|| instance_id(text(&input["id"]), true))
        .map(str::to_owned)
        .unwrap_or_else(|| {
            format!(
                "remote_{}_{}",
                chrono::Utc::now().timestamp_millis(),
                &Uuid::new_v4().simple().to_string()[..8]
            )
        });
    let stamp = now();
    let created = existing["createdAt"].as_str().unwrap_or(&stamp);
    let updated = if touch {
        stamp.as_str()
    } else {
        existing["updatedAt"].as_str().unwrap_or(created)
    };
    let mut name = display_name(
        input["name"]
            .as_str()
            .unwrap_or_else(|| text(&existing["name"])),
    );
    if name.is_empty() {
        name = Url::parse(&url)?
            .host_str()
            .unwrap_or("Remote instance")
            .to_owned();
    }
    let mut record = json!({"id":id,"name":name,"url":url,"createdAt":created,"updatedAt":updated});
    let get = |key: &str| input.get(key).unwrap_or(&existing[key]);
    let color = normalize_instance_color(text(get("color")));
    let icon = normalize_instance_icon(text(get("icon")));
    if !color.is_empty() {
        record["color"] = color.into();
    }
    if !icon.is_empty() {
        record["icon"] = icon.into();
    }
    if get("allowUntrustedCertificate") == true {
        record["allowUntrustedCertificate"] = true.into();
    }
    Ok(record)
}

pub(super) fn remotes(state: &Value) -> Vec<Value> {
    state["remoteInstances"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|r| remote(r, r, false).ok())
        .take(MAX_REMOTE_INSTANCES)
        .collect()
}

// A previously selected folder and scopes may still be useful after a move,
// but the new server needs a fresh explicit grant before it can use them.
pub(in crate::service) fn pause_remote_access(state: &mut Value, id: &str) {
    let key = super::host_access::host_access_instance_key("remote", id);
    if let Some(config) = state
        .get_mut("hostAccess")
        .and_then(|host| host.get_mut("instances"))
        .and_then(|records| records.get_mut(&key))
        .filter(|entry| entry.is_object())
    {
        config["configured"] = false.into();
        config["masterEnabled"] = false.into();
    }
}

pub(super) fn save_remote(state: &mut Value, input: &Value) -> Result<Value> {
    let mut list = remotes(state);
    let url = normalize_remote_instance_url(text(&input["url"]))?;
    let by_id = instance_id(text(&input["id"]), true)
        .and_then(|id| list.iter().position(|r| r["id"] == id));
    let index = by_id.or_else(|| list.iter().position(|r| r["url"] == url));
    if list
        .iter()
        .enumerate()
        .any(|(i, record)| Some(i) != index && record["url"] == url)
    {
        return Err(invalid("Another remote Instance already uses this URL"));
    }
    let existing = index.map_or(&Value::Null, |i| &list[i]);
    let mut record = remote(input, existing, true)?;
    if existing.is_object() && !super::super::auth::same(text(&existing["url"]), &url) {
        pause_remote_access(state, text(&record["id"]));
        if input["allowUntrustedCertificate"] != true {
            record
                .as_object_mut()
                .unwrap()
                .remove("allowUntrustedCertificate");
        }
    }
    match index {
        Some(i) => list[i] = record.clone(),
        None if list.len() >= MAX_REMOTE_INSTANCES => {
            return Err(invalid("Too many remote instances"));
        }
        None => list.push(record.clone()),
    }
    state["remoteInstances"] = Value::Array(list);
    state["onboarding"] = "complete".into();
    Ok(record)
}

pub(super) fn remote_origin(state: &Value, id: &str) -> Result<String> {
    let item = state["remoteInstances"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|item| item["id"] == id)
        .ok_or_else(|| invalid("Remote instance not found"))?;
    let url = normalize_remote_instance_url(text(&item["url"]))?;
    Ok(Url::parse(&url)?.origin().ascii_serialization())
}
