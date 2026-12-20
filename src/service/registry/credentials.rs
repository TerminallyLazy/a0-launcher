//! Docker CLI credential resolution. The Docker helper receives a registry
//! address on stdin and has no access to the launcher's protocol streams.
use super::{command, text};
use base64::{
    Engine as _,
    engine::general_purpose::{STANDARD, STANDARD_NO_PAD},
};
use reqwest::header::HeaderValue;
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const CONFIG_LIMIT: u64 = 8 * 1024 * 1024;
const HELPER_LIMIT: u64 = 1024 * 1024;
pub(super) const HUB: &str = "docker.io";
const HUB_KEYS: [&str; 7] = [
    "https://index.docker.io/v1/",
    "https://index.docker.io/v1",
    "https://registry-1.docker.io",
    "https://registry-1.docker.io/",
    "registry-1.docker.io",
    "index.docker.io",
    HUB,
];

pub(super) fn config_dir() -> Option<PathBuf> {
    std::env::var_os("DOCKER_CONFIG")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .or_else(|| dirs::home_dir().map(|path| path.join(".docker")))
}

fn auth_keys(registry: &str) -> Vec<String> {
    if registry == HUB {
        return HUB_KEYS.iter().map(|s| s.to_string()).collect();
    }
    vec![
        registry.into(),
        format!("https://{registry}"),
        format!("http://{registry}"),
    ]
}

fn normalize(address: &str) -> String {
    let address = address.trim().trim_end_matches('/').to_ascii_lowercase();
    address
        .strip_prefix("https://")
        .or_else(|| address.strip_prefix("http://"))
        .unwrap_or(&address)
        .to_owned()
}

fn inline(config: &Value, keys: &[String]) -> Option<Value> {
    let auths = config["auths"].as_object()?;
    let (address, entry) = keys
        .iter()
        .find_map(|key| auths.get_key_value(key).filter(|(_, v)| v.is_object()))
        .or_else(|| {
            keys.iter().find_map(|key| {
                let key = normalize(key);
                auths
                    .iter()
                    .find(|(candidate, v)| v.is_object() && normalize(candidate) == key)
            })
        })?;
    let token = text(&entry["identitytoken"]).trim();
    if !token.is_empty() {
        return Some(json!({"identitytoken":token,"serveraddress":address}));
    }
    let user = text(&entry["username"]).trim();
    let pass = text(&entry["password"]);
    if !user.is_empty() && !pass.is_empty() {
        return Some(json!({"username":user,"password":pass,"serveraddress":address}));
    }
    let encoded = text(&entry["auth"]).trim();
    let decoded = STANDARD
        .decode(encoded)
        .or_else(|_| STANDARD_NO_PAD.decode(encoded))
        .ok()?;
    let (user, pass) = std::str::from_utf8(&decoded).ok()?.split_once(':')?;
    (!user.is_empty() && !pass.is_empty())
        .then(|| json!({"username":user,"password":pass,"serveraddress":address}))
}

fn helper_name<'a>(config: &'a Value, address: &str, registry: &str) -> Option<&'a str> {
    let normalized = normalize(address);
    let name = [
        address,
        address.trim_end_matches('/'),
        normalized.as_str(),
        registry,
    ]
    .iter()
    .map(|key| text(&config["credHelpers"][*key]).trim())
    .find(|helper| !helper.is_empty())
    .unwrap_or_else(|| text(&config["credsStore"]).trim());
    (!name.is_empty()
        && name.len() <= 256
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b)))
    .then_some(name)
}

fn helper_entry(record: &Value, address: &str) -> Option<Value> {
    let username = text(&record["Username"]).trim();
    let secret = text(&record["Secret"]);
    if secret.is_empty() || username.is_empty() {
        return None;
    }
    if username == "<token>" {
        Some(json!({"identitytoken":secret,"serveraddress":address}))
    } else {
        Some(json!({"username":username,"password":secret,"serveraddress":address}))
    }
}

async fn get_helper(helper: &str, address: &str) -> Option<Value> {
    let program = crate::service::projects::credential_helper(helper).await?;
    let mut child = command(program)
        .arg("get")
        .stdin(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    // Keep kill-on-drop enabled. The caller may cancel during a keychain prompt.
    let read = async {
        child
            .stdin
            .take()?
            .write_all(address.as_bytes())
            .await
            .ok()?;
        let mut bytes = Vec::new();
        child
            .stdout
            .take()?
            .take(HELPER_LIMIT + 1)
            .read_to_end(&mut bytes)
            .await
            .ok()?;
        if bytes.len() as u64 > HELPER_LIMIT || !child.wait().await.ok()?.success() {
            return None;
        }
        let value: Value = serde_json::from_slice(&bytes).ok()?;
        helper_entry(&value, address)
    };
    tokio::time::timeout(Duration::from_millis(2500), read)
        .await
        .ok()
        .flatten()
}

async fn config(directory: &Path) -> Option<Value> {
    let path = directory.join("config.json");
    let metadata = tokio::fs::metadata(&path).await.ok()?;
    if !metadata.is_file() || metadata.len() > CONFIG_LIMIT {
        return None;
    }
    let mut bytes = Vec::new();
    tokio::fs::File::open(path)
        .await
        .ok()?
        .take(CONFIG_LIMIT + 1)
        .read_to_end(&mut bytes)
        .await
        .ok()?;
    if bytes.len() as u64 > CONFIG_LIMIT {
        return None;
    }
    serde_json::from_slice(&bytes).ok()
}

pub(super) async fn lookup(directory: Option<&Path>, registry: &str) -> Value {
    let Some(directory) = directory else {
        return Value::Null;
    };
    let Some(config) = config(directory).await else {
        return Value::Null;
    };
    let keys = auth_keys(registry);
    if let Some(auth) = inline(&config, &keys) {
        return auth;
    }
    for address in keys {
        if let Some(helper) = helper_name(&config, &address, registry)
            && let Some(auth) = get_helper(helper, &address).await
        {
            return auth;
        }
    }
    Value::Null
}

/// Identity tokens are only for the Engine. A Hub bearer token exchange takes
/// a username and password (including a personal access token) or no login.
pub(super) fn basic(auth: &Value) -> Option<HeaderValue> {
    let user = text(&auth["username"]).trim();
    let password = text(&auth["password"]);
    if user.is_empty() || password.is_empty() {
        return None;
    }
    let encoded = STANDARD.encode(format!("{user}:{password}"));
    let mut header = HeaderValue::from_str(&format!("Basic {encoded}")).ok()?;
    header.set_sensitive(true);
    Some(header)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helper_selection_and_identity_tokens() {
        let settings = json!({"credHelpers":{"docker.io":"desktop","example.test":"../bad"},"credsStore":"osxkeychain"});
        assert_eq!(helper_name(&settings, HUB_KEYS[0], HUB), Some("desktop"));
        assert_eq!(helper_name(&settings, "example.test", "example.test"), None);
        assert_eq!(
            helper_name(&settings, "example.org", "example.org"),
            Some("osxkeychain")
        );
        let token =
            helper_entry(&json!({"Secret":"demo","Username":"<token>"}), HUB_KEYS[0]).unwrap();
        assert_eq!(
            token,
            json!({"identitytoken":"demo","serveraddress":HUB_KEYS[0]})
        );
        assert!(basic(&token).is_none());
        let login = helper_entry(
            &json!({"Username":"robot","Secret":" pw:123 "}),
            "custom.test",
        )
        .unwrap();
        assert_eq!(
            login,
            json!({"username":"robot","password":" pw:123 ","serveraddress":"custom.test"})
        );
        let basic = basic(&login).unwrap();
        assert!(basic.is_sensitive());
        assert_eq!(
            basic,
            format!("Basic {}", STANDARD.encode("robot: pw:123 "))
        );
    }

    #[tokio::test]
    async fn inline_credentials_stay_bound_to_their_registry_and_port() {
        let dir = tempfile::tempdir().unwrap();
        let config = json!({"auths":{
            "https://index.docker.io/v1/":{"auth":STANDARD.encode("robot:pw:123")},
            "https://registry.test:443/":{"username":"custom","password":" hi "},
            "other.test":{"identitytoken":"identity"}
        }});
        std::fs::write(dir.path().join("config.json"), config.to_string()).unwrap();
        let directory = Some(dir.path());
        assert_eq!(
            lookup(directory, HUB).await,
            json!({"serveraddress":HUB_KEYS[0],"username":"robot","password":"pw:123"})
        );
        assert_eq!(
            lookup(directory, "registry.test:443").await["password"],
            " hi "
        );
        assert_eq!(lookup(directory, "registry.test").await, Value::Null);
        assert_eq!(
            lookup(directory, "other.test").await["identitytoken"],
            "identity"
        );
    }
}
