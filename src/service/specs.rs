//! Validate create requests before Docker or the credential store is touched.
//! Only the explicit developer action accepts arbitrary images and bind mounts.
mod ports;
#[cfg(test)]
mod tests;

use super::{backend, catalog, error, host_access, text, workspace};
use anyhow::{Result, ensure};
pub(super) use ports::{
    bindings, exposure, first_port, parse_ports, preferred_ui, replacement_mappings, settle,
    settle_bindings,
};
use serde_json::{Value, json};
use std::collections::HashSet;

const DEFAULT_REPO: &str = "agent0ai/agent-zero";
const ADJECTIVES: [&str; 12] = [
    "brave", "bright", "curious", "elegant", "gentle", "luminous", "nimble", "patient", "quiet",
    "radiant", "steady", "vivid",
];
const NAMES: [&str; 16] = [
    "ada", "bohr", "curie", "darwin", "euclid", "faraday", "gauss", "hopper", "hypatia",
    "lovelace", "newton", "noether", "pagani", "sagan", "tesla", "turing",
];

pub(crate) fn default_name() -> String {
    let seed = uuid::Uuid::new_v4();
    let bytes = seed.as_bytes();
    let a = usize::from(u16::from_be_bytes([bytes[0], bytes[1]])) % ADJECTIVES.len();
    let b = usize::from(bytes[2]) % NAMES.len();
    format!("{}-{}", ADJECTIVES[a], NAMES[b])
}

pub(crate) fn sanitize_name(input: &str, fallback: &str) -> String {
    let mut result = String::new();
    let mut separator = false;
    for b in input.bytes().filter(|b| (b' '..=b'~').contains(b)) {
        if b.is_ascii_alphanumeric() || b"_.-".contains(&b) {
            if separator {
                result.push('-');
            }
            result.push(b as char);
            separator = false;
        } else {
            separator = true;
        }
    }
    let name = result.trim_matches('-');
    if name.is_empty() {
        return fallback.to_owned();
    }
    name[..name.len().min(64)].to_owned()
}

fn valid_component(part: &str) -> bool {
    part.as_bytes()
        .first()
        .is_some_and(u8::is_ascii_alphanumeric)
        && part
            .as_bytes()
            .last()
            .is_some_and(u8::is_ascii_alphanumeric)
        && part
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
}

fn repository(raw: &str) -> Result<String> {
    let repo = raw.trim().to_ascii_lowercase();
    let invalid = || error("INVALID_IMAGE", "Invalid image name.");
    ensure!(!repo.is_empty() && repo.len() <= 255, invalid());
    for (i, part) in repo.split('/').enumerate() {
        ensure!(i < 8, invalid());
        if i == 0
            && let Some((registry, port)) = part.split_once(':')
        {
            ensure!(
                valid_component(registry)
                    && port.len() <= 5
                    && port.bytes().all(|c| c.is_ascii_digit())
                    && port.parse::<u16>().is_ok_and(|n| n > 0),
                invalid()
            );
        } else {
            ensure!(valid_component(part), invalid());
        }
    }
    Ok(repo)
}

fn split_image<'a>(image: &'a str, tag: &'a str) -> Result<(String, &'a str)> {
    // A registry's port is before the final slash. A tag is after it.
    let (name, embedded) = image
        .trim()
        .rsplit_once(':')
        .filter(|(_, tail)| !tail.contains('/'))
        .unwrap_or((image, ""));
    let repo = repository(name)?;
    let tag = [tag.trim(), embedded.trim()]
        .into_iter()
        .find(|s| !s.is_empty())
        .unwrap_or("latest");
    Ok((repo, catalog::activate_tag(tag)?))
}

fn image_spec(repo: &str, tag: &str) -> Value {
    json!({"imageRepo":repo,"tag":tag,"imageRef":format!("{repo}:{tag}")})
}

pub(super) fn activation_image(repo: &str, tag: &str, image_ref: &str) -> Result<Value> {
    if image_ref.trim().is_empty() {
        return Ok(image_spec(repo, catalog::activate_tag(tag)?));
    }
    // A local image may be tagged "2.0" literally, even in the backend repo.
    let (selected, version) = split_image(image_ref, "")?;
    Ok(image_spec(&selected, version))
}

fn release_number(tag: &str) -> bool {
    (2..=3).contains(&tag.split('.').count())
        && tag
            .split('.')
            .all(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
}

fn env_vars(raw: &str) -> Result<Vec<String>> {
    let invalid = |message| error("INVALID_ENV_VARS", message);
    let mut values = Vec::new();
    let mut seen = HashSet::new();
    for (index, line) in raw
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .enumerate()
    {
        ensure!(index < 80, invalid("Too many environment variables."));
        if line.starts_with('#') {
            continue;
        }
        // Diagnostics can reach the dashboard. Never echo a pasted key or value.
        let (key, value) = line
            .split_once('=')
            .ok_or_else(|| invalid("Use NAME=value for each environment variable."))?;
        let key = key.trim();
        ensure!(
            key.as_bytes()
                .first()
                .is_some_and(|c| c.is_ascii_alphabetic() || *c == b'_')
                && key.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_'),
            invalid("Invalid environment variable name.")
        );
        ensure!(seen.insert(key), invalid("Duplicate environment variable."));
        ensure!(
            line.encode_utf16().count() <= 4096,
            invalid("Environment variable is too long.")
        );
        ensure!(
            !value.contains('\0'),
            invalid("Invalid environment variable value.")
        );
        values.push(format!("{key}={value}"));
    }
    Ok(values)
}

fn mounts(raw: &str) -> Result<Vec<String>> {
    let invalid = |message| error("INVALID_MOUNTS", message);
    let mut entries = Vec::new();
    for (index, line) in raw
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .enumerate()
    {
        ensure!(index < 32, invalid("Too many mounts."));
        if line.starts_with('#') {
            continue;
        }
        ensure!(
            !line.bytes().any(|b| b.is_ascii_control()),
            invalid("Invalid mount.")
        );
        let (source, rest) = line
            .split_once(':')
            .ok_or_else(|| invalid("Use source:/target for each mount."))?;
        let (target, mode) = rest.split_once(':').unwrap_or((rest, ""));
        let (source, target, mode) = (source.trim(), target.trim(), mode.trim());
        let named = source.len() <= 128
            && source
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_alphanumeric)
            && source
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"_.-".contains(&c));
        ensure!(
            named || (source.starts_with('/') && !source.contains("..")),
            invalid("Invalid mount source.")
        );
        ensure!(
            target.starts_with('/') && !target.contains(".."),
            invalid("Invalid mount target.")
        );
        let mode = if mode.is_empty() { "rw" } else { mode };
        ensure!(
            matches!(mode, "ro" | "rw"),
            invalid("Use ro or rw as the mount mode.")
        );
        entries.push(format!("{source}:{target}:{mode}"));
    }
    Ok(entries)
}

fn credential_text(raw: &str, username: bool) -> String {
    let mut remaining: usize = if username { 256 } else { 4096 };
    let mut out = String::new();
    let mut gap = false;
    for ch in raw.chars() {
        let ch = if ch.is_ascii_control() { ' ' } else { ch };
        if username && ch.is_whitespace() {
            gap = !out.is_empty();
            continue;
        }
        if gap && remaining > 0 {
            out.push(' ');
            remaining -= 1;
            gap = false;
        }
        if ch.len_utf16() > remaining {
            break;
        }
        out.push(ch);
        remaining -= ch.len_utf16();
    }
    out
}

fn options(input: &Value, developer: bool) -> Result<Value> {
    ensure!(
        input.is_object(),
        error("INVALID_INPUT", "Invalid request.")
    );
    let requested = text(&input["portMappings"]).trim();
    let ports = if developer || !requested.is_empty() {
        parse_ports(requested)?
    } else {
        Value::Null
    };
    let mut name = sanitize_name(text(&input["instanceName"]), "");
    if name.is_empty() {
        name = default_name();
    }
    Ok(json!({
        "instanceName":name,"portMappings":ports,"env":env_vars(text(&input["envText"]))?,
        "storage":workspace::storage_override(input),
    }))
}

pub(super) fn activation(input: &Value) -> Result<Value> {
    let mut out = options(input, false)?;
    let credentials = &input["credentials"];
    out["credentials"] = json!({
        "username":credential_text(text(&credentials["username"]),true),
        "password":credential_text(text(&credentials["password"]),false),
        "remember":credentials["remember"]==true,
    });
    let host = &input["hostAccess"];
    out["hostAccess"] = if host.is_object() {
        host_access::normalize_host_access_instance(host, "local", &Value::Null)
    } else {
        Value::Null
    };
    Ok(out)
}

pub(super) fn custom(input: &Value) -> Result<Value> {
    let (repo, tag) = split_image(text(&input["image"]), text(&input["tag"]))?;
    let version = if (repo == DEFAULT_REPO
        || repo == backend("A0_BACKEND_IMAGE_REPO", DEFAULT_REPO))
        && release_number(tag)
    {
        format!("v{tag}")
    } else {
        tag.to_owned()
    };
    let mut out = options(input, true)?;
    let spec = image_spec(&repo, &version);
    for key in ["imageRepo", "tag", "imageRef"] {
        out[key] = spec[key].clone();
    }
    out["binds"] = json!(mounts(text(&input["mountsText"]))?);
    out["pull"] = json!(input["pull"] != false);
    Ok(out)
}
