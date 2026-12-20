//! Only rewrite the known Launcher binding. Refuse unknown GVariant encodings
//! instead of accidentally dropping another application's shortcut.
const PATH: &str = "/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/a0-tag/";
const BINDING: &str = "<Control><Shift>Return";
#[cfg(target_os = "linux")]
const SCHEMA: &str = "org.gnome.settings-daemon.plugins.media-keys";
#[cfg(target_os = "linux")]
const KEYS: &str = "custom-keybindings";

fn parse(input: &str) -> Option<Vec<String>> {
    let input = input.trim().trim_start_matches("@as ").trim();
    let mut paths = Vec::new();
    let inner = input.strip_prefix('[')?.strip_suffix(']')?.trim();
    if inner.is_empty() {
        return Some(paths);
    }
    for quoted in inner.split(',') {
        let path = quoted.trim().strip_prefix('\'')?.strip_suffix('\'')?;
        if !path.starts_with('/')
            || !path.ends_with('/')
            || !path
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"/_-.".contains(&b))
        {
            return None;
        }
        paths.push(path.to_owned());
    }
    Some(paths)
}
fn serialize(paths: &[String], enable: bool) -> String {
    let mut items: Vec<String> = paths
        .iter()
        .filter(|p| *p != PATH)
        .map(|p| format!("'{p}'"))
        .collect();
    if enable {
        items.push(format!("'{PATH}'"));
    }
    format!("[{}]", items.join(", "))
}
fn matches_binding(input: &str) -> bool {
    let cleaned: String = input.trim().trim_matches('\'').split_whitespace().collect();
    let binding = cleaned
        .to_ascii_lowercase()
        .replace("<primary>", "<control>")
        .replace("<ctrl>", "<control>");
    binding == BINDING.to_ascii_lowercase() || binding == "<shift><control>return"
}
fn start_time(stat: &str) -> Option<u64> {
    stat.rsplit_once(") ")?
        .1
        .split_whitespace()
        .nth(19)?
        .parse()
        .ok()
}
fn command_line(pid: u32, start: u64) -> String {
    format!(
        r#"/bin/sh -c 'stat=$(/bin/cat /proc/{pid}/stat 2>/dev/null) || exit 0; rest=${{stat##*) }}; set -- $rest; [ "${{20}}" = "{start}" ] && /bin/kill -USR2 {pid}'"#
    )
}

fn owner(command: &str) -> Option<(u32, u64)> {
    let command = command.trim();
    let raw = command
        .strip_prefix('\'')
        .and_then(|s| s.strip_suffix('\''))
        .or_else(|| command.strip_prefix('"').and_then(|s| s.strip_suffix('"')))
        .unwrap_or(command)
        .replace("\\'", "'")
        .replace("\\\"", "\"");
    let command = raw.trim_end_matches('\'');
    let pid = command
        .split_once("/bin/kill -USR2 ")?
        .1
        .parse::<u32>()
        .ok()?;
    let start = command
        .split_once(" = \"")?
        .1
        .split_once("\" ]")?
        .0
        .parse::<u64>()
        .ok()?;
    (command_line(pid, start).trim_end_matches('\'') == command).then_some((pid, start))
}

#[cfg(target_os = "linux")]
fn schema(path: &str) -> String {
    format!("{SCHEMA}.custom-keybinding:{path}")
}
#[cfg(target_os = "linux")]
pub(super) fn supported() -> bool {
    let desktop = std::env::var("XDG_CURRENT_DESKTOP")
        .ok()
        .filter(|s| !s.is_empty())
        .or_else(|| std::env::var("DESKTOP_SESSION").ok())
        .unwrap_or_default();
    std::env::var("XDG_SESSION_TYPE").as_deref() == Ok("wayland")
        && desktop.to_ascii_lowercase().contains("gnome")
}
// Failed or cancelled portal registration is never permission to write
// desktop settings. Only a complete portal description can prove absence.
#[cfg(target_os = "linux")]
fn lacks_shortcuts(xml: &str) -> bool {
    if xml.contains('\0') {
        return false;
    }
    let Ok(node) = gtk::gio::DBusNodeInfo::for_xml(xml) else {
        return false;
    };
    ["Settings", "OpenURI", "FileChooser"].iter().any(|name| {
        node.lookup_interface(&format!("org.freedesktop.portal.{name}"))
            .is_some()
    }) && node
        .lookup_interface("org.freedesktop.portal.GlobalShortcuts")
        .is_none()
}

#[cfg(target_os = "linux")]
pub(super) async fn missing_portal() -> bool {
    use crate::service::{command, run};
    let result = run(
        command("gdbus").args([
            "introspect",
            "--session",
            "--dest",
            "org.freedesktop.portal.Desktop",
            "--object-path",
            "/org/freedesktop/portal/desktop",
            "--xml",
        ]),
        std::time::Duration::from_secs(2),
        512 * 1024,
    )
    .await;
    result.is_ok_and(|out| {
        out.status.success() && std::str::from_utf8(&out.stdout).is_ok_and(lacks_shortcuts)
    })
}
#[cfg(target_os = "linux")]
async fn setting(args: &[&str]) -> Option<String> {
    use crate::service::{command, run};
    let out = run(
        command("gsettings").args(args),
        std::time::Duration::from_secs(5),
        64 * 1024,
    )
    .await
    .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8(out.stdout).ok()?.trim().to_owned())
}
#[cfg(target_os = "linux")]
async fn paths() -> Option<Vec<String>> {
    parse(&setting(&["get", SCHEMA, KEYS]).await?)
}
#[cfg(target_os = "linux")]
async fn process_start(pid: u32) -> Option<u64> {
    start_time(
        &tokio::fs::read_to_string(format!("/proc/{pid}/stat"))
            .await
            .ok()?,
    )
}

#[cfg(target_os = "linux")]
pub(super) async fn cleanup(ours: Option<u32>) {
    let our_key = schema(PATH);
    let Some(command) = setting(&["get", &our_key, "command"]).await else {
        return;
    };
    // Never clear the user's binding or one in use by another live Launcher.
    let Some((pid, start)) = owner(&command) else {
        return;
    };
    if ours.is_some_and(|current| current != pid)
        || (ours.is_none() && process_start(pid).await == Some(start))
    {
        return;
    }
    // Read the user's list last to preserve changes during the ownership check.
    let Some(paths) = paths().await else { return };
    if paths.iter().any(|p| p == PATH)
        && setting(&["set", SCHEMA, KEYS, &serialize(&paths, false)])
            .await
            .is_none()
    {
        return;
    }
    for key in ["name", "binding", "command"] {
        let _ = setting(&["reset", &our_key, key]).await;
    }
}

#[cfg(target_os = "linux")]
pub(super) async fn register() -> bool {
    let pid = std::process::id();
    let Some(start) = process_start(pid).await else {
        return false;
    };
    if pid <= 1 {
        return false;
    }
    cleanup(None).await;
    let Some(original) = paths().await else {
        return false;
    };
    for path in &original {
        if path == PATH {
            return false;
        }
        let Some(value) = setting(&["get", &schema(path), "binding"]).await else {
            return false;
        };
        if matches_binding(&value) {
            return false;
        }
    }
    let key = schema(PATH);
    // Set the PID guard first. A cancelled setup can be recognized on the next launch.
    for (name, value) in [
        ("command", command_line(pid, start)),
        ("name", "Agent Zero Tag".to_owned()),
        ("binding", BINDING.to_owned()),
    ] {
        if setting(&["set", &key, name, &value]).await.is_none() {
            cleanup(Some(pid)).await;
            return false;
        }
    }
    if paths().await.as_ref() != Some(&original)
        || setting(&["set", SCHEMA, KEYS, &serialize(&original, true)])
            .await
            .is_none()
    {
        cleanup(Some(pid)).await;
        return false;
    }
    true
}
#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(target_os = "linux")]
    #[test]
    fn require_proof_the_desktop_lacks_a_shortcut_portal() {
        let settings = r#"<interface name="org.freedesktop.portal.Settings"/>"#;
        let shortcuts = r#"<interface name="org.freedesktop.portal.GlobalShortcuts"/>"#;
        assert!(lacks_shortcuts(&format!("<node>{settings}</node>")));
        assert!(!lacks_shortcuts(&format!(
            "<node>{settings}{shortcuts}</node>"
        )));
        assert!(!lacks_shortcuts(&format!("<node>{settings}")));
        assert!(!lacks_shortcuts("<node/>"));
        assert!(!lacks_shortcuts("Permission denied"));
    }

    #[test]
    fn preserve_other_bindings_and_fail_closed_on_unreadable_lists() {
        assert_eq!(parse("@as []"), Some(vec![]));
        let old = parse("['/first/', '/second/']").unwrap();
        let with = parse(&serialize(&old, true)).unwrap();
        assert_eq!(serialize(&with, true), serialize(&old, true));
        assert_eq!(parse(&serialize(&with, false)), Some(old));
        assert!(parse("['/first/', broken]").is_none());
        assert!(matches_binding("'<Primary> <Shift>Return'"));
        assert!(matches_binding("<Shift><Control>Return"));
        assert!(matches_binding("<Shift><Primary>Return"));
        assert!(matches_binding("<Ctrl><Shift>Return"));
        assert!(!matches_binding("<Shift>Return"));
        let stat = format!(
            "5 (Agent )) Launcher) S {} 45 98",
            (0..18).map(|i| i.to_string()).collect::<Vec<_>>().join(" ")
        );
        assert_eq!(start_time(&stat), Some(45));
        let command = command_line(7, 45);
        assert_eq!(owner(&command), Some((7, 45)));
        assert_eq!(
            owner(&format!("'{}'", command.replace('\'', "\\'"))),
            Some((7, 45))
        );
        assert_eq!(owner(&format!("user command {command}")), None);
        assert!(command_line(7, 45).contains(r#"[ "${20}" = "45" ] && /bin/kill -USR2 7"#));
    }
}
