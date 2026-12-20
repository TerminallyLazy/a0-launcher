use super::{MAX_QUERY, valid_profile};
use url::Url;

#[derive(Debug, PartialEq)]
pub(super) enum Intent {
    Submit { query: String, profile: String },
    Cancel,
    Attach { folder: bool },
    Menu(bool),
    Clear,
    Microphone(bool),
    Copy,
    Dismiss,
}

/// Only the fixed navigation URLs produced by the bundled palette are valid.
/// In particular neither a path nor clipboard text may come from a page.
pub(super) fn parse(raw: &str, composer: bool) -> Option<Intent> {
    if raw.len() > 64 * 1024 || raw.chars().any(char::is_control) {
        return None;
    }
    let url = Url::parse(raw).ok()?;
    let scheme = if composer {
        "a0-tag-compose"
    } else {
        "a0-tag-overlay"
    };
    let host = url.host_str()?;
    let authority = raw.split('?').next()?;
    if url.scheme() != scheme
        || url.fragment().is_some()
        || authority.strip_suffix('/').unwrap_or(authority) != format!("{scheme}://{host}")
    {
        return None;
    }
    if composer && host == "submit" {
        let (mut query, mut profile) = (None, None);
        for (key, value) in url.query_pairs() {
            match key.as_ref() {
                "query" if query.is_none() => query = Some(value.replace('\0', "")),
                "profile" if profile.is_none() => profile = Some(value.into_owned()),
                _ => return None,
            }
        }
        let query = query?;
        let profile = profile?;
        if !valid_profile(&profile) || query.trim().is_empty() || query.chars().count() > MAX_QUERY
        {
            return None;
        }
        return Some(Intent::Submit {
            query: query.trim().into(),
            profile,
        });
    }
    if url.query().is_some() {
        return None;
    }
    Some(match (composer, host) {
        (true, "cancel") => Intent::Cancel,
        (true, "microphone") => Intent::Microphone(true),
        (true, "microphone-cancel") => Intent::Microphone(false),
        (true, "attachments-menu-open") => Intent::Menu(true),
        (true, "attachments-menu-close") => Intent::Menu(false),
        (true, "attach-file") => Intent::Attach { folder: false },
        (true, "attach-folder") => Intent::Attach { folder: true },
        (true, "attachments-clear") => Intent::Clear,
        (false, "copy") => Intent::Copy,
        (false, "dismiss") => Intent::Dismiss,
        _ => return None,
    })
}
