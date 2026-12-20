//! Drive the real strip and captured pointer callbacks without launching a worker
//! or a browser. A synthetic native slot exercises hide and restore behavior.
use crate::{Document, MAIN, State, native, view};
use rune::{Env, Key, KeyEvent, Runtime, WindowHandle};
use serde_json::{Value, json};

const FIRST: &str = "instance-tab-1";
const SECOND: &str = "instance-tab-2";
const OTHER: &str = "instance-tab-3";
const WINDOW: &str = "instance-tab-3:5";
const HANDLE: &str = "select-instance-tab-1";

fn snapshot() -> Value {
    json!({"activeTabId":FIRST, "tabs":[
        {"id":FIRST, "title":"One", "canReload":true},
        {"id":OTHER, "title":"Elsewhere", "canReload":true, "detached":true},
        {"id":SECOND, "title":"Two", "canReload":true}
    ]})
}

fn publish(ui: &mut Runtime<State>, tabs: Value) {
    ui.update(|s, _| {
        assert!(native::receive(
            s,
            &json!({
                "type":"event","surface":MAIN,"action":"docker-manager:instanceTabs","payload":tabs
            })
        ));
    });
    ui.frame(0.05);
}

fn mount() -> Runtime<State> {
    let mut state = State {
        root: Some(Default::default()),
        ..Default::default()
    };
    state.documents.insert(MAIN.into(), Document::default());
    state.documents.insert(
        OTHER.into(),
        Document {
            window: Some(WindowHandle::new(WINDOW)),
            ..Default::default()
        },
    );
    state
        .create_instance(1, &json!({"id":FIRST,"url":"https://one.example.test/"}))
        .unwrap();
    state.instances.get_mut(FIRST).unwrap().pending = None;
    state.active = Some((FIRST.into(), 0., 47.));
    state.ui.tabs = snapshot();
    let mut ui = Runtime::new(state, view::view, (800., 600.), Env::new(true, 1.));
    ui.set_window_key(Some(MAIN));
    ui.frame(0.);
    // Rune queues layout callbacks for the frame after committing a slot.
    ui.frame(0.);
    ui.state.ui.intents.clear();
    ui
}

fn rect(ui: &Runtime<State>, key: &str) -> [f32; 4] {
    ui.elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(key) && !e.exiting)
        .unwrap_or_else(|| panic!("missing {key}"))
        .rect
}

fn press_first(ui: &mut Runtime<State>) -> (f32, f32) {
    let [x, y, w, h] = rect(ui, HANDLE);
    let (x, y) = (x + w / 2., y + h / 2.);
    ui.pointer_move(x, y);
    ui.pointer_down(x, y);
    ui.frame(0.);
    (x, y)
}

fn activate_focused_tab(ui: &mut Runtime<State>, key: Key) {
    ui.update(|_, tx| tx.focus(HANDLE, true));
    ui.frame(0.05);
    assert!(
        ui.elements()
            .iter()
            .any(|e| e.key.as_deref() == Some(HANDLE) && e.focused)
    );
    ui.key(KeyEvent::from(key.clone()));
    ui.frame(0.05);
    ui.key_up(KeyEvent::from(key));
    ui.frame(0.05);
}

fn intents(ui: &Runtime<State>, action: &str) -> Vec<Value> {
    let action = format!("docker-manager:{action}");
    ui.state
        .ui
        .intents
        .iter()
        .filter(|frame| frame["action"] == action)
        .map(|frame| frame["payload"].clone())
        .collect()
}

#[test]
fn initial_mount_lasts_until_ready_and_does_not_follow_a_hidden_tab() {
    let mut ui = mount();
    ui.update(|s, _| s.active = None);
    let mut next = snapshot();
    next["tabs"][0]["canReload"] = false.into();
    next["tabs"][0]["loading"] = true.into();
    publish(&mut ui, next.clone());
    assert_eq!(rect(&ui, FIRST), [0., 599., 1., 1.]);
    next["activeTabId"] = SECOND.into();
    publish(&mut ui, next);
    assert!(ui.find(FIRST).is_none());
    ui.update(|s, _| s.active = Some((FIRST.into(), 0., 47.)));
    publish(&mut ui, snapshot());
    assert_eq!(rect(&ui, FIRST), [0., 47., 800., 553.]);
}

#[test]
fn drag_hides_the_browser_and_applies_a_deferred_title_on_release() {
    let mut ui = mount();
    let original = rect(&ui, HANDLE);
    let [x, _, w, _] = rect(&ui, "select-instance-tab-2");
    let (start, y) = press_first(&mut ui);
    ui.pointer_move(start + 3., y);
    ui.frame(0.05);
    assert!(!native::dragging(&ui.state, MAIN));
    assert!(ui.find(FIRST).is_some());
    let end = x + w / 2.;
    ui.pointer_move(end, y);
    ui.frame(0.05);
    assert!(native::dragging(&ui.state, MAIN));
    assert!(ui.find(FIRST).is_none());
    assert!(ui.find("drag-preview").is_some());
    assert!(ui.find("drop-marker").is_some());
    let mut next = snapshot();
    next["tabs"][0]["title"] = "Renamed".into();
    publish(&mut ui, next);
    assert_eq!(rect(&ui, HANDLE), original);
    assert_eq!(ui.state.ui.tabs["tabs"][0]["title"], "One");
    assert!(ui.find("drop-marker").is_some());
    ui.pointer_up(end, y);
    ui.frame(0.05);
    ui.frame(0.);
    assert_eq!(ui.state.ui.tabs["tabs"][0]["title"], "Renamed");
    assert_eq!(
        intents(&ui, "reorderInstanceTabs"),
        [json!({"ids":[SECOND,FIRST]})]
    );
    assert!(intents(&ui, "selectInstanceTab").is_empty());
    assert!(ui.find(FIRST).is_some());
    assert!(ui.find("drag-preview").is_none());
    assert_eq!(
        intents(&ui, "setInstanceTabBounds"),
        [Value::Null, json!({"x":0,"y":47.,"width":800,"height":553})]
    );
    activate_focused_tab(&mut ui, Key::Enter);
    assert_eq!(intents(&ui, "selectInstanceTab"), [json!({"id":FIRST})]);
}

#[test]
fn canceled_or_invalidated_drag_restores_the_view_without_detaching() {
    for change_order in [false, true] {
        let mut ui = mount();
        let (x, _) = press_first(&mut ui);
        ui.pointer_move(x, 140.);
        ui.frame(0.05);
        assert!(ui.find("drag-preview").is_some());
        assert!(ui.find("drop-marker").is_none());
        if change_order {
            let mut next = snapshot();
            next["tabs"].as_array_mut().unwrap().swap(0, 2);
            publish(&mut ui, next);
            ui.pointer_up(x, 140.);
        } else {
            ui.cancel_pointer();
        }
        ui.frame(0.05);
        assert!(!native::dragging(&ui.state, MAIN));
        assert!(ui.find(FIRST).is_some());
        assert!(intents(&ui, "detachInstanceTab").is_empty());
        assert!(intents(&ui, "reorderInstanceTabs").is_empty());
        assert!(intents(&ui, "selectInstanceTab").is_empty());
        activate_focused_tab(
            &mut ui,
            if change_order {
                Key::Enter
            } else {
                Key::Text(" ".into())
            },
        );
        assert_eq!(intents(&ui, "selectInstanceTab"), [json!({"id":FIRST})]);
    }
}

#[test]
fn name_toggles_follow_the_labels_in_each_window() {
    fn adjacent(ui: &mut Runtime<State>, left: &str, right: &str) {
        // Measure the settled layout, after Rune animates the keyed controls.
        for _ in 0..6 {
            ui.frame(0.1);
        }
        let [x, _, width, _] = rect(ui, left);
        let gap = rect(ui, right)[0] - x - width;
        assert!((4.0..=6.0).contains(&gap), "{left} to {right}: {gap}");
    }
    let mut ui = mount();
    ui.set_viewport((1280., 800.), 1.);
    ui.frame(0.05);
    adjacent(&mut ui, "tab-instance-tab-2", "names");
    ui.click("names");
    adjacent(&mut ui, "tab-instance-tab-2", "names");
    ui.click("names");
    let mut tabs = snapshot();
    for i in 4..10 {
        tabs["tabs"].as_array_mut().unwrap().push(json!({
            "id":format!("instance-tab-{i}"), "title":format!("Tab {i}")
        }));
    }
    ui.set_viewport((800., 600.), 1.);
    publish(&mut ui, tabs);
    adjacent(&mut ui, "next-tabs", "names");
    ui.set_window_key(Some(WINDOW));
    ui.set_viewport((640., 480.), 1.);
    publish(&mut ui, snapshot());
    adjacent(&mut ui, "detached-title", "detached-names");
    ui.click("detached-names");
    adjacent(&mut ui, "badge-instance-tab-3", "detached-names");
    ui.click("detached-names");
    let mut long = snapshot();
    long["tabs"][1]["title"] = "Long instance name ".repeat(12).into();
    publish(&mut ui, long);
    adjacent(&mut ui, "detached-title", "detached-names");
    let [x, _, width, _] = rect(&ui, "detached-names");
    assert!(x + width <= rect(&ui, "host-instance-tab-3")[0]);
    let [x, _, width, _] = rect(&ui, "attach");
    assert!(x + width <= 640.);
}

#[test]
fn collapsing_names_preserves_key_activation_and_outside_drop_detaches_only_the_grabbed_tab() {
    let mut ui = mount();
    let expanded = rect(&ui, HANDLE);
    ui.click("names");
    assert!(rect(&ui, HANDLE)[2] < expanded[2]);
    activate_focused_tab(&mut ui, Key::Text(" ".into()));
    assert_eq!(intents(&ui, "selectInstanceTab"), [json!({"id":FIRST})]);
    let (x, _) = press_first(&mut ui);
    ui.pointer_move(x, 100.);
    ui.frame(0.05);
    ui.pointer_up(x, 100.);
    ui.frame(0.05);
    assert_eq!(intents(&ui, "detachInstanceTab"), [json!({"id":FIRST})]);
    assert!(intents(&ui, "reorderInstanceTabs").is_empty());
    assert_eq!(intents(&ui, "selectInstanceTab").len(), 1);
}

#[test]
fn detached_name_toggle_is_local_to_each_window_and_resets_on_close() {
    let mut ui = mount();
    let expanded = rect(&ui, HANDLE);
    let title_visible = |ui: &Runtime<State>, name: &str| {
        ui.elements()
            .iter()
            .any(|e| !e.exiting && e.text.as_deref() == Some(name))
    };
    ui.set_window_key(Some(WINDOW));
    publish(&mut ui, snapshot());
    assert!(title_visible(&ui, "Elsewhere"));
    ui.click("detached-names");
    assert!(!title_visible(&ui, "Elsewhere"));
    ui.set_window_key(Some(MAIN));
    publish(&mut ui, snapshot());
    assert_eq!(rect(&ui, HANDLE), expanded);

    let second = "instance-tab-2:6";
    ui.update(|s, _| {
        s.documents.insert(
            SECOND.into(),
            Document {
                window: Some(WindowHandle::new(second)),
                ..Default::default()
            },
        );
    });
    ui.set_window_key(Some(second));
    let mut tabs = snapshot();
    tabs["tabs"][2]["detached"] = true.into();
    publish(&mut ui, tabs.clone());
    assert!(title_visible(&ui, "Two"));
    ui.click("detached-names");
    assert!(!title_visible(&ui, "Two"));
    ui.update(|s, _| native::removed(s, OTHER));
    publish(&mut ui, tabs.clone());
    assert!(!title_visible(&ui, "Two"));
    ui.click("detached-names");
    assert!(title_visible(&ui, "Two"));
    ui.set_window_key(Some(WINDOW));
    publish(&mut ui, tabs);
    assert!(title_visible(&ui, "Elsewhere"));
}

#[test]
fn detached_header_targets_its_own_instance_and_shows_only_first_load_feedback() {
    let mut ui = mount();
    assert!(ui.find("select-instance-tab-3").is_none());
    ui.set_window_key(Some(WINDOW));
    let mut next = snapshot();
    next["tabs"][1]["loading"] = true.into();
    next["tabs"][1]["canReload"] = false.into();
    publish(&mut ui, next.clone());
    let opening = |ui: &Runtime<State>| {
        ui.elements()
            .iter()
            .any(|e| !e.exiting && e.text.as_deref() == Some("Opening Elsewhere…"))
    };
    assert!(opening(&ui));
    assert!(ui.find("home-tab").is_none());
    assert!(ui.find("dashboard-brand").is_none());
    next["tabs"][1]["canReload"] = true.into();
    publish(&mut ui, next);
    assert!(!opening(&ui));
    ui.click("reload");
    ui.click("attach");
    assert_eq!(intents(&ui, "reloadInstanceTab"), [json!({"id":OTHER})]);
    assert_eq!(intents(&ui, "reattachInstanceTab"), [json!({"id":OTHER})]);
    assert!(ui.state.ui.intents.iter().all(|f| f["surface"] == OTHER));
    assert_eq!(native::active(&ui.state), FIRST);
}

#[test]
fn stationary_click_accepts_title_refresh_but_rejects_an_invalidated_capture() {
    for change_order in [false, true] {
        let mut ui = mount();
        let (x, y) = press_first(&mut ui);
        let mut next = snapshot();
        next["tabs"][0]["title"] = "Changed".into();
        if change_order {
            next["tabs"][2]["detached"] = true.into();
        }
        publish(&mut ui, next);
        ui.pointer_up(x, y);
        ui.frame(0.05);
        assert_eq!(ui.state.ui.tabs["tabs"][0]["title"], "Changed");
        if change_order {
            assert!(intents(&ui, "selectInstanceTab").is_empty());
            activate_focused_tab(&mut ui, Key::Enter);
        }
        assert_eq!(intents(&ui, "selectInstanceTab"), [json!({"id":FIRST})]);
    }
}
