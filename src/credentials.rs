//! Private worker requests. Run on a background thread because the OS can
//! ask the user to unlock their credential store.

use rune::credentials::Credentials;
use serde_json::{Value, json};

const SERVICE: &str = "ai.agent0.launcher.instance";
const UNAVAILABLE: &str = "Secure credential storage is unavailable.";

pub fn handle(method: &str, params: &Value) -> Result<Value, String> {
    let store = Credentials::system();
    // Headless Rune runs use volatile storage. Never commit references to
    // those entries to a real profile.
    if !store.is_persistent() {
        return Err(UNAVAILABLE.into());
    }
    with_store(&store, method, params)
}

fn with_store(store: &Credentials, method: &str, params: &Value) -> Result<Value, String> {
    #[cfg(not(test))]
    let service = SERVICE;
    #[cfg(test)]
    let service = live::service_name();
    let id = params["id"]
        .as_str()
        .filter(|id| {
            id.len() == 36
                && id.bytes().enumerate().all(|(index, byte)| match index {
                    8 | 13 | 18 | 23 => byte == b'-',
                    _ => byte.is_ascii_hexdigit(),
                })
        })
        .ok_or("Invalid credential ID")?;

    // Only the Launcher service is addressable. Keep backend details and
    // request data out of errors returned across the process boundary.
    match method {
        "credentialRead" => {
            let item = store.read_account(service, id).map_err(|_| UNAVAILABLE)?;
            let secret = item
                .as_ref()
                .map(|entry| std::str::from_utf8(entry.secret()))
                .transpose()
                .map_err(|_| "Invalid saved credential")?;
            Ok(json!({ "secret": secret }))
        }
        "credentialWrite" => {
            let secret = params["secret"]
                .as_str()
                .filter(|value| !value.is_empty() && value.encode_utf16().count() <= 4096)
                .ok_or("Invalid credential")?;
            store
                .write_account(service, id, secret.as_bytes())
                .map_err(|_| UNAVAILABLE)?;
            Ok(json!({ "ok": true }))
        }
        "credentialDelete" => {
            store.delete_account(service, id).map_err(|_| UNAVAILABLE)?;
            Ok(json!({ "ok": true }))
        }
        _ => Err("Invalid credential operation".into()),
    }
}

#[cfg(test)]
mod live;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credentials_are_scoped_to_one_account_and_deletion_is_idempotent() {
        let store = Credentials::memory();
        let first = json!({"id":"a86e2dbe-bd7f-46e3-97ac-01a034548689", "secret":"synthetic"});
        let second = json!({"id":"955e388c-74db-4f30-9b8a-3a1901945731", "secret":"fixture"});
        for item in [&first, &second] {
            let result = with_store(&store, "credentialWrite", item).unwrap();
            assert_eq!(result, json!({"ok":true}));
        }
        for _ in 0..2 {
            with_store(&store, "credentialDelete", &first).unwrap();
        }
        assert_eq!(
            with_store(&store, "credentialRead", &first).unwrap(),
            json!({"secret":null})
        );
        assert_eq!(
            with_store(&store, "credentialRead", &second).unwrap()["secret"],
            "fixture"
        );
        assert!(with_store(&store, "credentialRead", &json!({"id":"any-account"})).is_err());
        assert!(with_store(&store, "credentialList", &second).is_err());
    }
}
