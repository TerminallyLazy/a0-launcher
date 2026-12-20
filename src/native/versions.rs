//! Native catalog, managed local creation and legacy active-Instance recovery.
//! Only submit explicit intents to the worker. In particular, a catalog refresh,
//! standalone download or unrelated progress event must never start an Instance.
use super::*;

mod catalog;
mod create;
mod legacy;
pub(crate) mod models;

#[cfg(test)]
mod tests;

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Mode {
    #[default]
    Run,
    Create,
    First,
}

#[derive(Default)]
pub(crate) struct Model {
    installed_only: bool,
    expanded: std::collections::BTreeSet<u64>,
    form: create::Form,
    epoch: u64,
    pending: Option<create::Pending>,
    last_ready: String,
    recovery: legacy::Recovery,
    saving_retention: bool,
}

pub(super) fn page(s: &State, w: f32, h: f32) -> El {
    catalog::page(s, w, h)
}

pub(super) fn dialog(s: &State, w: f32, _h: f32) -> El {
    match s.ui.modal.as_str() {
        "versions.switch" => legacy::dialog(s),
        _ => create::dialog(s, w),
    }
}

pub(super) fn command(s: &mut State, action: &str, body: Value) {
    let tag = body.as_str().unwrap_or_else(|| txt(&body["tag"]));
    match action {
        "versions.first" => create::show_form(s, tag, Mode::First),
        "versions.create" => create::show_form(s, tag, Mode::Create),
        "versions.run" => create::show_form(s, tag, Mode::Run),
        "versions.install" => catalog::install(s, tag),
        _ => problem(s, "This Version action is unavailable."),
    }
}

pub(super) fn saving(s: &State) -> bool {
    s.ui.versions.form.saving
}

pub(super) fn close(s: &mut State) {
    let model = &mut s.ui.versions;
    model.form = create::Form::default();
    model.recovery = legacy::Recovery::default();
    // Ignore chooser and settings replies after Cancel or another draft.
    model.epoch = model.epoch.wrapping_add(1);
}

pub(super) fn can_create(s: &State) -> bool {
    !s.ui.busy && s.ui.versions.pending.is_none() && catalog::available(&s.ui.data)
}

pub(super) fn first_choices(s: &State) -> Vec<(String, String)> {
    let options = catalog::choices(&s.ui.data, Mode::First);
    if options.iter().any(|(tag, _)| downloaded(s, tag)) {
        options
            .into_iter()
            .filter(|(tag, _)| tag == "latest" || downloaded(s, tag))
            .collect()
    } else {
        options
    }
}

pub(super) fn downloaded(s: &State, tag: &str) -> bool {
    catalog::find(&s.ui.data, tag).is_some_and(catalog::installed)
}

pub(super) fn progress(s: &mut State, event: &Value) {
    create::progress(s, event);
    if let Some(id) = ready_activation(event, &s.ui.versions.last_ready) {
        s.ui.versions.last_ready = id.to_owned();
        go(s, "sessions");
    }
}

fn ready_activation<'a>(event: &'a Value, previous: &str) -> Option<&'a str> {
    let id = txt(&event["opId"]);
    (event["type"] == "activate"
        && event["status"] == "completed"
        && event["uiReady"] == true
        && !id.is_empty()
        && id != previous)
        .then_some(id)
}

fn runtime_ready(data: &Value) -> bool {
    data["dockerAvailable"] == true || data["runtime"]["state"] == "ready"
}

fn open_setup(s: &mut State) {
    navigate(s, "runtime.open", Value::Null);
}
pub(super) fn smoke_check(s: &State) -> bool {
    create::smoke_check(s)
}
