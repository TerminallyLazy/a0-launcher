use super::{Service, Tabs, text};
use serde_json::{Value, json};

enum Action<'a> {
    Select(&'a str),
    Zoom(&'a str, f64),
    Reload(&'a str),
}
fn action<'a>(tabs: &'a Tabs, surface: &str, input: &Value, mac: bool) -> Option<Action<'a>> {
    if input["type"] != "keyDown" {
        return None;
    }
    let main = surface == "main";
    let current = tabs
        .get(if main { &tabs.active } else { surface })
        .filter(|tab| {
            if tab.detached {
                !main && tab.visible
            } else {
                tab.id == tabs.active && !tabs.bounds.is_null()
            }
        });
    let key = text(&input["key"]);
    let code = text(&input["code"]);
    let alt = input["alt"] == true;
    let shift = input["shift"] == true;
    let control = input["control"] == true;
    let meta = input["meta"] == true;
    let primary = if mac {
        meta && !control
    } else {
        control && !meta
    };
    if let Some(tab) = current.filter(|t| t.ready) {
        if key == "F5" {
            return Some(Action::Reload(&tab.id));
        }
        if primary && !alt {
            let delta = match (key, code) {
                ("+" | "=", _) | (_, "NumpadAdd") => Some(0.5),
                ("-", _) | (_, "NumpadSubtract") => Some(-0.5),
                ("0", _) if !shift => Some(0.),
                _ => None,
            };
            if let Some(delta) = delta {
                return Some(Action::Zoom(&tab.id, delta));
            }
        }
    }
    // The native strip stays usable while the first document loads. Keys
    // from a page still require a ready, visible, attached browser.
    let selectable = (main && tabs.active.is_empty())
        || current.is_some_and(|t| !t.detached && (main || t.ready));
    if alt || !selectable {
        return None;
    }
    let ids: Vec<_> = std::iter::once("")
        .chain(
            tabs.order
                .iter()
                .filter(|tab| !tab.detached)
                .map(|tab| tab.id.as_str()),
        )
        .collect();
    if ids.len() < 2 {
        return None;
    }
    if key == "Tab" && control && !meta {
        let i = ids
            .iter()
            .position(|s| *s == tabs.active)
            .unwrap_or_default();
        let pos = if shift { i + ids.len() - 1 } else { i + 1 };
        return Some(Action::Select(ids[pos % ids.len()]));
    }
    let digit = code.strip_prefix("Digit").unwrap_or(key);
    if primary && !shift && matches!(digit.as_bytes(), [b'1'..=b'9']) {
        return ids
            .get(usize::from(digit.as_bytes()[0] - b'1'))
            .map(|id| Action::Select(id));
    }
    None
}

impl Service {
    pub(in crate::service) fn shortcut(&self, surface: &str, input: &Value) {
        let mut tabs = self.tabs.borrow_mut();
        match action(&tabs, surface, input, cfg!(target_os = "macos")) {
            Some(Action::Zoom(id, delta)) => {
                let id = id.to_string();
                if let Some(tab) = tabs.get_mut(&id) {
                    tab.zoom = if delta == 0. {
                        0.
                    } else {
                        (tab.zoom + delta).clamp(-6., 6.)
                    };
                    self.post(
                        "instance.command",
                        json!({"id":id,"action":"zoom","level":tab.zoom}),
                    );
                }
            }
            Some(Action::Reload(id)) => {
                self.post("instance.command", json!({"id":id,"action":"reload"}))
            }
            Some(Action::Select(id)) => {
                let id = id.to_owned();
                drop(tabs);
                if self.select(&id).is_ok() {
                    if id.is_empty() {
                        self.post("window.focus", json!({"id":"main"}));
                    } else {
                        self.post("instance.command", json!({"id":id,"action":"focus"}));
                    }
                }
            }
            None => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_visible_strip_can_switch_away_from_an_initial_load() {
        let dir = tempfile::tempdir().unwrap();
        let app = Service::fixture(dir.path());
        app.fixture_tab("one", "remote:r1");
        app.fixture_tab("two", "remote:r2");
        let mut tabs = app.tabs.borrow_mut();
        let tab = tabs.get_mut("two").unwrap();
        tab.loading = true;
        tab.ready = false;

        let home = json!({"type":"keyDown","key":"1","meta":true});
        let previous = json!({"type":"keyDown","key":"Tab","control":true,"shift":true});
        assert!(matches!(
            action(&tabs, "main", &home, true),
            Some(Action::Select(""))
        ));
        assert!(matches!(
            action(&tabs, "main", &previous, false),
            Some(Action::Select("one"))
        ));
        assert!(action(&tabs, "two", &home, true).is_none());
        assert!(action(&tabs, "one", &previous, false).is_none());
        for key in ["F5", "+"] {
            let input = json!({"type":"keyDown","key":key,"control":true});
            assert!(action(&tabs, "main", &input, false).is_none());
        }
        tabs.bounds = Value::Null;
        assert!(action(&tabs, "main", &previous, false).is_none());
    }
}
