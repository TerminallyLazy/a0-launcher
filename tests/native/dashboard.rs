//! In-memory Rune frames at the minimum window size. The service snapshot is
//! synthetic and navigation uses the isolated smoke path to avoid a refresh.
use crate::{Document, MAIN, State, native, view};
use rune::{ElementInfo, Env, Key, KeyEvent, Runtime};
use serde_json::json;

fn mount(payload: serde_json::Value) -> Runtime<State> {
    let mut state = State {
        root: Some(Default::default()),
        smoke_pass: Some(Default::default()),
        ..State::default()
    };
    state.documents.insert(MAIN.into(), Document::default());
    state.ui.section = "sessions".into();
    assert!(native::receive(
        &mut state,
        &json!({
            "type":"event","surface":MAIN,"action":"docker-manager:state",
            "payload":payload
        })
    ));
    let mut rt = Runtime::new(state, view::view, (800., 600.), Env::new(true, 1.));
    rt.set_window_key(Some(MAIN));
    rt.frame(0.);
    rt
}

fn dashboard() -> Runtime<State> {
    mount(json!({
        "onboarding":"complete","dockerAvailable":false,
        "versions":[], "containers":[],
        "remoteInstances":[
            {"id":"first","name":"Team","url":"https://team.example.test/","health":{"status":"online"}},
            {"id":"second","name":"Studio","url":"https://studio.example.test/","health":{"status":"offline"}}
        ]
    }))
}

fn element(rt: &Runtime<State>, key: &str) -> ElementInfo {
    rt.elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(key) && !e.exiting)
        .unwrap_or_else(|| panic!("missing {key}"))
}

fn enter(ui: &mut Runtime<State>, key: &str, value: &str) {
    ui.click(key);
    ui.key(KeyEvent::from(Key::Text(value.to_owned())));
    ui.frame(0.1);
}

#[test]
fn loading_and_failed_startup_cannot_bypass_first_run_or_use_empty_defaults() {
    let mut ui = mount(serde_json::Value::Null);
    for key in ["dashboard-connect", "dashboard-settings"] {
        assert!(element(&ui, key).inert, "{key}");
    }
    ui.update(|s, _| {
        native::toolbar(s, "connect");
        native::toolbar(s, "settings");
        assert!(s.ui.modal.is_empty());
        assert_eq!(s.ui.section, "sessions");
        // No worker is mounted. Both initial requests fail synchronously.
        native::toolbar(s, "refresh");
    });
    ui.frame(0.05);
    assert!(element(&ui, "dashboard-connect").inert);
    assert!(!element(&ui, "retry-inventory").disabled);
    ui.click("retry-inventory");
    ui.update(|s, _| {
        assert!(native::receive(
            s,
            &json!({
                "type":"event","surface":MAIN,"action":"docker-manager:state",
                "payload":{"onboarding":"new","dockerAvailable":false}
            }),
        ));
    });
    ui.frame(0.1);
    assert!(ui.find("welcome-remote").is_some());
    assert!(ui.find("retry-inventory").is_none());
}

#[test]
fn compact_layout_keeps_cards_and_controls_inside_the_window_and_routes_navigation() {
    let mut ui = dashboard();
    for key in [
        "dashboard-runtime",
        "dashboard-create",
        "dashboard-connect",
        "inventory-filter-Remote",
        "inventory-search",
        "inventory-Remote-first",
        "inventory-Remote-second",
    ] {
        let rect @ [x, y, w, h] = element(&ui, key).rect;
        assert!(
            x >= 0. && y >= 0. && w > 0. && h > 0. && x + w <= 801. && y + h <= 601.,
            "{key} {rect:?}"
        );
    }
    enter(&mut ui, "inventory-search", "team");
    assert!(ui.find("inventory-Remote-first").is_some());
    assert!(ui.find("inventory-Remote-second").is_none());
    ui.click("inventory-filter-Local");
    assert!(ui.find("inventory-Remote-first").is_none());
    ui.click("inventory-reset");
    assert!(ui.find("inventory-Remote-second").is_some());
    for page in ["versions", "advanced", "settings", "sessions"] {
        ui.click(&format!("dashboard-{page}"));
        assert_eq!(ui.state.ui.section, page);
        assert_eq!(ui.find("instance-tools").is_some(), page == "sessions");
    }
}

#[test]
fn add_remote_without_docker_masks_password_and_discards_unsaved_credentials() {
    let mut ui = dashboard();
    ui.click("dashboard-connect");
    assert!(native::blocking(&ui.state, MAIN));
    assert!(element(&ui, "dashboard-settings").inert);
    assert!(ui.find("inventory-host-folder").is_none());
    assert!(ui.find("inventory-allow-certificate").is_none());
    enter(&mut ui, "inventory-url", "https://test.example.org");
    let tree = ui.accessibility_tree();
    for key in ["inventory-allow-certificate", "inventory-host-access"] {
        let control = element(&ui, key);
        let toggle = tree
            .nodes
            .iter()
            .find(|(_, n)| n.label() == control.label.as_deref())
            .expect("missing consent control");
        assert_eq!(
            toggle.1.toggled(),
            Some(rune::a11y::Toggled::False),
            "{key}"
        );
    }
    enter(&mut ui, "inventory-username", "fixture");
    assert!(element(&ui, "inventory-save").disabled);
    let marker = "synthetic-tag-123";
    enter(&mut ui, "inventory-password", marker);
    assert!(!element(&ui, "inventory-save").disabled);
    let input = element(&ui, "inventory-password");
    assert!(ui.element_is_secure(&input.path));
    assert!(input.text.is_none());
    assert!(
        ui.accessibility_tree()
            .nodes
            .iter()
            .all(|(_, n)| !n.value().unwrap_or_default().contains(marker))
    );
    ui.click("close-sheet");
    assert!(!native::blocking(&ui.state, MAIN));
    ui.click("dashboard-connect");
    enter(&mut ui, "inventory-url", "https://new.example.org");
    enter(&mut ui, "inventory-username", "another");
    assert!(
        element(&ui, "inventory-save").disabled,
        "unsaved password was retained"
    );
}

#[test]
fn attached_login_key_uses_only_the_matching_instance_and_opens_a_secure_blank_form() {
    let mut ui = dashboard();
    let publish = |ui: &mut Runtime<State>, url: &str, instance: &str| {
        ui.update(|s, _| {
            s.ui.tabs = json!({
                "activeTabId":"instance-tab-1",
                "tabs":[{"id":"instance-tab-1","kind":"remote","instanceId":instance,
                    "canReload":true,"navigation":7,"title":"Team","url":url}]
            });
        });
        ui.frame(0.05);
    };
    for (page, id) in [
        ("https://team.example.test/", "first"),
        ("https://team.example.test/login", "second"),
        ("https://team.example.test:8443/login", "first"),
        ("http://team.example.test/login", "first"),
    ] {
        publish(&mut ui, page, id);
        assert!(ui.find("login").is_none());
    }
    publish(&mut ui, "https://team.example.test/login?next=/", "first");
    let key = element(&ui, "login");
    assert_eq!(key.label.as_deref(), Some("Save credentials"));
    ui.click("login");
    assert!(native::blocking(&ui.state, MAIN));
    assert!(ui.element_is_secure(&element(&ui, "inventory-password").path));
    assert!(element(&ui, "inventory-save").disabled);
    assert_eq!(
        element(&ui, "inventory-save").label.as_deref(),
        Some("Save and sign in")
    );
    assert!(
        ui.elements()
            .iter()
            .any(|e| e.text.as_deref() == Some("https://team.example.test"))
    );
    enter(&mut ui, "inventory-username", "fixture");
    enter(&mut ui, "inventory-password", "synthetic");
    assert!(!element(&ui, "inventory-save").disabled);
    ui.update(|s, _| s.ui.tabs["tabs"][0]["navigation"] = 8.into());
    ui.frame(0.2);
    assert!(ui.find("inventory-save").is_none());
    assert!(ui.find("inventory-password").is_none());
    ui.click("close-sheet");
    assert!(!native::blocking(&ui.state, MAIN));
}

#[test]
fn canceling_first_remote_setup_returns_to_the_choice_without_adopting_local_setup() {
    let mut ui = mount(json!({"onboarding":"new","dockerAvailable":false}));
    assert!(ui.find("welcome-local").is_some());
    ui.click("welcome-remote");
    assert!(ui.find("inventory-url").is_some());
    ui.click("close-sheet");
    assert!(ui.find("welcome-remote").is_some());
    assert_eq!(native::data(&ui.state)["onboarding"], "new");
}
