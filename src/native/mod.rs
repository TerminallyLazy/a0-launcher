//! Native Launcher UI. The only embedded web content belongs to Agent Zero
//! Instances. Every Launcher action travels over the private worker pipe.
use crate::{MAIN, State};
use rune::{
    Color, El, Key, KeyEvent, TextEdit, Tx, col, el, icon, row, spacer, text, tok::TextStyle,
};
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    collections::HashMap,
    time::{Duration, Instant},
};

mod access;
mod inventory;
mod kit;
mod layers;
mod progress;
mod runtime;
mod settings;
mod smoke;
pub(crate) use smoke::report_timeout;
mod sync;
mod tabs;
mod tag;
mod versions;
use kit::*;

type Handler = Box<dyn FnOnce(&mut State, Result<Value, String>)>;
struct Request {
    surface: String,
    reply: Handler,
}
struct Confirmation {
    title: String,
    body: String,
    ok: String,
    danger: bool,
    action: Box<dyn FnOnce(&mut State)>,
}
struct Notice {
    text: String,
    error: bool,
    until: Instant,
}

#[derive(Default)]
pub(crate) struct Ui {
    #[cfg(test)]
    pub(crate) intents: Vec<Value>,
    pub(crate) section: String,
    data: Value,
    inventory_data: Value,
    pub(crate) tabs: Value,
    busy: bool,
    next: u64,
    pending: HashMap<u64, Request>,
    generation: u64,
    snapshot_revision: u64,
    loading: u8,
    initialized: bool,
    next_refresh: Option<Instant>,
    edits: RefCell<HashMap<String, TextEdit>>,
    pub(crate) modal: String,
    modal_title: String,
    modal_width: f32,
    owner: String,
    notice: Option<Notice>,
    confirm: Option<Confirmation>,
    choices: Option<Choices>,
    inventory: inventory::Model,
    settings: settings::Model,
    versions: versions::Model,
    runtime: runtime::Model,
    access: access::Model,
    progress: progress::Model,
    pub(crate) strip: tabs::Model,
    pub(crate) tag: tag::Model,
    smoke: smoke::Model,
}

pub(crate) fn txt(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}
fn list(v: &Value) -> &[Value] {
    v.as_array().map_or(&[], Vec::as_slice)
}

fn message(s: &mut State, text: impl Into<String>) {
    s.ui.notice = Some(Notice {
        text: text.into(),
        error: false,
        until: Instant::now() + Duration::from_secs(5),
    });
}
fn problem(s: &mut State, text: impl Into<String>) {
    s.ui.notice = Some(Notice {
        text: text.into(),
        error: true,
        until: Instant::now() + Duration::from_secs(12),
    });
}
fn ask(
    s: &mut State,
    title: &str,
    body: &str,
    ok: &str,
    danger: bool,
    yes: impl FnOnce(&mut State) + 'static,
) {
    s.ui.confirm = Some(Confirmation {
        title: title.into(),
        body: body.into(),
        ok: ok.into(),
        danger,
        action: Box::new(yes),
    });
}

fn show(s: &mut State, route: &str, title: &str, width: f32) {
    access::reset_disclosure(s);
    s.ui.modal = route.into();
    s.ui.modal_title = title.into();
    s.ui.modal_width = width;
    s.ui.notice = None;
    s.ui.choices = None;
    s.ui.edits.get_mut().clear();
}
fn dismiss(s: &mut State) {
    if s.ui.modal.starts_with("runtime.") {
        runtime::close(s)
    }
    if s.ui.modal.starts_with("inventory.") {
        inventory::closed(s)
    }
    if s.ui.modal.starts_with("versions.") {
        versions::close(s)
    }
    if s.ui.modal.starts_with("settings.") {
        settings::closed(s)
    }
    s.ui.modal.clear();
    s.ui.edits.get_mut().clear();
    s.ui.choices = None;
    s.ui.confirm = None;
    s.ui.owner.clear();
}
fn go(s: &mut State, section: &str) {
    if !matches!(section, "sessions" | "versions" | "advanced" | "settings") {
        return;
    }
    s.ui.section = section.into();
    if s.smoke_pass.is_none() && s.ui.loading == 0 && section != "settings" {
        refresh(s);
    }
}
fn navigate(s: &mut State, action: &str, body: Value) {
    match action.split('.').next().unwrap_or_default() {
        "versions" => versions::command(s, action, body),
        "inventory" => inventory::command(s, action, body),
        "settings" | "advanced" => settings::command(s, action, body),
        "runtime" => runtime::open(s),
        "access" => access::open(s, &body),
        _ => problem(s, "This action is unavailable."),
    }
}

pub(crate) fn active(s: &State) -> &str {
    txt(&s.ui.tabs["activeTabId"])
}
pub(crate) fn busy(s: &State) -> bool {
    s.ui.busy
}
// A detached access or appearance form owns the single draft until closed.
// Don't let a Launcher action replace it or send its answer from the wrong window.
fn detached_form(s: &State, key: &str) -> bool {
    key == MAIN && active(s).is_empty() && !s.ui.owner.is_empty() && !s.ui.modal.is_empty()
}
pub(crate) fn blocking(s: &State, key: &str) -> bool {
    if key.starts_with("tag-") {
        return false;
    }
    if (key == MAIN && progress::visible(s)) || detached_form(s, key) {
        return true;
    }
    let shown = !s.ui.modal.is_empty() || s.ui.choices.is_some() || s.ui.confirm.is_some();
    shown
        && (if s.ui.owner.is_empty() {
            key == MAIN
        } else {
            s.ui.owner == key
        })
}
pub(crate) fn can_create(s: &State) -> bool {
    versions::can_create(s)
}
pub(crate) fn data(s: &State) -> &Value {
    &s.ui.data
}
pub(crate) fn dirty(s: &State) -> bool {
    settings::dirty(s)
}
pub(crate) fn toolbar(s: &mut State, action: &str) {
    if s.root.is_none()
        || s.closing
        || (s.ui.data["stateLoaded"] != true && action != "refresh")
        || blocking(s, MAIN)
        || !active(s).is_empty()
        || s.splash.update["state"] == "installing"
    {
        return;
    }
    if s.ui.section != "sessions" && matches!(action, "runtime" | "create" | "connect") {
        return;
    }
    match action {
        "sessions" | "versions" | "advanced" | "settings" => go(s, action),
        "docs" | "support" | "apiDashboard" => fire(s, "openResourceLink", json!({"id":action})),
        "runtime" => runtime::open(s),
        "create" if can_create(s) => navigate(s, "versions.create", Value::Null),
        "connect" if !s.ui.busy => navigate(
            s,
            "inventory.remote",
            json!({"firstRun":s.ui.data["onboarding"]=="new"}),
        ),
        "refresh" if s.ui.loading == 0 => reload(s, true),
        "check" | "download" | "install" => {
            let state = txt(&s.splash.update["state"]);
            if !matches!(
                (action, state),
                ("check", "error" | "up-to-date" | "no-release")
                    | ("download", "update-available")
                    | ("install", "downloaded")
            ) {
                return;
            }
            if action == "install" && dirty(s) {
                return problem(s, "Save your project before installing the update.");
            }
            raw(
                s,
                &format!("{action}-launcher-update"),
                Value::Null,
                update_feedback,
            );
        }
        _ => {}
    }
}

// Only manual actions show a notice. Automatic startup status stays in the
// rail and Diagnostics. A successful IPC reply can still report a failure.
fn update_feedback(s: &mut State, result: Result<Value, String>) {
    match result {
        Err(e) => problem(s, e),
        Ok(v) if v["status"] == "busy" => problem(s, "An update is already in progress."),
        Ok(v) if v["ok"] == false => problem(
            s,
            v["message"]
                .as_str()
                .unwrap_or("The update is no longer available."),
        ),
        Ok(v)
            if matches!(
                txt(&v["state"]),
                "up-to-date" | "no-release" | "update-available"
            ) =>
        {
            message(s, txt(&v["message"]));
        }
        _ => {}
    }
}

// Route by both nonce and source. A reply from an old detached header may
// finish after close and must never complete a different window's callback.
fn send(
    s: &mut State,
    owner: &str,
    action: &str,
    body: Value,
    reply: impl FnOnce(&mut State, Result<Value, String>) + 'static,
) {
    #[cfg(test)]
    if s.worker.is_none()
        && action.starts_with("docker-manager:")
        && (action.ends_with("InstanceTab")
            || action.ends_with("InstanceTabs")
            || action.ends_with("InstanceTabBounds")
            || action.ends_with("ContentVisible")
            || action.ends_with("InstanceHome"))
    {
        s.ui.intents
            .push(json!({"surface":owner,"action":action,"payload":body}));
    }
    if s.closing || s.ui.pending.len() >= 512 || s.worker.is_none() {
        reply(
            s,
            Err("The Launcher service is not available. Try again shortly.".into()),
        );
        return;
    }
    s.ui.next = (s.ui.next.wrapping_add(1)) & ((1 << 52) - 1);
    let id = s.ui.next;
    s.ui.pending.insert(
        id,
        Request {
            surface: owner.into(),
            reply: Box::new(reply),
        },
    );
    s.pipe()
        .send(json!({"type":"invoke","surface":owner,"id":id,"action":action,"payload":body}));
}

fn raw(
    s: &mut State,
    action: &str,
    body: Value,
    reply: impl FnOnce(&mut State, Result<Value, String>) + 'static,
) {
    send(s, MAIN, action, body, reply)
}
fn call_value(
    s: &mut State,
    action: &str,
    body: Value,
    reply: impl FnOnce(&mut State, Result<Value, String>) + 'static,
) {
    let owner = if !s.ui.owner.is_empty()
        && matches!(
            action,
            "setInstanceHostAccess"
                | "chooseHostAccessFolder"
                | "retryHostGateway"
                | "hostGatewayCommand"
                | "chooseInstanceIcon"
                | "setLocalInstanceAppearance"
                | "setRemoteInstanceAppearance"
        ) {
        s.ui.owner.clone()
    } else {
        MAIN.into()
    };
    send(s, &owner, &format!("docker-manager:{action}"), body, reply)
}
fn resolved(v: Value) -> Result<Value, String> {
    if v["code"].is_string() && v["message"].is_string() {
        Err(txt(&v["message"]).to_owned())
    } else {
        Ok(v)
    }
}
fn call(
    s: &mut State,
    action: &str,
    body: Value,
    reply: impl FnOnce(&mut State, Result<Value, String>) + 'static,
) {
    sync::request(s, action, body, move |s, r, _| reply(s, r))
}
fn fire(s: &mut State, action: &str, body: Value) {
    let update = !matches!(
        action,
        "openInstanceUi"
            | "openResourceLink"
            | "openLocalInstanceStorageFolder"
            | "openCliTerminal"
            | "openDockerLoginTerminal"
            | "openRemoteInstance"
            | "openContainerUi"
            | "selectInstanceTab"
            | "selectInstanceHome"
            | "reorderInstanceTabs"
            | "reloadInstanceTab"
            | "closeInstanceTab"
            | "detachInstanceTab"
            | "setInstanceTabBounds"
            | "cancel"
    );
    sync::request(s, action, body, move |s, r, applied| match r {
        Err(e) => problem(s, e),
        Ok(v) if update && !applied && !v["opId"].is_string() => refresh(s),
        _ => {}
    });
}

pub(crate) fn receive(s: &mut State, msg: &Value) -> bool {
    let surface = txt(&msg["surface"]);
    let value = &msg["payload"];
    let topic = txt(&msg["action"]);
    if msg["type"] == "reply" {
        let Some(id) = msg["id"].as_u64() else {
            return false;
        };
        if s.ui.pending.get(&id).is_none_or(|r| r.surface != surface) {
            return false;
        }
        if let Some(req) = s.ui.pending.remove(&id) {
            let r = if let Some(e) = msg["error"].as_str() {
                Err(e.to_owned())
            } else {
                Ok(value.clone())
            };
            (req.reply)(s, r);
        }
        return true;
    }
    if surface != MAIN {
        return false;
    }
    settings::event(s, topic, value);
    match topic {
        "docker-manager:state" => apply_data(s, value.clone()),
        "docker-manager:instanceTabs" => tabs::snapshot(s, value),
        "docker-manager:progress" => {
            progress::receive(s, value);
            versions::progress(s, value);
            runtime::progress(s, value);
        }
        "launcher-update-status" | "launcher-update-available" => s.splash.update = value.clone(),
        _ => return false,
    }
    true
}

fn apply_data(s: &mut State, mut data: Value) {
    if !data.is_object() {
        return;
    }
    let inv = &s.ui.inventory_data;
    for key in [
        "environment",
        "runtimeDiagnostics",
        "images",
        "volumes",
        "dockerAvailable",
        "runtime",
    ] {
        if data[key].is_null() && !inv[key].is_null() {
            data[key] = inv[key].clone();
        }
    }
    data["stateLoaded"] = true.into();
    data["loading"] = json!(s.ui.loading != 0);
    if s.ui.data["onboarding"] == "complete"
        || (s.ui.data["onboarding"] == "local" && data["onboarding"] == "new")
    {
        data["onboarding"] = s.ui.data["onboarding"].clone();
    }
    if data["runtime"]["state"] == "ready" {
        data["dockerAvailable"] = true.into();
    }
    progress::failures(s, &data);
    s.ui.data = data;
    s.ui.snapshot_revision = s.ui.snapshot_revision.wrapping_add(1);
    runtime::changed(s);
}
fn complete_refresh(s: &mut State) {
    s.ui.loading = s.ui.loading.saturating_sub(1);
    s.ui.data["loading"] = json!(s.ui.loading != 0);
    if s.ui.loading == 0 {
        // Either snapshot carries onboarding and Host access defaults. Finishing
        // two failed requests must not expose a blank profile for editing.
        if s.ui.inventory_data.is_object() {
            s.ui.data["stateLoaded"] = true.into();
        }
        runtime::changed(s);
    }
}
fn refresh(s: &mut State) {
    reload(s, false)
}
fn reload(s: &mut State, force: bool) {
    let epoch = s.ui.generation.wrapping_add(1);
    s.ui.generation = epoch;
    let revision = s.ui.snapshot_revision;
    let started_at = chrono::Utc::now().timestamp_millis();
    if force {
        s.ui.next_refresh = None;
    }
    s.ui.loading = 2;
    s.ui.data["loading"] = true.into();
    s.ui.data["error"] = Value::Null;
    call(s, "getInventory", Value::Null, move |s, result| {
        if epoch != s.ui.generation {
            return;
        }
        match result {
            Ok(v) if v.is_object() => {
                for key in [
                    "environment",
                    "runtimeDiagnostics",
                    "dockerAvailable",
                    "images",
                    "volumes",
                    "runtime",
                ] {
                    // A newer published snapshot can already reflect a runtime
                    // selection. Keep its runtime while filling in local diagnostics.
                    if key == "runtime"
                        && revision != s.ui.snapshot_revision
                        && s.ui.data[key].is_object()
                    {
                        continue;
                    }
                    if !v[key].is_null() {
                        s.ui.data[key] = v[key].clone()
                    }
                }
                for key in [
                    "onboarding",
                    "containers",
                    "remoteInstances",
                    "backgroundOperations",
                    "hostAccess",
                    "a0Tag",
                ] {
                    if s.ui.data[key].is_null() {
                        s.ui.data[key] = v[key].clone()
                    }
                }
                s.ui.inventory_data = v;
            }
            Err(e) => {
                s.ui.data["error"] = e.clone().into();
                problem(s, e);
            }
            _ => {}
        }
        complete_refresh(s);
    });
    call(
        s,
        "refresh",
        json!({"forceRefresh":force}),
        move |s, result| {
            if epoch != s.ui.generation {
                return;
            }
            match result {
                // Normal worker refreshes publish before they reply. A delayed
                // reply must not roll back newer profile edits or progress events.
                Ok(v) if revision == s.ui.snapshot_revision => apply_data(s, v),
                Ok(_) => {}
                Err(e) => {
                    s.ui.data["error"] = e.clone().into();
                    problem(s, e);
                }
            }
            complete_refresh(s);
            // Query the network in the background after the cached, offline-capable
            // view is already usable. The worker handles rate limits and staleness.
            if !s.ui.initialized {
                s.ui.initialized = true;
                if !force && s.smoke_pass.is_none() && sync::stale(&s.ui.data, started_at) {
                    s.ui.next_refresh = Some(Instant::now() + Duration::from_millis(500));
                }
            }
        },
    );
}

pub(crate) fn start(s: &mut State) {
    s.ui.section = "sessions".into();
    s.ui.data = json!({"loading":true});
    s.pipe().event("document.ready", json!({"surface":MAIN}));
    call(
        s,
        "getInstanceTabs",
        Value::Null,
        |s, result| match result {
            Ok(v) => tabs::snapshot(s, &v),
            Err(e) => problem(s, e),
        },
    );
    raw(s, "get-launcher-update-status", Value::Null, |s, result| {
        if let Ok(v) = result
            && v.is_object()
        {
            s.splash.update = v;
        }
    });
    refresh(s);
}
pub(crate) fn removed(s: &mut State, key: &str) {
    // A reattachment reply arrives after the detached window has retired.
    s.ui.strip.hidden.remove(key);
    s.ui.strip.collapsed_headers.remove(key);
    if s.ui.owner == key {
        dismiss(s)
    }
    if key.starts_with("tag-") {
        tag::closed(s, key)
    }
}
pub(crate) fn on_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if s.root.is_none() || s.closing {
        return false;
    }
    let window = tx.window_key().unwrap_or(MAIN);
    let key = if window == MAIN {
        MAIN
    } else if let Some(key) = s.document_key(window) {
        key
    } else {
        return false;
    };
    if key.starts_with("tag-") {
        return tag::on_key(s, ev, tx);
    }
    if s.splash.update["state"] == "installing" {
        return true;
    }
    if detached_form(s, key) {
        if ev.key == Key::Enter {
            s.focus(&s.ui.owner)
        }
        return true;
    }
    if blocking(s, key) {
        if ev.key == Key::Escape {
            layers::back(s);
            return true;
        }
        return false;
    }
    let owner = key.to_owned();
    if owner == MAIN
        && s.ui.data["stateLoaded"] == true
        && active(s).is_empty()
        && settings::on_key(s, ev, tx)
    {
        return true;
    }
    tabs::on_key(s, &owner, ev)
}

pub(crate) fn poll(s: &mut State, tx: &mut Tx) -> bool {
    if s.root.is_none() || s.closing {
        return false;
    }
    let mut changed = false;
    let now = Instant::now();
    if tx.window_key() == Some(MAIN) {
        if s.ui.next_refresh.is_some_and(|t| now >= t) {
            if s.ui.loading == 0 && !s.ui.busy {
                s.ui.next_refresh = None;
                // The worker publishes a fresh snapshot. Leave the offline
                // dashboard usable and avoid a duplicate local inventory.
                call(s, "refresh", json!({"forceRefresh":true}), |_, _| {});
            } else {
                s.ui.next_refresh = Some(now + Duration::from_millis(500));
            }
        }
        if let Some(n) = &s.ui.notice {
            if now >= n.until {
                s.ui.notice = None;
                changed = true;
            } else {
                tx.wake_after(n.until - now);
            }
        }
        changed |= progress::poll(s, tx);
        changed |= access::poll(s);
        changed |= tabs::poll(s, tx);
        if s.smoke_pass.is_some() {
            changed |= smoke::poll(s, tx);
        }
    }
    changed |= tag::poll(s, tx);
    if let Some(t) = s.ui.next_refresh {
        tx.wake_after(t.saturating_duration_since(now));
    }
    changed
}

pub(crate) fn page(s: &State, w: f32, h: f32) -> El {
    if s.ui.data["stateLoaded"] != true {
        if s.ui.loading == 0 && !txt(&s.ui.data["error"]).is_empty() {
            return col()
                .size(w, h)
                .center()
                .gap(14.)
                .child(subheading("Couldn’t load Instances"))
                .child(button(
                    "retry-inventory",
                    "Try again",
                    Style::Primary,
                    true,
                    |s| toolbar(s, "refresh"),
                ));
        }
        return col()
            .size(w, h)
            .center()
            .child(note("Loading Instances…").w(160.));
    }
    match s.ui.section.as_str() {
        "settings" | "advanced" => settings::page(s, w, h),
        "versions" => versions::page(s, w, h),
        _ => inventory::page(s, w, h),
    }
}
pub(crate) use layers::overlay;
pub(crate) use tabs::{dragging, feedback, layout, loading_first_page, strip, strip_height};
pub(crate) use tag::{render as render_tag, view as tag_view};
