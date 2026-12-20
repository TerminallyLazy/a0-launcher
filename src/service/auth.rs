//! Credentials are resolved by persistent Instance identity and the original
//! origin. The page only receives cookies for a completed first-party login.
use super::{Service, error, text};
use anyhow::{Result, ensure};
use reqwest::{header, redirect::Policy};
use serde_json::{Value, json};
use std::time::Duration;
use url::Url;

pub(super) fn http(value: &str) -> Option<Url> {
    let value = value.trim();
    if value.len() > 16384 || value.chars().any(|ch| ch.is_ascii_control()) {
        return None;
    }
    let url = Url::parse(value).ok()?;
    (matches!(url.scheme(), "https" | "http")
        && url.has_host()
        && url.username().is_empty()
        && url.password().is_none()
        && url.port() != Some(0)
        && url.as_str().len() <= 16384)
        .then_some(url)
}
pub(super) fn local(url: &Url) -> bool {
    matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))
}
pub(crate) fn same(origin: &str, address: &str) -> bool {
    http(origin)
        .zip(http(address))
        .is_some_and(|(a, b)| a.origin() == b.origin())
}

fn same_engine(before: &Value, after: &Value) -> bool {
    fn daemon(env: &Value) -> Option<&str> {
        env["runtimeCandidates"]
            .as_array()?
            .iter()
            .find(|entry| entry["isSelected"] == true)?["daemonId"]
            .as_str()
    }
    before["dockerHost"] == after["dockerHost"]
        && before["selectedRuntimeEndpointId"] == after["selectedRuntimeEndpointId"]
        && daemon(before) == daemon(after)
}

// A port can be reused while an old tab, CLI probe or keychain prompt
// is open. Verify the immutable Docker ID as well as the live UI mapping.
pub(super) fn verify_local(inspect: &Value, id: &str, address: &str) -> Result<()> {
    ensure!(
        super::container_id(id).is_ok()
            && inspect["Id"] == id
            && inspect["State"]["Running"] == true
            && super::health::mapped_url(inspect).is_some_and(|mapped| same(&mapped, address)),
        error(
            "INSTANCE_CHANGED",
            "This Instance stopped or its address changed. Open it again."
        )
    );
    Ok(())
}

fn eligible(target: &Value) -> Option<(&str, &str, Url)> {
    let kind = text(&target["kind"]);
    let url = http(text(&target["url"]))?;
    let id = match kind {
        "remote" if local(&url) || url.scheme() == "https" => text(&target["instanceId"]).trim(),
        "local" if local(&url) => {
            let id = text(&target["containerId"]).trim();
            if id.len() > 128 || !id.bytes().all(|ch| ch.is_ascii_hexdigit()) {
                return None;
            }
            id
        }
        _ => return None,
    };
    (!id.is_empty()).then_some((kind, id, url))
}

impl Service {
    pub(super) async fn remote_instance(&self, id: &str) -> Result<Value> {
        let records = if self.smoke {
            self.smoke_state()?["remoteInstances"].take()
        } else {
            self.store("readRemoteInstances", json!([])).await?
        };
        records
            .as_array()
            .and_then(|items| items.iter().find(|item| item["id"] == id))
            .cloned()
            .ok_or_else(|| error("INSTANCE_NOT_FOUND", "The remote Instance was not found."))
    }

    pub(super) async fn instance_credentials(&self, target: &Value) -> Result<Value> {
        let Some((kind, id, url)) = eligible(target) else {
            return Ok(Value::Null);
        };
        if self.smoke {
            return Ok(
                if kind == "remote"
                    && id == "second"
                    && self.remote_instance(id).await?["url"] == url.as_str()
                {
                    json!({"username":"fixture","password":"synthetic"})
                } else {
                    Value::Null
                },
            );
        }
        let remote = kind == "remote";
        let action = if remote {
            "readRemoteInstanceCredentials"
        } else {
            "readLocalInstanceCredentials"
        };
        let credentials = self.store(action, json!([id])).await?;
        if remote {
            // A user can edit the endpoint while the OS password prompt is visible.
            let saved = self.remote_instance(id).await?;
            if saved["id"] != id || !same(url.as_str(), text(&saved["url"])) {
                return Err(error(
                    "INSTANCE_CHANGED",
                    "This Instance URL changed. Open the Instance again.",
                ));
            }
        } else {
            // Host access also needs proof of ownership when the Instance
            // accepts anonymous connections. Inspect only this container.
            let inspect = tokio::time::timeout(Duration::from_secs(2), async {
                let engine = self.engine().await?;
                let inspect = engine.call("inspectContainer", json!([id])).await?;
                // An endpoint refresh can replace the cached engine while
                // this GET is in flight. Discard results from the old daemon.
                let current = self.engine().await?;
                ensure!(same_engine(engine.environment(), current.environment()));
                Ok(inspect)
            })
            .await
            .ok()
            .and_then(Result::ok)
            .ok_or_else(|| {
                error(
                    "INSTANCE_UNAVAILABLE",
                    "Could not verify the local Instance. Refresh and try again.",
                )
            })?;
            verify_local(&inspect, id, url.as_str())?;
        }
        Ok(credentials)
    }

    pub(super) async fn sign_in(
        &self,
        target: &Value,
        attached: Option<(&str, u64)>,
    ) -> (bool, Vec<String>) {
        let Some((_, _, url)) = eligible(target) else {
            return (false, Vec::new());
        };
        let Ok(credentials) = self.instance_credentials(target).await else {
            return (false, Vec::new());
        };
        // The credential store can remain open while the page is replaced.
        if let Some((id, generation)) = attached
            && !self.active_login(id, generation)
        {
            return (false, Vec::new());
        }
        let user = text(&credentials["username"]).trim();
        let secret = text(&credentials["password"]);
        if user.is_empty() || secret.is_empty() {
            return (false, Vec::new());
        }
        let cookies = login_cookies(&url, user, secret, &self.version)
            .await
            .unwrap_or_default();
        (true, cookies)
    }
}

fn valid_response(url: &Url, status: u16, redirect: &str) -> bool {
    matches!(status, 301..=303)
        && url
            .join(redirect)
            .ok()
            .and_then(|u| http(u.as_str()))
            .is_some_and(|u| u.origin() == url.origin() && u.path() != "/login")
}

async fn login_cookies(url: &Url, user: &str, secret: &str, version: &str) -> Result<Vec<String>> {
    ensure!(local(url) || url.scheme() == "https");
    let login = url.join("/login")?;
    let next = &url[url::Position::BeforePath..url::Position::AfterQuery];
    let reply = reqwest::Client::builder()
        .no_proxy()
        .redirect(Policy::none())
        .retry(reqwest::retry::never())
        .timeout(Duration::from_secs(15))
        .build()?
        .post(login.clone())
        .header(header::USER_AGENT, format!("A0-Launcher/{version}"))
        .form(&[("username", user), ("password", secret), ("next", next)])
        .send()
        .await?;
    let location = reply
        .headers()
        .get(header::LOCATION)
        .and_then(|x| x.to_str().ok())
        .unwrap_or_default();
    ensure!(!location.is_empty() && valid_response(&login, reply.status().as_u16(), location));
    // instance::login_cookie additionally enforces exact host and cookie attributes.
    Ok(reply
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .take(16)
        .filter_map(|cookie| cookie.to_str().ok())
        .filter(|s| s.len() <= 8192 && !s.contains(['\r', '\n', '\0']))
        .map(str::to_owned)
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_runtime_change_invalidates_an_inflight_local_lookup() {
        let original = json!({"dockerHost":"unix:///example.sock","selectedRuntimeEndpointId":"selected",
            "runtimeCandidates":[{"isSelected":true,"daemonId":"a"}]});
        let mut changed = original.clone();
        assert!(same_engine(&original, &changed));
        changed["runtimeCandidates"][0]["daemonId"] = "b".into();
        assert!(!same_engine(&original, &changed));
        changed = original.clone();
        changed["dockerHost"] = "unix:///other.sock".into();
        assert!(!same_engine(&original, &changed));
    }

    #[test]
    fn only_a_running_container_owns_the_same_ui_origin() {
        let id = "a".repeat(64);
        let mut data = json!({"Id":id,"State":{"Running":true},
            "NetworkSettings":{"Ports":{"80/tcp":[{"HostPort":"8880"}],"22/tcp":[{"HostPort":"55022"}]}}});
        let address = "http://127.0.0.1:8880/";
        verify_local(&data, &id, "http://127.0.0.1:8880/login?next=/").unwrap();
        assert!(verify_local(&data, &id[..12], address).is_err());
        assert!(verify_local(&data, &id, "http://127.0.0.1:55022/").is_err());
        data["State"]["Running"] = false.into();
        assert!(verify_local(&data, &id, address).is_err());
        data["State"]["Running"] = true.into();
        data["NetworkSettings"]["Ports"]["80/tcp"][0]["HostPort"] = "8881".into();
        assert!(verify_local(&data, &id, address).is_err());
        data["NetworkSettings"]["Ports"]["80/tcp"][0]["HostPort"] = "8880".into();
        data["NetworkSettings"]["Ports"]["80/tcp"][0]["HostIp"] = "192.0.2.1".into();
        assert!(verify_local(&data, &id, address).is_err());
        data["NetworkSettings"]["Ports"]["80/tcp"][0]["HostIp"] = "127.0.0.1".into();
        verify_local(&data, &id, address).unwrap();
        data["Id"] = "b".repeat(64).into();
        assert!(verify_local(&data, &id, address).is_err());
    }

    #[test]
    fn credentials_never_follow_a_redirect_or_change_of_origin() {
        let url = http("https://demo.invalid/login").unwrap();
        assert!(valid_response(&url, 302, "/chat"));
        for (code, value) in [
            (302, "https://other.invalid/"),
            (302, "//demo.invalid:444/"),
            (302, "/login?bad"),
            (307, "/chat"),
            (308, "/chat"),
            (301, "http://demo.invalid"),
        ] {
            assert!(!valid_response(&url, code, value));
        }
        for value in [
            "https://user:secret@example.invalid/",
            "http://localhost:0",
            "file:///a",
            "http://localhost\n.example/",
        ] {
            assert!(http(value).is_none());
        }
        let target = json!({"kind":"remote","instanceId":"abc","url":"http://example.invalid"});
        assert!(eligible(&target).is_none());
    }
}
