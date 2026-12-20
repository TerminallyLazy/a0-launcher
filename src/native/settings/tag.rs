//! The service verifies the selected tab's live lease. Never offer a
//! different tab's profiles while waiting for that service response.
use super::*;

#[derive(Default)]
pub(super) struct Profiles {
    generation: u64,
    key: String,
    loading: bool,
    values: Value,
    error: String,
}

impl Profiles {
    pub(super) fn reset(&mut self) {
        *self = Self {
            generation: self.generation.wrapping_add(1),
            ..Self::default()
        };
    }

    fn begin(&mut self, key: &str) -> u64 {
        self.reset();
        self.loading = true;
        self.key = key.to_owned();
        self.generation
    }

    fn finish(&mut self, generation: u64, result: Result<Value, String>) -> Option<String> {
        if generation != self.generation {
            return None;
        }
        self.loading = false;
        match result {
            Err(error) => {
                self.error = error;
                None
            }
            Ok(mut result) => {
                self.values = result["profiles"].take();
                let default = txt(&result["defaultProfile"]);
                list(&self.values)
                    .iter()
                    .any(|p| p["key"] == default)
                    .then(|| default.to_owned())
            }
        }
    }
}

pub(super) fn load(s: &mut State, explicit: bool) {
    let snapshot = s.ui.settings.preferences.snapshot(&s.ui.data);
    let config = &snapshot["a0Tag"];
    let key = txt(&config["instanceKey"]);
    if key.is_empty() || (s.ui.settings.tag.loading && s.ui.settings.tag.key == key) {
        return;
    }
    if !explicit && config["enabled"] != true {
        return;
    }
    let generation = s.ui.settings.tag.begin(key);
    call(
        s,
        "getA0TagProfiles",
        json!({"instanceKey":key}),
        move |s, result| {
            let Some(profile) = s.ui.settings.tag.finish(generation, result) else {
                return;
            };
            let current = s.ui.settings.preferences.snapshot(&s.ui.data);
            if current["a0Tag"]["instanceKey"] == s.ui.settings.tag.key
                && current["a0Tag"]["defaultProfile"] == ""
            {
                s.ui.settings
                    .preferences
                    .set("/a0Tag/defaultProfile", profile);
            }
        },
    );
}

fn instance_choices(data: &Value) -> Vec<(String, String)> {
    let mut options = vec![(String::new(), "Choose an Instance".into())];
    for (source, kind, identity, name) in [
        ("containers", "local", "containerId", "instanceName"),
        ("remoteInstances", "remote", "id", "name"),
    ] {
        for entry in list(&data[source]) {
            let id = txt(&entry[identity]);
            if id.is_empty() {
                continue;
            }
            let display = [txt(&entry[name]), txt(&entry["containerName"]), id]
                .into_iter()
                .find(|name| !name.trim().is_empty())
                .unwrap_or(id);
            let origin = if kind == "local" {
                format!("Local · {}", id.chars().take(12).collect::<String>())
            } else {
                format!("Remote · {}", txt(&entry["url"]))
            };
            options.push((format!("{kind}:{id}"), format!("{display}   ·   {origin}")));
        }
    }
    options
}

fn keep_unavailable(options: &mut Vec<(String, String)>, value: &str) {
    if !value.is_empty() && !options.iter().any(|(key, _)| key == value) {
        options.push((value.to_owned(), format!("{value} (unavailable)")));
    }
}

fn select_instance(s: &mut State, key: String) {
    let settings = &mut s.ui.settings;
    if settings.preferences.snapshot(&s.ui.data)["a0Tag"]["instanceKey"] != key {
        settings.tag.reset();
        settings.preferences.set("/a0Tag/instanceKey", key);
        settings.preferences.set("/a0Tag/defaultProfile", "");
    }
    load(s, true);
}

pub(super) fn view(s: &State, _: f32) -> El {
    let live = &s.ui.data["a0Tag"];
    let snapshot = s.ui.settings.preferences.snapshot(&s.ui.data);
    let config = &snapshot["a0Tag"];
    let key = txt(&config["instanceKey"]);
    let profile = txt(&config["defaultProfile"]);
    let mut instances = instance_choices(&s.ui.data);
    keep_unavailable(&mut instances, key);
    let profiles = &s.ui.settings.tag;
    let loading = key == profiles.key && profiles.loading;
    let mut choices = vec![(
        String::new(),
        if loading {
            "Loading profiles…"
        } else if key.is_empty() {
            "Choose an Instance first"
        } else {
            "Choose a profile"
        }
        .into(),
    )];
    if key == profiles.key {
        for item in list(&profiles.values) {
            let id = txt(&item["key"]);
            let name = txt(&item["label"]);
            choices.push((id.to_owned(), format!("{name}   ·   @a0.{id}")));
        }
    }
    if !profile.is_empty() && !choices.iter().any(|(id, _)| id == profile) {
        let suffix = if profiles.key == key && profiles.values.is_array() {
            "unavailable"
        } else {
            "saved"
        };
        choices.push((profile.into(), format!("@a0.{profile} ({suffix})")));
    }
    let changed = live["config"] != *config;
    let status = if changed {
        "Save settings to apply this selection."
    } else {
        txt(&live["message"])
    };
    let tone = match txt(&live["status"]) {
        _ if changed => BLUE,
        "ready" | "running" => GREEN,
        "disabled" => GRAY,
        _ => AMBER,
    };
    let shortcut = if cfg!(target_os = "macos") {
        "⌘ ⇧ Return"
    } else {
        "Ctrl + Shift + Enter"
    };
    let mut panel = panel()
        .child(toggle(
            "prefs-tag-enabled",
            "Enable A0 Tag",
            config["enabled"] == true,
            true,
            |s, enabled| {
                s.ui.settings.preferences.set("/a0Tag/enabled", enabled);
                if enabled {
                    load(s, true)
                }
            },
        ))
        .child(label(status, 13., 500., tone).wrap().role("status"))
        .child(line())
        .child(text_row(
            "Agent Zero Instance",
            select("prefs-tag-instance", key, instances, true, select_instance),
        ))
        .child(
            note("Keep this Instance open in Launcher with Host access and Computer Use enabled.")
                .wrap(),
        )
        .child(
            row()
                .center_y()
                .w_full()
                .child(caption("Default profile"))
                .child(spacer())
                .child(button(
                    "prefs-tag-reload",
                    "Reload profiles",
                    Style::Quiet,
                    !loading && !key.is_empty(),
                    |s| load(s, true),
                )),
        )
        .child(select(
            "prefs-tag-profile",
            profile,
            choices,
            !key.is_empty() && !loading,
            |s, id| {
                s.ui.settings.preferences.set("/a0Tag/defaultProfile", id);
            },
        ));
    if key == profiles.key && !profiles.error.is_empty() {
        panel = panel.child(
            label(profiles.error.clone(), 13., 500., AMBER)
                .wrap()
                .role("status"),
        );
    }
    col().w_full().gap(14.)
        .child(row().w_full().center_y()
            .child(label("A0 Tag shortcut", 17., 600., WHITE)).child(spacer())
            .child(label(shortcut, 13., 600., BLUE).px(12.).py(7.).radius(6.).fill(Color::srgb(0x223450))))
        .child(note("Type @a0 or @a0.profile and a request, then use the shortcut to replace it inline. If Launcher can’t use an editable range, it opens the command palette.").wrap())
        .child(panel)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_profile_reply_cannot_cross_an_instance_change() {
        let mut p = Profiles::default();
        let old = p.begin("local:test");
        let new = p.begin("remote:test");
        let reply = json!({"profiles":[{"key":"developer","label":"Developer"}],"defaultProfile":"developer"});
        assert_eq!(p.finish(old, Ok(reply.clone())), None);
        assert!(p.loading);
        assert!(p.values.is_null());
        assert_eq!(p.finish(new, Ok(reply)).as_deref(), Some("developer"));
        assert!(!p.loading);
        assert_eq!(p.key, "remote:test");
        p.reset();
        assert_eq!(p.finish(new, Err("expired".into())), None);
        assert!(p.error.is_empty());
    }
}
