//! Native onboarding and runtime recovery. A snapshot can show the setup
//! sheet, but only an explicit user action can select or provision a runtime.
use super::*;
use flow::{Stage, automatic, endpoints, has_instances, ready, selected, stage};

mod flow;
mod view;

#[derive(Default)]
pub(crate) struct Model {
    requested: bool,
    choosing: bool,
    handed_off: bool,
    expanded: bool,
    pending: bool,
    epoch: u64,
    progress: Value,
    endpoint: String,
    tag: String,
}

impl Model {
    fn running(&self) -> bool {
        self.progress["status"] == "running"
    }

    fn first(&self, data: &Value) -> bool {
        !self.requested && data["onboarding"] == "local" && !has_instances(data)
    }
}

pub(super) fn dismissible(s: &State) -> bool {
    let model = &s.ui.runtime;
    model.requested && !model.running() && !model.pending
}

pub(super) fn close(s: &mut State) {
    let m = &mut s.ui.runtime;
    *m = Model {
        epoch: m.epoch.wrapping_add(1),
        handed_off: m.handed_off,
        ..Model::default()
    };
}

fn present(s: &mut State) {
    let title = flow::title(&s.ui.data, &s.ui.runtime).to_owned();
    if s.ui.modal == "runtime.setup" {
        // Preserve expansion, keyboard focus and picker state while provisioning.
        s.ui.modal_title = title;
    } else {
        s.ui.runtime.expanded = true;
        show(s, "runtime.setup", &title, 568.);
    }
}

pub(super) fn changed(s: &mut State) {
    let shown = s.ui.modal == "runtime.setup";
    if (!s.ui.modal.is_empty() && !shown) || !s.ui.owner.is_empty() || !active(s).is_empty() {
        return;
    }
    let m = &s.ui.runtime;
    if m.requested || automatic(&s.ui.data, m.handed_off) || (shown && (m.pending || m.running())) {
        present(s);
    } else if shown {
        dismiss(s);
    }
}

pub(super) fn open(s: &mut State) {
    s.ui.runtime.requested = s.ui.data["onboarding"] != "new" || has_instances(&s.ui.data);
    present(s);
}

pub(super) fn can_choose(s: &State) -> bool {
    let model = &s.ui.runtime;
    !model.running() && !model.pending && !model.requested && automatic(&s.ui.data, false)
}

// Back revisits the original choice without resetting the persisted local intent.
pub(super) fn welcome(s: &mut State) {
    if can_choose(s) {
        s.ui.runtime.choosing = true;
        s.ui.notice = None;
        present(s);
    }
}

fn back(s: &mut State) {
    if !can_choose(s) || !s.ui.runtime.first(&s.ui.data) {
        return;
    }
    if s.ui.data["runtime"]["platform"] != "win32" || s.smoke_pass.is_some() {
        return welcome(s);
    }
    // A restart may already be scheduled, even after reopening Launcher.
    // Wait for the worker to revoke it before offering the remote path.
    s.ui.runtime.pending = true;
    let epoch = s.ui.runtime.epoch;
    call(s, "deferRuntimeSetup", json!({}), move |s, result| {
        if s.ui.runtime.epoch != epoch {
            return;
        }
        s.ui.runtime.pending = false;
        match result {
            Ok(v) if v["deferred"] == true => welcome(s),
            Ok(_) => problem(s, "Could not pause Runtime Setup. Try Back again."),
            Err(e) => problem(s, e),
        }
    });
}

pub(super) fn progress(s: &mut State, event: &Value) {
    if event["type"] != "runtime_setup" {
        return;
    }
    let model = &mut s.ui.runtime;
    if model.running() && model.progress["opId"] != event["opId"] && event["status"] != "running" {
        return;
    }
    model.progress = event.clone();
    if model.running() {
        model.choosing = false;
    } else {
        model.endpoint.clear();
    }
    changed(s);
}

fn choose_local(s: &mut State) {
    if s.ui.runtime.pending || stage(&s.ui.data, &s.ui.runtime) != Stage::Welcome {
        return;
    }
    if s.ui.runtime.first(&s.ui.data) {
        s.ui.runtime.choosing = false;
        s.ui.runtime.expanded = true;
        changed(s);
        return;
    }
    s.ui.runtime.pending = true;
    let epoch = s.ui.runtime.epoch;
    call(s, "beginLocalSetup", json!({}), move |s, result| {
        if s.ui.runtime.epoch != epoch {
            return;
        }
        s.ui.runtime.pending = false;
        match result {
            Err(e) => problem(s, e),
            Ok(v) if v["onboarding"] == "local" || v["onboarding"] == "complete" => {
                if s.ui.data["onboarding"] != "complete" {
                    s.ui.data["onboarding"] = v["onboarding"].clone();
                }
                s.ui.runtime.expanded = true;
                s.ui.runtime.choosing = false;
                s.ui.runtime.handed_off = false;
                changed(s);
            }
            _ => problem(
                s,
                "Launcher could not save the local setup choice. Try again.",
            ),
        }
    });
}

fn choose_remote(s: &mut State) {
    if s.ui.runtime.pending || stage(&s.ui.data, &s.ui.runtime) != Stage::Welcome {
        return;
    }
    dismiss(s);
    navigate(s, "inventory.remote", json!({"firstRun":true}));
}

fn check_runtime(s: &mut State) {
    if s.ui.runtime.pending || s.ui.runtime.running() || s.ui.loading != 0 {
        return;
    }
    s.ui.runtime.progress = Value::Null;
    s.ui.runtime.endpoint.clear();
    s.ui.notice = None;
    reload(s, true);
    changed(s);
}

fn provision(s: &mut State, reviewed: &Value) {
    if s.ui.busy
        || s.ui.loading != 0
        || s.ui.runtime.pending
        || s.ui.runtime.running()
        || s.ui.runtime.progress["status"] == "completed"
        || stage(&s.ui.data, &s.ui.runtime) != Stage::Setup
        || flow::provision_label(&s.ui.data["runtime"]).is_none()
    {
        return;
    }
    if *reviewed != crate::service::runtime_target(&s.ui.data["runtime"]) {
        return problem(s, "Runtime Setup changed. Review it before continuing.");
    }
    s.ui.runtime.pending = true;
    s.ui.runtime.progress = Value::Null;
    s.ui.notice = None;
    let epoch = s.ui.runtime.epoch;
    call(s, "provisionRuntime", reviewed.clone(), move |s, result| {
        if s.ui.runtime.epoch != epoch {
            return;
        }
        s.ui.runtime.pending = false;
        match result {
            Err(e) => problem(s, e),
            Ok(v) if !v["opId"].is_string() => {
                problem(s, "Runtime Setup did not start. Refresh and try again.")
            }
            Ok(_) => {}
        }
        changed(s);
    });
}

fn chosen_tag(s: &State, options: &[(String, String)]) -> String {
    let tag = &s.ui.runtime.tag;
    options
        .iter()
        .find(|(value, _)| value == tag)
        .or_else(|| {
            options
                .iter()
                .find(|(value, _)| versions::downloaded(s, value))
        })
        .or_else(|| options.first())
        .map(|(value, _)| value.clone())
        .unwrap_or_default()
}

fn handoff(s: &mut State, tag: &str) {
    if !ready(&s.ui.data) || s.ui.runtime.running() {
        return;
    }
    let first = s.ui.runtime.first(&s.ui.data);
    if first && !versions::first_choices(s).iter().any(|(v, _)| v == tag) {
        s.ui.runtime.tag.clear();
        return problem(
            s,
            "The selected runtime has different Versions. Choose one to continue.",
        );
    }
    s.ui.runtime.handed_off = true;
    dismiss(s);
    if first {
        navigate(s, "versions.first", json!({"tag":tag}));
    } else {
        refresh(s);
    }
}

fn advance(s: &mut State) {
    let model = &s.ui.runtime;
    if model.pending || s.ui.busy || stage(&s.ui.data, model) != Stage::Ready {
        return;
    }
    let tag = chosen_tag(s, &versions::first_choices(s));
    let options = endpoints(&s.ui.data);
    let Some(endpoint) = selected(&options, &model.endpoint) else {
        return handoff(s, &tag);
    };
    let epoch = model.epoch;
    s.ui.runtime.pending = true;
    s.ui.notice = None;
    // Send only the verified candidate ID. The worker rediscovers it, saves a
    // reachable endpoint, or starts Desktop and publishes runtime progress.
    call(
        s,
        "selectRuntimeEndpoint",
        json!({"id":endpoint.id}),
        move |s, result| {
            if s.ui.runtime.epoch != epoch {
                return;
            }
            s.ui.runtime.pending = false;
            match result {
                Err(e) => problem(s, e),
                Ok(value) if value["opId"].is_string() => changed(s),
                Ok(_) => handoff(s, &tag),
            }
        },
    );
}

pub(super) fn dialog(s: &State, w: f32, _h: f32) -> El {
    match stage(&s.ui.data, &s.ui.runtime) {
        Stage::Welcome => view::welcome(s, w),
        Stage::Ready => view::success(s),
        Stage::Setup => view::setup(s, w),
    }
}

#[cfg(test)]
mod tests;
