//! Host permissions and gateway controls. A dialog is bound to the Instance
//! identity and, if present, to the tab which opened it. The service still
//! checks the owner, current grant and live gateway lease for every operation.
use super::*;

mod diagnostics;
use crate::service::normalize_host_access_instance;

#[derive(Default)]
pub(crate) struct Model {
    epoch: u64,
    target: Target,
    enabled: bool,
    folder: String,
    folder_locked: bool,
    scopes: Value,
    browser: String,
    details: bool,
    waiting: &'static str,
    browser_attempted: bool,
    permissions: String,
    setup_pending: Option<String>,
}

#[derive(Default)]
struct Target {
    kind: String,
    id: String,
    tab_id: String,
    title: String,
    address: String,
}

fn first<'a>(row: &'a Value, keys: &[&str]) -> &'a str {
    keys.iter()
        .map(|&key| txt(&row[key]).trim())
        .find(|v| !v.is_empty())
        .unwrap_or_default()
}

impl Target {
    fn row<'a>(&self, data: &'a Value) -> Option<&'a Value> {
        let (collection, key) = if self.kind == "remote" {
            ("remoteInstances", "id")
        } else {
            ("containers", "containerId")
        };
        list(&data[collection])
            .iter()
            .find(|item| item[key] == self.id)
    }

    fn matches(&self, tab: &Value) -> bool {
        let field = if self.kind == "remote" {
            "instanceId"
        } else {
            "containerId"
        };
        tab["kind"] == self.kind
            && tab[field] == self.id
            && (self.tab_id.is_empty() || tab["id"] == self.tab_id)
    }

    fn resolve(body: &Value, data: &Value, tabs: &Value) -> Option<Self> {
        let kind = txt(&body["kind"]);
        let id = match kind {
            "remote" => first(body, &["instanceId", "id"]),
            "local" => first(body, &["containerId", "id"]),
            _ => return None,
        };
        if id.is_empty() {
            return None;
        }
        let mut target = Self {
            kind: kind.to_owned(),
            id: id.to_owned(),
            tab_id: txt(&body["tabId"]).to_owned(),
            title: txt(&body["title"]).to_owned(),
            address: String::new(),
        };
        let row = target.row(data);
        let tab = list(&tabs["tabs"]).iter().find(|t| target.matches(t));
        if tab.is_none() && (row.is_none() || !target.tab_id.is_empty()) {
            return None;
        }
        if let Some(tab) = tab {
            target.tab_id = txt(&tab["id"]).to_owned();
            target.title = txt(&tab["title"]).to_owned();
        }
        if let Some(row) = row {
            if kind == "remote" {
                target.address = txt(&row["url"]).to_owned();
            }
            if target.title.is_empty() {
                target.title = first(row, &["instanceName", "containerName", "name"]).to_owned();
            }
        }
        Some(target)
    }

    fn runtime<'a>(&self, tabs: &'a Value) -> &'a Value {
        list(&tabs["tabs"])
            .iter()
            .find(|tab| self.matches(tab))
            .map_or(&Value::Null, |tab| &tab["hostAccess"])
    }

    fn current(&self, s: &State) -> bool {
        let row = self.row(&s.ui.data);
        if !self.address.is_empty() && row.is_none_or(|v| v["url"] != self.address) {
            return false;
        }
        if self.tab_id.is_empty() {
            return row.is_some();
        }
        list(&s.ui.tabs["tabs"]).iter().any(|tab| self.matches(tab))
    }

    fn key(&self) -> String {
        format!("{}:{}", self.kind, self.id)
    }
}

impl Model {
    fn load(target: Target, data: &Value, tabs: &Value) -> Self {
        let settings = &data["hostAccess"];
        let defaults = &settings["defaults"];
        let saved = &settings["instances"][target.key()];
        let live = target.runtime(tabs);
        let runtime_config = &live["config"];
        let source = if saved.is_object() {
            saved
        } else {
            runtime_config
        };
        let current = normalize_host_access_instance(source, &target.kind, defaults);
        let locked =
            runtime_config["folderSource"] == "instance_workspace" && target.kind == "local";
        let folder = if locked {
            txt(&runtime_config["folder"])
        } else if !txt(&current["folder"]).is_empty() {
            txt(&current["folder"])
        } else {
            txt(&defaults["folder"])
        };
        let mut scopes = current["scopes"].clone();
        if source["scopes"]["computer_use"] != true {
            scopes["computer_use"] = false.into();
        }
        let enabled = current["configured"] == true && current["masterEnabled"] == true;
        Self {
            enabled,
            folder: folder.to_owned(),
            folder_locked: locked,
            scopes,
            browser: txt(&current["browserSelection"]).to_owned(),
            details: live["openComputerUseSetup"] == true,
            target,
            ..Self::default()
        }
    }

    fn payload(&self) -> Value {
        json!({"kind":self.target.kind,"id":self.target.id,"tabId":self.target.tab_id,
            "config":{"configured":self.enabled,"masterEnabled":self.enabled,"folder":self.folder,
                "scopes":self.scopes,"browserSelection":self.browser}})
    }

    fn idle(&self) -> bool {
        self.waiting.is_empty()
    }
}

pub(super) fn open(s: &mut State, body: &Value) {
    let Some(target) = Target::resolve(body, &s.ui.data, &s.ui.tabs) else {
        return problem(
            s,
            "This Instance is no longer available. Reopen it to check Host access.",
        );
    };
    let mut model = Model::load(target, &s.ui.data, &s.ui.tabs);
    model.epoch = s.ui.access.epoch.wrapping_add(1);
    model.setup_pending = s.ui.access.setup_pending.take();
    s.ui.access = model;
    show(s, "access.open", "Host access", 562.);
}

pub(super) fn reset_disclosure(s: &mut State) {
    s.ui.access.permissions.clear();
}

// The service sends a one-shot signal, then clears the flag in the next
// snapshot. Do not discard it while another sheet or the save reply owns focus.
pub(super) fn state_changed(s: &mut State) {
    if let Some(tab) = list(&s.ui.tabs["tabs"])
        .iter()
        .find(|tab| tab["hostAccess"]["openComputerUseSetup"] == true)
    {
        s.ui.access.setup_pending = Some(txt(&tab["id"]).to_owned());
    }
    poll(s);
}

pub(super) fn poll(s: &mut State) -> bool {
    let Some(id) = s.ui.access.setup_pending.as_deref() else {
        return false;
    };
    let Some(tab) = list(&s.ui.tabs["tabs"]).iter().find(|t| t["id"] == id) else {
        s.ui.access.setup_pending = None;
        return false;
    };
    if !diagnostics::granted(&tab["hostAccess"], "computer_use") {
        s.ui.access.setup_pending = None;
        return false;
    }
    if s.ui.modal == "access.open" && s.ui.access.target.matches(tab) && s.ui.access.idle() {
        s.ui.access.setup_pending = None;
        s.ui.access.details = true;
        return true;
    }
    if !s.ui.modal.is_empty()
        || s.ui.choices.is_some()
        || s.ui.confirm.is_some()
        || progress::visible(s)
    {
        return false;
    }
    let mut tab = tab.clone();
    if tab["detached"] == true {
        s.ui.owner = id.to_owned();
    }
    tab["tabId"] = tab["id"].clone();
    s.ui.access.setup_pending = None;
    open(s, &tab);
    s.ui.access.details = true;
    true
}

const SCOPES: [(&str, &str, &str); 5] = [
    ("files", "Read files", "Open files in the selected folder."),
    ("file_write", "Edit files", "Create or change files there."),
    (
        "code_execution",
        "Run commands",
        "Commands start in this folder and can reach other locations available to you.",
    ),
    (
        "browser",
        "Use my browser",
        "Work in your browser. This may need one-time setup.",
    ),
    (
        "computer_use",
        "Computer Use",
        "See and control your apps. This may need one-time setup.",
    ),
];

fn changed(mut permissions: Value, key: &str, value: bool) -> Value {
    permissions[key] = value.into();
    if permissions["files"] != true {
        permissions["file_write"] = false.into();
    }
    if permissions["file_write"] != true {
        permissions["code_execution"] = false.into();
    }
    permissions
}

fn summary(value: &Value, enabled: bool) -> String {
    if !enabled {
        return "Host access off".into();
    }
    let names = ["Read", "Write", "Code", "Browser", "Computer Use"];
    let (mut on, mut off) = (Vec::new(), Vec::new());
    for ((field, _, _), name) in SCOPES.iter().zip(names) {
        if value[*field] == true {
            on.push(name)
        } else {
            off.push(name)
        }
    }
    [(on, "on"), (off, "off")]
        .into_iter()
        .filter(|(list, _)| !list.is_empty())
        .map(|(names, state)| format!("{} {state}", names.join(", ")))
        .collect::<Vec<_>>()
        .join(" · ")
}

fn disclosure(
    key: &str,
    title: &str,
    description: String,
    expanded: bool,
    press: impl Fn(&mut State) + 'static,
) -> El {
    row()
        .key(key.to_owned())
        .w_full()
        .center_y()
        .gap(8.)
        .min_h(38.)
        .radius(7.)
        .focusable(true)
        .focus_ring(2., 1., Color::srgb(BLUE))
        .role("button")
        .label(format!("{title}, {description}"))
        .checked(expanded)
        .on_press(move |s: &mut State, _: &mut Tx| press(s))
        .child(label(title, 13., 580., WHITE))
        .child(label(description, 12., 450., GRAY).grow(1.).shrink().wrap())
        .child(label(if expanded { "−" } else { "+" }, 18., 500., BLUE))
}

fn group(s: &State, key: &str, value: &Value, enabled: bool) -> El {
    let expanded = s.ui.access.permissions == key;
    let owner = key.to_owned();
    col()
        .key(format!("{key}-group"))
        .w_full()
        .gap(8.)
        .child(disclosure(
            &format!("{key}-disclosure"),
            "Host permissions",
            summary(value, enabled),
            expanded,
            move |s| {
                s.ui.access.permissions = if expanded {
                    String::new()
                } else {
                    owner.clone()
                };
            },
        ))
}

pub(super) fn scopes(
    s: &State,
    key: &str,
    value: &Value,
    on_change: impl Fn(&mut State, Value) + 'static,
) -> El {
    let block = group(s, key, value, true);
    if s.ui.access.permissions != key {
        return block;
    }
    block.child(scope_rows(key, value, true, on_change))
}

macro_rules! scope_icon {
    ($id:literal,$path:literal) => {
        rune::Icon{name:concat!("a0-access-",$id),view:24.,
            body:concat!(r#"<path fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round" d=""#,$path,r#""/>"#)}
    };
}
static MARKS: [rune::Icon; 5] = [
    scope_icon!(
        "read",
        "M3 6q0-2 2-2h5l2 3h7q2 0 2 2v9q0 2-2 2H5q-2 0-2-2zM3 10h18"
    ),
    scope_icon!(
        "edit",
        "M4 16 16 4q1-1 2 0l2 2q1 1 0 2L8 20H4zM14 6l4 4M13 20h7"
    ),
    scope_icon!("command", "M3 5h18v14H3zM7 9l3 3-3 3M13 15h4"),
    scope_icon!(
        "browser",
        "M21 12a9 9 0 1 1-18 0 9 9 0 1 1 18 0M3 12h18M12 3q8 9 0 18-8-9 0-18"
    ),
    scope_icon!("computer", "M3 4h18v13H3zM12 17v3M8 20h8"),
];

fn scope_rows(
    key: &str,
    value: &Value,
    enabled: bool,
    on_change: impl Fn(&mut State, Value) + 'static,
) -> El {
    let mut block = col().key(format!("{key}-rows")).w_full().gap(9.);
    let callback = std::rc::Rc::new(on_change);
    for ((field, title, detail), mark) in SCOPES.iter().copied().zip(MARKS.iter()) {
        let allowed = enabled
            && match field {
                "file_write" => value["files"] == true,
                "code_execution" => value["files"] == true && value["file_write"] == true,
                _ => true,
            };
        let handler = callback.clone();
        let before = value.clone();
        let control = toggle(
            format!("{key}-{field}"),
            title,
            value[field] == true,
            allowed,
            move |s, active| {
                handler(s, changed(before.clone(), field, active));
            },
        );
        block = block.child(
            row()
                .key(format!("{key}-{field}-row"))
                .w_full()
                .gap(10.)
                .child(
                    row().size(20., 30.).center().child(
                        icon(mark, 17.)
                            .color(Color::srgb(if allowed { BLUE } else { GRAY }))
                            .a11y_hidden(),
                    ),
                )
                .child(
                    col()
                        .grow(1.)
                        .shrink()
                        .gap(1.)
                        .child(control)
                        .child(note(detail)),
                ),
        );
    }
    block
}

fn instance_permissions(s: &State) -> El {
    let model = &s.ui.access;
    let key = "host-permission";
    let block = group(s, key, &model.scopes, model.enabled);
    if model.permissions != key {
        return block;
    }
    let ready = model.idle();
    let mut picker = row()
        .key("host-folder-choice")
        .w_full()
        .gap(10.)
        .center_y()
        .child(
            label(
                if model.folder.is_empty() {
                    "Choose a folder on this computer"
                } else {
                    &model.folder
                },
                13.,
                500.,
                if model.enabled { BLUE } else { GRAY },
            )
            .grow(1.)
            .shrink()
            .wrap_anywhere()
            .selectable(true),
        );
    if !model.folder_locked {
        picker = picker.child(button(
            "host-folder",
            "Choose…",
            Style::Normal,
            ready && model.enabled,
            folder,
        ));
    }
    block.child(toggle("host-all","All permissions",model.enabled,ready,|s,on|s.ui.access.enabled=on))
        .child(note("Allow this Instance to use this computer while it is open in Launcher."))
        .child(scope_rows(key,&model.scopes,ready && model.enabled,|s,value|s.ui.access.scopes=value))
        .child(col().w_full().gap(6.)
            .child(label("Local folder for files and commands",13.,580.,WHITE))
            .child(picker)
            .child(note(if model.folder_locked{
                "This is the Instance workspace. Commands start here and can reach other folders."
            }else{
                "Agent Zero reads and writes files here. Commands start here and can reach other folders."
            })))
}

fn request(
    s: &mut State,
    intent: &'static str,
    method: &str,
    body: Value,
    done: impl FnOnce(&mut State, Value) + 'static,
) {
    let model = &s.ui.access;
    if !model.idle() {
        return;
    }
    if !model.target.current(s) {
        return problem(
            s,
            "This Instance changed. Reopen Host access and check the connection.",
        );
    }
    let epoch = model.epoch;
    s.ui.access.waiting = intent;
    call(s, method, body, move |s, reply| {
        if s.ui.access.epoch != epoch || s.ui.modal != "access.open" {
            return;
        }
        s.ui.access.waiting = "";
        match reply {
            Ok(v) => done(s, v),
            Err(error) => problem(s, error),
        }
    });
}

fn folder(s: &mut State) {
    let model = &s.ui.access;
    if !model.enabled || model.folder_locked {
        return;
    }
    let body = json!({"defaultPath":model.folder});
    request(s, "folder", "chooseHostAccessFolder", body, |s, result| {
        if result["canceled"] != true && !txt(&result["path"]).is_empty() {
            s.ui.access.folder = txt(&result["path"]).to_owned();
        }
    });
}

fn save(s: &mut State) {
    let model = &s.ui.access;
    if model.enabled && model.folder.trim().is_empty() {
        return problem(s, "Choose a local folder for files and commands.");
    }
    let body = model.payload();
    request(s, "save", "setInstanceHostAccess", body, |s, _| dismiss(s));
}

fn gateway(s: &mut State, action: &'static str, prompt: bool) {
    let model = &s.ui.access;
    if model.target.tab_id.is_empty() {
        return;
    }
    let body = json!({"tabId":model.target.tab_id,"action":action,"prompt":prompt});
    if action == "prepare_browser" {
        s.ui.access.browser_attempted = true;
        s.ui.access.details = true;
    }
    let method = if action == "retry" {
        "retryHostGateway"
    } else {
        "hostGatewayCommand"
    };
    request(s, action, method, body, move |s, reply| {
        if matches!(action, "disconnect" | "reconnect") {
            dismiss(s);
        } else if reply["accepted"] == false || reply["result"]["ok"] == false {
            let reason = first(&reply["result"], &["message", "error"]);
            problem(
                s,
                if reason.is_empty() {
                    "Host access needs attention. Check the connection details."
                } else {
                    reason
                },
            );
        }
    });
}

fn connection(s: &State, live: &Value) -> El {
    let model = &s.ui.access;
    let live_tab = !model.target.tab_id.is_empty();
    let state = txt(&live["state"]);
    let (title, fg) = match state {
        "connected" => ("Connected", GREEN),
        "paused" => ("Paused", AMBER),
        "connecting" => ("Connecting", BLUE),
        "needs_action" => ("Needs action", AMBER),
        "error" => ("Connection error", RED),
        _ if !live_tab && model.enabled => ("Ready to connect", BLUE),
        _ => ("Disconnected", GRAY),
    };
    let detail = if live_tab {
        let host = first(live, &["hostLabel"]);
        if !host.is_empty() {
            host
        } else {
            first(&live["gateway"], &["host_label"])
        }
    } else if model.enabled {
        "Open this Instance in a Launcher tab to connect."
    } else {
        "Host access is off."
    };
    let mut head = row()
        .w_full()
        .center_y()
        .gap(8.)
        .child(el().size(8., 8.).radius(4.).fill(Color::srgb(fg)))
        .child(label(title, 14., 580., fg))
        .child(spacer());
    if live_tab {
        if live["suppressed"] == true {
            head = head.child(button(
                "host-reconnect",
                "Reconnect",
                Style::Primary,
                model.idle(),
                |s| gateway(s, "reconnect", false),
            ));
        } else if live["connected"] == true || matches!(state, "connecting" | "connected") {
            head = head.child(button(
                "host-disconnect",
                "Disconnect",
                Style::Normal,
                model.idle(),
                |s| gateway(s, "disconnect", false),
            ));
        } else if live["retryable"] == true || matches!(state, "error" | "needs_action") {
            head = head.child(button(
                "host-retry",
                "Retry",
                Style::Normal,
                model.idle(),
                |s| gateway(s, "retry", false),
            ));
        }
    }
    let mut block = col().w_full().gap(6.).child(head);
    if !detail.is_empty() {
        block = block.child(note(detail));
    }
    let message = diagnostics::notice(model, live);
    if !message.is_empty() {
        block = block.child(
            label(
                message,
                13.,
                450.,
                if state == "error" { RED } else { GRAY },
            )
            .w_full()
            .wrap(),
        );
    }
    block
}

pub(super) fn saving(s: &State) -> bool {
    s.ui.access.waiting == "save"
}

pub(super) fn dialog(s: &State, _w: f32, _h: f32) -> El {
    if saving(s) {
        return note("Saving Host access…").role("status");
    }
    let model = &s.ui.access;
    if !model.target.current(s) {
        return col().w_full().gap(16.)
            .child(note("This Instance changed or its tab closed. Reopen Host access to check the current connection."))
            .child(button("host-close","Close",Style::Normal,true,dismiss));
    }
    let live = model.target.runtime(&s.ui.tabs);
    let ready = model.idle();
    let page = col()
        .w_full()
        .gap(11.)
        .child(
            label(&model.target.title, 15., 620., WHITE)
                .w_full()
                .truncate(),
        )
        .child(connection(s, live))
        .child(el().w_full().h(1.).fill(Color::srgb(LINE)))
        .child(instance_permissions(s))
        .child(el().w_full().h(1.).fill(Color::srgb(LINE)))
        .child(diagnostics::details(s, live));
    let mut footer = row().w_full().center_y().gap(8.);
    if !ready {
        footer = footer.child(label("Working…", 13., 500., BLUE));
    }
    page.child(
        footer
            .child(spacer())
            .child(button(
                "host-cancel",
                "Cancel",
                Style::Normal,
                true,
                layers::back,
            ))
            .child(button(
                "host-save",
                "Save",
                Style::Primary,
                ready && (!model.enabled || !model.folder.trim().is_empty()),
                save,
            )),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn revoking_files_also_revokes_write_and_commands_until_explicitly_reenabled() {
        let scopes = json!({"files":true,"file_write":true,"code_execution":true,"browser":true});
        let scopes = changed(scopes, "files", false);
        let scopes = changed(scopes, "files", true);
        assert_eq!(
            scopes,
            json!({"files":true,"file_write":false,"code_execution":false,"browser":true})
        );
    }

    #[test]
    fn staged_setup_survives_a_blocking_sheet_but_not_a_closed_tab() {
        let mut state = State::default();
        state.ui.tabs = json!({"tabs":[{"id":"instance-tab-1","kind":"remote","instanceId":"team",
            "detached":true,"hostAccess":{"openComputerUseSetup":true,
                "config":{"configured":true,"masterEnabled":true,"scopes":{"computer_use":true}}}}]});
        state.ui.modal = "inventory.remote".into();
        state_changed(&mut state);
        assert_eq!(state.ui.modal, "inventory.remote");
        state.ui.tabs["tabs"][0]["hostAccess"]["openComputerUseSetup"] = false.into();
        state.ui.modal.clear();
        assert!(poll(&mut state));
        assert_eq!(state.ui.owner, "instance-tab-1");
        assert!(state.ui.access.details);
        assert_eq!(state.ui.modal, "access.open");
        assert!(!poll(&mut state));
        dismiss(&mut state);
        state.ui.access.setup_pending = Some("instance-tab-1".into());
        state.ui.tabs = json!({"tabs":[]});
        assert!(!poll(&mut state));
        assert!(state.ui.access.setup_pending.is_none());
    }

    #[test]
    fn host_access_does_not_offer_cancel_after_submitting_permissions() {
        let mut s = State::default();
        s.ui.data = json!({"remoteInstances":[{"id":"team","url":"https://team.example.test/"}]});
        open(&mut s, &json!({"kind":"remote","id":"team"}));
        s.ui.access.waiting = "save";
        let mut rt = rune::Runtime::new(
            s,
            |s, _| layers::overlay(s, MAIN, 800., 600.),
            (800., 600.),
            rune::Env::new(true, 1.),
        );
        rt.frame(0.);
        assert!(rt.find("sheet-access.open").is_some());
        assert!(rt.find("host-cancel").is_none());
        assert!(rt.find("close-sheet").is_none());
        layers::back(&mut rt.state);
        assert_eq!(rt.state.ui.modal, "access.open");
        // Service errors unlock the original form so users can edit or close it.
        rt.update(|s, _| s.ui.access.waiting = "");
        rt.frame(0.1);
        assert!(rt.find("host-cancel").is_some());
        layers::back(&mut rt.state);
        assert!(rt.state.ui.modal.is_empty());
    }

    #[test]
    fn one_permission_group_shows_all_scopes_and_respects_disabled_master() {
        let mut s = State::default();
        s.ui.tabs = json!({"tabs":[{"id":"instance-tab-1","kind":"remote","instanceId":"team",
            "hostAccess":{"config":{"configured":false,"masterEnabled":false,"scopes":{"files":true}}}}]});
        open(
            &mut s,
            &json!({"kind":"remote","instanceId":"team","tabId":"instance-tab-1"}),
        );
        assert_eq!(summary(&s.ui.access.scopes, false), "Host access off");
        let mut rt = rune::Runtime::new(
            s,
            |s, _| dialog(s, 514., 820.),
            (514., 820.),
            rune::Env::new(true, 1.),
        );
        rt.frame(0.);
        assert!(rt.find("host-all").is_none());
        rt.click("host-permission-disclosure");
        rt.frame(0.1);
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.key.as_deref() == Some("host-permission-browser") && e.disabled)
        );
        rt.click("host-all");
        rt.frame(0.2);
        let description = summary(&rt.state.ui.access.scopes, rt.state.ui.access.enabled);
        assert!(description.contains("Browser, Computer Use off"));
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.key.as_deref() == Some("host-permission-browser") && !e.disabled)
        );
    }

    #[test]
    fn never_promote_local_access_defaults_to_remote_grants() {
        let data = json!({"remoteInstances":[{"id":"fixture","url":"https://example.test/"}],
            "hostAccess":{"defaults":{"configured":true,"masterEnabled":true,"folder":"/workspace",
                "scopes":{"files":true,"computer_use":true}}}});
        let target = Target::resolve(
            &json!({"kind":"remote","id":"fixture"}),
            &data,
            &Value::Null,
        )
        .unwrap();
        let model = Model::load(target, &data, &Value::Null);
        assert!(!model.enabled);
        let body = model.payload();
        assert!(
            body["config"]["scopes"]["computer_use"] == false
                && body["config"]["configured"] == false
        );
        assert_eq!(body["id"], "fixture");
    }

    #[test]
    fn detached_owner_must_match_the_instance_and_its_workspace_overrides_saved_folder() {
        let data =
            json!({"hostAccess":{"instances":{"local:abc":{"configured":true,"folder":"/old"}}}});
        let tabs = json!({"tabs":[{"id":"tab","kind":"local","containerId":"abc","hostAccess":{
            "config":{"folderSource":"instance_workspace","folder":"/new"}}}]});
        let mut body = json!({"kind":"local","tabId":"tab","containerId":"different"});
        assert!(Target::resolve(&body, &data, &tabs).is_none());
        body["containerId"] = "abc".into();
        let target = Target::resolve(&body, &data, &tabs).unwrap();
        let model = Model::load(target, &data, &tabs);
        assert!(model.folder_locked);
        assert_eq!(model.folder, "/new");
        assert_eq!(model.payload()["tabId"], "tab");
    }
}
