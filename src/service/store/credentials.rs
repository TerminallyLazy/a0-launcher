//! Only opaque references are persisted. An old Electron secret can be
//! preserved or explicitly replaced, but never decrypted by the Launcher.
use super::{
    Profile, Service, error,
    instances::{instance_id, remote_origin},
    now, text,
};
use anyhow::{Error, Result};
use serde_json::{Map, Value, json};
use url::Url;
use uuid::Uuid;

const MAX_CREDENTIALS: usize = 256;

#[derive(Clone, Copy)]
pub(super) enum Kind {
    Local,
    Remote,
}
use Kind::{Local, Remote};

impl Kind {
    fn remote(self) -> bool {
        matches!(self, Remote)
    }
    fn field(self) -> &'static str {
        match self {
            Local => "localInstanceCredentials",
            Remote => "remoteInstanceCredentials",
        }
    }
    fn id_field(self) -> &'static str {
        match self {
            Local => "containerId",
            Remote => "instanceId",
        }
    }
    fn id(self, value: &Value) -> Result<&str> {
        instance_id(text(value), self.remote()).ok_or_else(|| invalid("Invalid instance"))
    }
}

fn invalid(message: &str) -> Error {
    error("INVALID_INSTANCE_CREDENTIALS", message.to_owned())
}

fn unavailable() -> Error {
    error(
        "CREDENTIAL_STORAGE_UNAVAILABLE",
        "Secure credential storage is unavailable. Unlock your system credential store and try again.",
    )
}

fn unreadable() -> Error {
    error(
        "CREDENTIALS_UNREADABLE",
        "Save your password again in Launcher to use it with this version.",
    )
}

fn normalize(value: &Value, password: bool) -> String {
    let mut remaining = if password { 4096usize } else { 256usize };
    let mut clean: String = text(value)
        .chars()
        .map(|c| if c.is_ascii_control() { ' ' } else { c })
        .collect();
    if !password {
        clean = clean.split_whitespace().collect::<Vec<_>>().join(" ");
    }
    clean
        .chars()
        .take_while(|c| {
            let Some(next) = remaining.checked_sub(c.len_utf16()) else {
                return false;
            };
            remaining = next;
            true
        })
        .collect()
}

fn account(record: &Value) -> Option<&str> {
    let id = record["credentialId"].as_str()?;
    if record["version"] != 2 || id.len() != 36 || Uuid::parse_str(id).ok()?.to_string() != id {
        return None;
    }
    Some(id)
}

fn valid(record: &Value) -> bool {
    if normalize(&record["username"], false).is_empty() {
        return false;
    }
    let legacy = text(&record["encryptedPassword"]).trim();
    account(record).is_some()
        || (!legacy.is_empty()
            && legacy.len() <= 32768
            && legacy
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"+/=".contains(&b)))
}

fn metadata(kind: Kind, id: &str, record: &Value, origin: Option<&str>) -> Value {
    let mut data =
        json!({(kind.id_field()):id, "saved":true,"updatedAt":text(&record["updatedAt"])});
    if account(record).is_none()
        || (kind.remote() && (origin.is_none() || origin != record["origin"].as_str()))
    {
        data["needsReentry"] = true.into();
    } else {
        data["username"] = normalize(&record["username"], false).into();
    }
    data
}

pub(super) fn local_metadata(state: &Value) -> Value {
    let mut out = Map::new();
    if let Some(records) = state[Local.field()].as_object() {
        for (raw_id, record) in records {
            if let Some(id) = instance_id(raw_id, false)
                && valid(record)
            {
                out.insert(id.to_owned(), metadata(Local, id, record, None));
                if out.len() == MAX_CREDENTIALS {
                    break;
                }
            }
        }
    }
    Value::Object(out)
}

pub(super) fn remote_metadata(state: &Value, remotes: &[Value]) -> Value {
    let mut out = Map::new();
    for item in remotes {
        let id = text(&item["id"]);
        let record = &state[Remote.field()][id];
        if valid(record)
            && let Ok(url) = Url::parse(text(&item["url"]))
        {
            let origin = url.origin().ascii_serialization();
            out.insert(id.to_owned(), metadata(Remote, id, record, Some(&origin)));
        }
    }
    Value::Object(out)
}

impl Service {
    async fn account_read(&self, account: &str) -> Result<Option<String>> {
        let response = self
            .native("credentialRead", json!({"id":account}))
            .await
            .map_err(|_| unavailable())?;
        match response.get("secret") {
            Some(Value::Null) => Ok(None),
            Some(Value::String(secret)) => Ok(Some(secret.clone())),
            _ => Err(unavailable()),
        }
    }

    async fn account_delete(&self, account: &str) -> Result<()> {
        let response = self
            .native("credentialDelete", json!({"id":account}))
            .await
            .map_err(|_| unavailable())?;
        if response["ok"] != true {
            return Err(unavailable());
        }
        Ok(())
    }

    pub(super) async fn check_credentials(&self) -> Result<Value> {
        self.account_read(&Uuid::new_v4().to_string()).await?;
        Ok(json!({"available":true}))
    }

    pub(super) async fn credentials_read(&self, kind: Kind, value: &Value) -> Result<Value> {
        let id = kind.id(value)?;
        let state = Profile::open(self).await?.state;
        let record = &state[kind.field()][id];
        if !valid(record) {
            return Ok(Value::Null);
        }
        let account = account(record).ok_or_else(unreadable)?;
        if kind.remote() && record["origin"] != remote_origin(&state, id)? {
            return Err(error(
                "CREDENTIALS_UNREADABLE",
                "The remote address changed. Save your password again for this address.",
            ));
        }
        let password = self
            .account_read(account)
            .await?
            .filter(|p| !p.is_empty())
            .ok_or_else(unreadable)?;
        // A keychain prompt can outlive a rename, removal, edit or another
        // password save. Revalidate the destination and reference after it.
        let current = Profile::open(self).await?.state;
        if current[kind.field()][id] != *record
            || (kind.remote() && record["origin"] != remote_origin(&current, id)?)
        {
            return Err(unreadable());
        }
        Ok(
            json!({(kind.id_field()):id,"username":normalize(&record["username"],false),
            "password":password,"updatedAt":text(&record["updatedAt"])}),
        )
    }

    async fn commit_account(&self, kind: Kind, id: &str, record: &Value) -> Result<Option<String>> {
        let mut profile = Profile::open(self).await?;
        if kind.remote() && record["origin"] != remote_origin(&profile.state, id)? {
            return Err(error(
                "INVALID_REMOTE_INSTANCE",
                "Remote address changed while saving credentials",
            ));
        }
        let field = &mut profile.state[kind.field()];
        if !field.is_object() {
            *field = json!({});
        }
        if field.get(id).is_none()
            && field
                .as_object()
                .is_some_and(|m| m.len() >= MAX_CREDENTIALS)
        {
            return Err(invalid("Too many saved credentials."));
        }
        let previous = account(&field[id]).map(str::to_owned);
        field[id] = record.clone();
        profile.commit().await?;
        Ok(previous)
    }

    pub(super) async fn credentials_write(&self, kind: Kind, args: &Value) -> Result<Value> {
        let id = kind.id(&args[0])?;
        let username = normalize(&args[1]["username"], false);
        let password = normalize(&args[1]["password"], true);
        if username.is_empty() || password.is_empty() {
            return Err(invalid("Username and password are required."));
        }
        #[cfg(windows)]
        if password.len() > 2560 {
            return Err(invalid(
                "This password exceeds the Windows Credential Manager limit of 2560 bytes.",
            ));
        }
        let fresh = Uuid::new_v4().to_string();
        let mut record =
            json!({"version":2,"username":username,"credentialId":fresh,"updatedAt":now()});
        if kind.remote() {
            record["origin"] = remote_origin(&Profile::open(self).await?.state, id)?.into();
        }
        // Stage the new account outside the lock. Unrelated edits during a
        // permission prompt survive because commit reopens the latest state.
        let response = self
            .native("credentialWrite", json!({"id":fresh,"secret":password}))
            .await
            .map_err(|_| unavailable())?;
        if response["ok"] != true {
            return Err(unavailable());
        }
        match self.commit_account(kind, id, &record).await {
            Ok(Some(previous)) => {
                if self.account_delete(&previous).await.is_err() {
                    eprintln!(
                        "Unable to remove the previous password from the system credential store."
                    );
                }
            }
            Ok(None) => {}
            Err(e) => {
                let _ = self.account_delete(&fresh).await;
                return Err(e);
            }
        }
        Ok(metadata(kind, id, &record, record["origin"].as_str()))
    }

    pub(super) async fn credentials_delete(
        &self,
        kind: Kind,
        value: &Value,
        remove_remote: bool,
    ) -> Result<Value> {
        let Some(id) = instance_id(text(value), kind.remote()) else {
            if remove_remote {
                return Err(error("INVALID_REMOTE_INSTANCE", "Invalid remote instance"));
            }
            return Ok(false.into());
        };
        let mut profile = Profile::open(self).await?;
        if remove_remote {
            let Some(remotes) = profile.state["remoteInstances"].as_array_mut() else {
                return Err(not_found());
            };
            let before = remotes.len();
            remotes.retain(|item| item["id"] != id);
            if remotes.len() == before {
                return Err(not_found());
            }
            super::remove_instance_access(&mut profile.state, "remote", id);
        }
        let removed = profile
            .state
            .get_mut(kind.field())
            .and_then(Value::as_object_mut)
            .and_then(|map| map.remove(id));
        if let Some(account) = removed.as_ref().and_then(account) {
            self.account_delete(account).await?;
        }
        if removed.is_some() || remove_remote {
            profile.commit().await?;
        }
        Ok(if remove_remote {
            json!({"deleted":true})
        } else {
            removed.is_some().into()
        })
    }
}

fn not_found() -> Error {
    error("INSTANCE_NOT_FOUND", "Remote instance not found")
}
