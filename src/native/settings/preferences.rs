//! Apply only the fields the user changed over the latest service snapshot.
//! A refresh in another pane must neither overwrite edits nor roll back an
//! unrelated preference changed by Create Instance.
use super::*;
use crate::native::versions::models;
use std::collections::BTreeMap;

const SECTIONS: &[(&str, &str)] = &[
    ("portPreferences", "Ports"),
    ("storagePreferences", "Workspace"),
    ("instanceDefaults", "Models"),
    ("hostAccess", "Host access"),
    ("a0Tag", "A0 Tag"),
];
type Edits = BTreeMap<String, Value>;

#[derive(Default)]
pub(super) struct Draft {
    fields: Edits,
    pub(super) saving: bool,
}

impl Draft {
    pub(super) fn changed(&self) -> bool {
        !self.fields.is_empty()
    }

    pub(super) fn set(&mut self, pointer: impl Into<String>, value: impl Into<Value>) {
        self.fields.insert(pointer.into(), value.into());
    }

    pub(super) fn snapshot(&self, state: &Value) -> Value {
        let storage = &state["storagePreferences"];
        let host = &state["hostAccess"]["defaults"];
        let tag = &state["a0Tag"]["config"];
        let ports = &state["portPreferences"];
        let text_or = |value: &Value, fallback: &str| {
            value
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or(fallback)
                .to_owned()
        };
        let mut prefs = json!({
            "portPreferences": {
                "ui": ports["ui"].as_u64().unwrap_or(8880).to_string(),
                "ssh": ports["ssh"].as_u64().unwrap_or(55022).to_string()
            },
            "storagePreferences": {
                "mode": text_or(&storage["mode"], "host_directory"),
                "hostRoot": text_or(&storage["hostRoot"], "~/agent-zero"),
                "hostPathMode": text_or(&storage["hostPathMode"], "per_instance"),
                "volumePrefix": text_or(&storage["volumePrefix"], "a0-launcher")
            },
            "hostAccess": {
                "onboardingComplete": true,
                "defaults": {
                    "configured": host["configured"] == true,
                    "masterEnabled": host["masterEnabled"] == true,
                    "folder": txt(&host["folder"]),
                    "scopes": host["scopes"],
                    "browserSelection": txt(&host["browserSelection"])
                }
            },
            "a0Tag": {
                "version": 1,
                "enabled": tag["enabled"] == true,
                "instanceKey": txt(&tag["instanceKey"]),
                "defaultProfile": txt(&tag["defaultProfile"])
            },
            "instanceDefaults": models::normalized(&state["instanceDefaults"])
        });
        for (path, value) in &self.fields {
            if let Some(field) = prefs.pointer_mut(path) {
                *field = value.clone();
            }
        }
        prefs
    }

    fn payload(&self, state: &Value) -> Result<Value, (usize, String)> {
        let mut prefs = self.snapshot(state);
        let ports = &mut prefs["portPreferences"];
        for (key, label, fallback) in [("ui", "UI", 8880u16), ("ssh", "SSH", 55022)] {
            let value = txt(&ports[key]).trim();
            let port = if value.is_empty() {
                fallback
            } else {
                value
                    .parse::<u16>()
                    .ok()
                    .filter(|port| *port > 0)
                    .ok_or_else(|| (0, format!("Use a {label} port between 1 and 65535.")))?
            };
            ports[key] = port.into();
        }
        if ports["ui"] == ports["ssh"] {
            return Err((0, "Choose different ports for UI and SSH.".into()));
        }
        let path = txt(&prefs["storagePreferences"]["hostRoot"]);
        if path.contains(char::is_control) || path.chars().count() > 512 {
            return Err((
                1,
                "Choose a valid workspace folder with a shorter path.".into(),
            ));
        }
        models::validate(&prefs["instanceDefaults"]).map_err(|error| (2, error))?;
        let tag = &prefs["a0Tag"];
        if tag["enabled"] == true && (tag["instanceKey"] == "" || tag["defaultProfile"] == "") {
            return Err((
                3,
                "Choose an open Instance and its default profile for A0 Tag.".into(),
            ));
        }
        Ok(prefs)
    }

    fn saved(&mut self, submitted: &Edits, response: &Value) -> Vec<&'static str> {
        // A partial failure or an edit made while saving stays in the form.
        self.fields.retain(|path, value| {
            let section = path.split('/').nth(1).unwrap_or("");
            response["saved"][section] != true || submitted.get(path) != Some(value)
        });
        SECTIONS
            .iter()
            .filter_map(|&(key, title)| (response["saved"][key] != true).then_some(title))
            .collect()
    }
}

pub(super) fn discard(s: &mut State) {
    if !s.ui.settings.preferences.saving {
        s.ui.settings.preferences.fields.clear();
        s.ui.settings.tag.reset();
        if SETTINGS[s.ui.settings.settings_tab].0 == "tag" {
            tag::load(s, false);
        }
    }
}

pub(super) fn save(s: &mut State) {
    let draft = &s.ui.settings.preferences;
    if draft.saving || s.ui.busy {
        return;
    }
    let data = &s.ui.data;
    if !data["portPreferences"].is_object() || !data["hostAccess"]["defaults"].is_object() {
        problem(s, "Wait for Launcher to load your settings.");
        return;
    }
    let body = match draft.payload(data) {
        Ok(body) => body,
        Err((tab, detail)) => {
            switch(s, tab);
            problem(s, detail);
            return;
        }
    };
    let submitted = draft.fields.clone();
    s.ui.settings.preferences.saving = true;
    call(s, "setSettings", body, move |s, result| {
        let draft = &mut s.ui.settings.preferences;
        draft.saving = false;
        match result {
            Err(error) => problem(s, error),
            Ok(saved) => {
                let failed = draft.saved(&submitted, &saved);
                if failed.is_empty() {
                    message(s, "Settings saved.");
                } else {
                    problem(s, format!("Could not save {}.", failed.join(", ")));
                }
            }
        }
    });
}

fn form_input(s: &State, prefs: &Value, path: &'static str, name: &str, hint: &str) -> El {
    let current = prefs.pointer(path).and_then(Value::as_str).unwrap_or("");
    field(
        s,
        format!("prefs-{}", path.trim_start_matches('/').replace('/', "-")),
        current,
        hint,
        false,
        move |s, value| s.ui.settings.preferences.set(path, value),
    )
    .label(name.to_owned())
}

fn ports(s: &State, prefs: &Value, w: f32) -> El {
    let mut fields = panel();
    for (key, title, hint, placeholder) in [
        (
            "/portPreferences/ui",
            "UI port",
            "The web interface for a local Instance.",
            "8880",
        ),
        (
            "/portPreferences/ssh",
            "SSH port",
            "Used only when the image exposes SSH.",
            "55022",
        ),
    ] {
        let control = form_input(s, prefs, key, title, placeholder).w(116.);
        fields = fields.child(
            row()
                .w_full()
                .center_y()
                .gap(16.)
                .child(
                    col()
                        .w((w - 170.).max(120.))
                        .gap(4.)
                        .child(caption(title))
                        .child(note(hint).wrap()),
                )
                .child(spacer())
                .child(control),
        );
        if title == "UI port" {
            fields = fields.child(line());
        }
    }
    col().w_full().gap(14.)
        .child(label("Starting ports", 17., 600., WHITE))
        .child(note("New local Instances start at these ports. Existing Instances keep their assigned ports.").wrap())
        .child(fields)
}

fn workspace(s: &State, prefs: &Value) -> El {
    let storage = &prefs["storagePreferences"];
    let mode = txt(&storage["mode"]);
    let mut body = panel().child(text_row(
        "Workspace storage",
        select(
            "workspace-mode",
            mode,
            vec![
                ("host_directory".into(), "Host directory".into()),
                ("named_volume".into(), "Named Docker volume".into()),
            ],
            true,
            |s, key| {
                s.ui.settings
                    .preferences
                    .set("/storagePreferences/mode", key)
            },
        ),
    ));
    if mode == "named_volume" {
        body = body
            .child(text_row(
                "Volume prefix",
                form_input(
                    s,
                    prefs,
                    "/storagePreferences/volumePrefix",
                    "Volume prefix",
                    "a0-launcher",
                ),
            ))
            .child(note("Docker manages one named volume per new Instance.").wrap());
    } else {
        let mapping = txt(&storage["hostPathMode"]);
        let exact = mapping == "exact";
        body = body.child(text_row("Folder mapping", select(
            "workspace-path-mode", mapping,
            vec![("per_instance".into(), "Separate folder per Instance".into()), ("exact".into(), "Use this folder directly".into())],
            true, |s, key| s.ui.settings.preferences.set("/storagePreferences/hostPathMode", key)
        )))
        .child(text_row(if exact { "Workspace folder" } else { "Parent folder" },
            form_input(s, prefs, "/storagePreferences/hostRoot", "Workspace folder", "~/agent-zero")))
        .child(if exact {
            label("Confirm this folder when creating each Instance. Agent Zero mounts it at /a0/usr and can change its contents.", 13., 500., AMBER).wrap()
        } else {
            note("Each new Instance gets a separate workspace inside this folder.").wrap()
        });
    }
    col()
        .w_full()
        .gap(14.)
        .child(label("Default location", 17., 600., WHITE))
        .child(note("Changing this preference leaves existing workspaces in place.").wrap())
        .child(body)
}

fn defaults(s: &State, prefs: &Value, w: f32) -> El {
    let config = &prefs["hostAccess"]["defaults"];
    let enabled = config["configured"] == true && config["masterEnabled"] == true;
    let mut host = panel()
        .child(toggle(
            "prefs-host-switch",
            "Allow new local Instances to use this computer",
            enabled,
            true,
            |s, enabled| {
                let draft = &mut s.ui.settings.preferences;
                draft.set("/hostAccess/defaults/configured", enabled);
                draft.set("/hostAccess/defaults/masterEnabled", enabled);
            },
        ))
        .child(
            note("Only while open in Launcher. Remote Instances always require a separate opt-in.")
                .wrap(),
        );
    if enabled {
        let path = txt(&config["folder"]).to_owned();
        let mut actions = row().gap(8.).child(button(
            "prefs-host-choose",
            "Choose folder",
            Style::Normal,
            true,
            move |s| {
                call(
                    s,
                    "chooseHostAccessFolder",
                    json!({"defaultPath":path}),
                    |s, result| match result {
                        Ok(result) if !txt(&result["path"]).is_empty() => {
                            s.ui.settings
                                .preferences
                                .set("/hostAccess/defaults/folder", result["path"].clone());
                        }
                        Ok(_) => {}
                        Err(error) => problem(s, error),
                    },
                );
            },
        ));
        if config["folder"] != "" {
            actions = actions.child(button(
                "prefs-host-clear",
                "Clear",
                Style::Quiet,
                true,
                |s| {
                    s.ui.settings
                        .preferences
                        .set("/hostAccess/defaults/folder", "")
                },
            ));
        }
        host = host
                .child(line())
                .child(access::scopes(s, "prefs-host", &config["scopes"], |s, value| {
                    s.ui.settings.preferences.set("/hostAccess/defaults/scopes", value);
                }))
                .child(line())
                .child(caption("Default local folder for files and commands"))
                .child(note(if config["folder"] == "" { "No fallback folder selected" } else {txt(&config["folder"])}).wrap_anywhere())
                .child(actions)
                .child(note("Used when the Instance has no workspace on this computer. Commands start here and can reach other folders.").wrap());
    }
    col()
        .w_full()
        .gap(14.)
        .child(label("Host access", 17., 600., WHITE))
        .child(host)
        .child(label("Model preferences", 17., 600., WHITE))
        .child(note("Launcher saves these choices on this computer for new Instances.").wrap())
        .child(panel().child(models::controls(
            s,
            "prefs",
            &prefs["instanceDefaults"],
            w - 32.,
            |s, slot, key, value| {
                s.ui.settings
                    .preferences
                    .set(format!("/instanceDefaults/models/{slot}/{key}"), value);
            },
        )))
}

pub(super) fn view(s: &State, tab: &str, w: f32) -> El {
    let prefs = s.ui.settings.preferences.snapshot(&s.ui.data);
    match tab {
        "ports" => ports(s, &prefs, w),
        "workspace" => workspace(s, &prefs),
        _ => defaults(s, &prefs, w),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_merges_edits_across_tabs_with_the_latest_defaults_without_instance_leases() {
        let state = json!({
            "portPreferences":{"ui":8880,"ssh":55022},
            "storagePreferences":{"mode":"host_directory","hostRoot":"~/Démo","hostPathMode":"exact"},
            "instanceDefaults":{"models":{"Main":{"provider":"ollama","model":"updated-elsewhere"}}},
            "hostAccess":{"defaults":{"configured":true,"masterEnabled":true,"folder":"~/projects",
                "scopes":{"files":true, "browser":false},"browserSelection":"chromium:default"},
                "instances":{"local:test":{"masterEnabled":true}}},
            "a0Tag":{"config":{"enabled":true,"instanceKey":"local:test","defaultProfile":"developer"}}
        });
        let mut draft = Draft::default();
        draft.set("/portPreferences/ui", "7777");
        draft.set("/storagePreferences/mode", "named_volume");
        draft.set("/hostAccess/defaults/configured", false);
        draft.set("/hostAccess/defaults/masterEnabled", false);
        draft.set("/instanceDefaults/models/Utility/model", "quick");
        let body = draft.payload(&state).unwrap();
        assert_eq!(body["portPreferences"], json!({"ui":7777,"ssh":55022}));
        assert_eq!(body["storagePreferences"]["hostRoot"], "~/Démo");
        assert_eq!(body["storagePreferences"]["mode"], "named_volume");
        assert_eq!(
            body["instanceDefaults"]["models"]["Main"]["model"],
            "updated-elsewhere"
        );
        assert_eq!(
            body["instanceDefaults"]["models"]["Utility"]["model"],
            "quick"
        );
        assert!(body["hostAccess"].get("instances").is_none());
        assert_eq!(body["hostAccess"]["defaults"]["configured"], false);
        assert_eq!(
            body["hostAccess"]["defaults"]["browserSelection"],
            "chromium:default"
        );
        assert_eq!(body["hostAccess"]["defaults"]["scopes"]["browser"], false);
        assert_eq!(body["a0Tag"]["defaultProfile"], "developer");

        let sent = draft.fields.clone();
        draft.set("/portPreferences/ui", "9090");
        let failed = draft.saved(
            &sent,
            &json!({"saved":{"portPreferences":true,"storagePreferences":false,
            "instanceDefaults":true,"hostAccess":true,"a0Tag":true}}),
        );
        assert_eq!(failed, vec!["Workspace"]);
        assert_eq!(draft.fields.len(), 2);
        assert_eq!(draft.fields["/portPreferences/ui"], "9090");
        assert_eq!(draft.fields["/storagePreferences/mode"], "named_volume");
    }
}
