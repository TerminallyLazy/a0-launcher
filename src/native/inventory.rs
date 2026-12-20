//! Native inventory. The service owns all saved Instance state, credentials,
//! container identities and file selection. Views keep only transient drafts.

use super::*;

mod actions;
mod appearance;
mod art;
mod cards;
mod data;
mod remote;

pub(super) use art::{artwork, emblem, tone};
pub(super) use cards::page;
pub(super) use remote::login_shortcut;

use data::{Instance, Scope, Target};

#[derive(Default)]
pub(crate) struct Model {
    query: String,
    scope: Scope,
    form: Form,
    epoch: u64,
}

#[derive(Default)]
struct Form {
    target: Target,
    saving: bool,
    name: String,
    login: remote::Login,
    connection: remote::Connection,
    appearance: appearance::Appearance,
    categories: Vec<&'static str>,
    logs: actions::Logs,
}

pub(super) fn closed(s: &mut State) {
    let model = &mut s.ui.inventory;
    // Drop unsaved passwords and file choices. Replies to native choosers or
    // log requests from a closed sheet must not overwrite the next draft.
    model.form = Form::default();
    model.epoch = model.epoch.wrapping_add(1);
}

fn begin(s: &mut State, route: &str, title: &str, width: f32, target: Target) {
    show(s, route, title, width);
    closed(s);
    s.ui.inventory.form.target = target;
}

pub(super) fn command(s: &mut State, action: &str, body: Value) {
    match action {
        "inventory.remote" => {
            remote::open(s, None, body["firstRun"] == true);
        }
        "inventory.configure"
        | "inventory.appearance"
        | "inventory.menu"
        | "inventory.credentials"
        | "inventory.logs" => {
            let Some(target) = Target::from_body(&body) else {
                problem(s, "Choose an Instance.");
                return;
            };
            match action {
                "inventory.configure" if target.remote => remote::open(s, Some(target), false),
                "inventory.appearance" => appearance::open(s, target),
                "inventory.menu" => actions::menu(s, target),
                "inventory.credentials" if body.get("tabId").is_some() => {
                    remote::attached_credentials(s, target, &body)
                }
                "inventory.credentials" => remote::credentials(s, target),
                "inventory.logs" if !target.remote => actions::logs(s, target),
                _ => problem(s, "This action is unavailable for this Instance."),
            }
        }
        _ => problem(s, "Unknown Instance action."),
    }
}

// Closing the form invalidates its epoch, including the next credential or
// Host access write in a remote save. Keep the draft until the last reply.
pub(super) fn saving(s: &State) -> bool {
    s.ui.inventory.form.saving
}

pub(super) fn dialog(s: &State, w: f32, h: f32) -> El {
    if saving(s) {
        return note("Saving changes…").role("status");
    }
    match s.ui.modal.as_str() {
        "inventory.remote" | "inventory.configure" => remote::dialog(s, w),
        "inventory.credentials" => remote::credentials_dialog(s, w),
        "inventory.appearance" => appearance::dialog(s, w),
        _ => actions::dialog(s, w, h),
    }
}

fn cancel(s: &State) -> El {
    button(
        "inventory-cancel",
        "Cancel",
        Style::Normal,
        !s.ui.inventory.form.saving,
        layers::back,
    )
}

fn save(s: &mut State, action: &str, body: Value) {
    if s.ui.inventory.form.saving {
        return;
    }
    s.ui.inventory.form.saving = true;
    let epoch = s.ui.inventory.epoch;
    sync::request(s, action, body, move |s, result, applied| {
        let changed_inventory = !applied && result.as_ref().is_ok_and(|v| !v["opId"].is_string());
        if s.ui.inventory.epoch == epoch {
            s.ui.inventory.form.saving = false;
            match result {
                Ok(_) => dismiss(s),
                Err(error) => problem(s, error),
            }
        }
        if changed_inventory {
            refresh(s);
        }
    });
}

fn unavailable(s: &mut State) {
    dismiss(s);
    problem(
        s,
        "That Instance is no longer available. Refresh the list and try again.",
    );
}

pub(super) fn cancel_first_run(s: &mut State) -> bool {
    if s.ui.modal == "inventory.remote"
        && s.ui.inventory.form.connection.first_run
        && runtime::can_choose(s)
    {
        dismiss(s);
        runtime::welcome(s);
        true
    } else {
        false
    }
}

// Run only against the isolated --smoke-test snapshots. Construct the actual
// sheets without triggering any file chooser, credential or Docker operation.
pub(super) fn smoke_check(s: &mut State) -> Result<(), String> {
    for route in [
        "inventory.menu",
        "inventory.appearance",
        "inventory.configure",
        "inventory.credentials",
    ] {
        command(s, route, json!({"kind":"remote","id":"fixture"}));
        let ok = s.ui.modal == route
            && match route {
                "inventory.configure" | "inventory.credentials" => remote::paused_login(s),
                _ => true,
            };
        drop(dialog(s, 450., 620.));
        dismiss(s);
        if !ok {
            return Err(format!("Failed to load {route} for the smoke fixture"));
        }
    }
    command(s, "inventory.remote", json!({}));
    drop(dialog(s, 500., 600.));
    dismiss(s);
    Ok(())
}

pub(super) fn smoke_filters(s: &mut State) -> Result<(), String> {
    for (scope, query, total) in [
        (Scope::Local, "", 4),
        (Scope::Local, "RESEARCH", 1),
        (Scope::Remote, "", 2),
        (Scope::Remote, "workspace", 0),
        (Scope::All, "stage-no-match", 0),
    ] {
        s.ui.inventory.scope = scope;
        s.ui.inventory.query = query.into();
        let len = cards::visible(s).1.len();
        drop(page(s, 864., 610.));
        if len != total {
            cards::clear(s);
            return Err(format!(
                "Instance filtering returned {len} records instead of {total}"
            ));
        }
    }
    cards::clear(s);
    let (counts, shown) = cards::visible(s);
    if counts != [6, 4, 2] || shown.len() != 6 {
        return Err("Instance filter reset failed".into());
    }
    drop(page(s, 864., 610.));
    Ok(())
}
