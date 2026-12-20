//! Native preferences and developer tools. Only the private service may
//! resolve a project token or operate on the selected Docker runtime.
use super::*;
use rune::{Key, KeyEvent};

mod developer;
mod diagnostics;
mod preferences;
mod quick;
mod syntax;
mod tag;

#[derive(Default)]
pub(crate) struct Model {
    preferences: preferences::Draft,
    tag: tag::Profiles,
    project: developer::Project,
    quick: quick::QuickRun,
    updates: diagnostics::Updates,
    removing: bool,
    settings_tab: usize,
    advanced_tab: usize,
}

const SETTINGS: &[(&str, &str)] = &[
    ("ports", "Ports"),
    ("workspace", "Workspace"),
    ("defaults", "Instance defaults"),
    ("tag", "A0 Tag"),
];
const ADVANCED: &[(&str, &str)] = &[
    ("developer", "Developer"),
    ("diagnostics", "Diagnostics"),
    ("storage", "Storage volumes"),
];

fn tabs(s: &State) -> (&'static [(&'static str, &'static str)], usize) {
    if s.ui.section == "advanced" {
        (ADVANCED, s.ui.settings.advanced_tab)
    } else {
        (SETTINGS, s.ui.settings.settings_tab)
    }
}

fn switch(s: &mut State, index: usize) {
    if s.ui.section == "advanced" {
        s.ui.settings.advanced_tab = index;
    } else {
        s.ui.settings.settings_tab = index;
        if SETTINGS[index].0 == "tag" {
            tag::load(s, false);
        }
    }
}

pub(super) fn command(s: &mut State, action: &str, _: Value) {
    let name = action.split_once('.').map_or(action, |(_, name)| name);
    for (section, choices) in [("settings", SETTINGS), ("advanced", ADVANCED)] {
        if let Some(index) = choices.iter().position(|(id, _)| *id == name) {
            go(s, section);
            switch(s, index);
            return;
        }
    }
    problem(s, "This settings page is unavailable.");
}

pub(super) fn event(s: &mut State, topic: &str, payload: &Value) {
    if topic == "docker-manager:progress" && payload["type"] == "developer_project" {
        s.ui.settings.project.progress(payload);
    }
}

pub(super) fn dirty(s: &State) -> bool {
    s.ui.settings.project.dirty()
}

pub(super) fn on_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if !matches!(s.ui.section.as_str(), "settings" | "advanced") {
        return false;
    }
    let (choices, current) = tabs(s);
    match ev.key {
        Key::Command('f') if s.ui.section == "advanced" && current == 0 => {
            developer::find(s, tx, ev.mods.alt)
        }
        Key::Escape
            if s.ui.section == "advanced" && current == 0 && s.ui.settings.project.finding =>
        {
            s.ui.settings.project.close_search();
            true
        }
        Key::Command('s') if s.ui.section == "advanced" && current == 0 => {
            developer::save_active(s);
            true
        }
        Key::Left | Key::Right => {
            let Some(index) = choices
                .iter()
                .position(|(id, _)| tx.focused() == Some(&format!("prefs-tab-{id}")))
            else {
                return false;
            };
            let count = choices.len();
            let step = if ev.key == Key::Right { 1 } else { count - 1 };
            let next = (index + step) % count;
            switch(s, next);
            tx.focus(format!("prefs-tab-{}", choices[next].0), true);
            true
        }
        _ => false,
    }
}

fn line() -> El {
    el().w_full().h(1.).fill(Color::srgb(LINE))
}

fn caption(name: &str) -> El {
    label(name, 13., 600., WHITE)
}

fn text_row(title: &str, control: El) -> El {
    col().w_full().gap(7.).child(caption(title)).child(control)
}

fn header(s: &State, w: f32, padding: f32) -> El {
    let mut row = row().w_full().h(80.).px(padding).center_y().gap(10.);
    if s.ui.section == "advanced" {
        row = row.child(heading("Advanced"));
        let running = list(&s.ui.data["containers"])
            .iter()
            .filter(|item| item["state"] == "running")
            .count();
        let images = list(&s.ui.data["images"]).len();
        row.child(spacer()).child(label(
            format!(
                "{running} running   ·   {images} image{}",
                if images == 1 { "" } else { "s" }
            ),
            13.,
            430.,
            GRAY,
        ))
    } else {
        let draft = &s.ui.settings.preferences;
        row = row.child(heading("Settings")).child(spacer());
        if draft.changed() {
            if w > 680. {
                row = row.child(label("Unsaved changes", 13., 430., GRAY));
            }
            row = row.child(button(
                "prefs-reset",
                "Discard",
                Style::Quiet,
                !draft.saving,
                preferences::discard,
            ));
        }
        row.child(button(
            "prefs-save",
            if draft.saving {
                "Saving…"
            } else {
                "Save settings"
            },
            Style::Primary,
            !s.ui.busy && !draft.saving && s.ui.data["portPreferences"].is_object(),
            preferences::save,
        ))
    }
}

pub(super) fn page(s: &State, w: f32, h: f32) -> El {
    let (items, active) = tabs(s);
    let padding = if w < 762. { 16. } else { 24. };
    let width = (w - 2. * padding).max(1.);
    let compact = width < 464.;
    let mut tab_list = row()
        .role("tablist")
        .label(if s.ui.section == "advanced" {
            "Advanced"
        } else {
            "Settings"
        })
        .px(padding)
        .w_full()
        .h(38.)
        .gap(if compact { 3. } else { 6. })
        .center_y();
    for (index, &(id, title)) in items.iter().enumerate() {
        let shown = match (compact, id) {
            (true, "defaults") => "Defaults",
            (true, "storage") => "Volumes",
            _ => title,
        };
        let style = if index == active {
            Style::Selected
        } else {
            Style::Quiet
        };
        tab_list = tab_list.child(
            button(format!("prefs-tab-{id}"), shown, style, true, move |s| {
                switch(s, index)
            })
            .px(if compact { 6. } else { 12. })
            .role("tab")
            .label(title)
            .a11y_selected(index == active),
        );
    }
    let tab = items[active].0;
    let height = (h - 118.).max(1.);
    let inner = match tab {
        "developer" => developer::view(s, width, height),
        "diagnostics" => diagnostics::report(s, width),
        "storage" => diagnostics::volumes(s, width),
        "tag" => tag::view(s, width),
        _ => preferences::view(s, tab, width),
    };
    let content = col()
        .role("tabpanel")
        .label(items[active].1)
        .w_full()
        .px(padding)
        .py(18.)
        .child(inner);
    col()
        .size(w, h)
        .child(header(s, w, padding))
        .child(tab_list)
        .child(scroll(format!("prefs-panel-{tab}"), content, w, height))
}

pub(super) fn dialog(s: &State, _: f32, _: f32) -> El {
    developer::new_file_menu(s)
}

pub(super) fn closed(_: &mut State) {
    // The new-file menu is stateless. Cancelling it leaves the project open.
}
