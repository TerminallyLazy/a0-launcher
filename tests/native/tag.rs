//! Exercise the same Rune window routing and controls used by A0 Tag.
//! No desktop, microphone, gateway lease or real profile is involved.
use crate::{Document, State, native, view};
use rune::{Env, Key, KeyEvent, Mods, Runtime, WindowHandle};
use serde_json::{Value, json};

const TAG: &str = "tag-1";
const WINDOW: &str = "tag-1:2";

fn surface(kind: &str, data: Value, size: (f32, f32)) -> Runtime<State> {
    let mut state = State {
        root: Some(Default::default()),
        ..State::default()
    };
    state.documents.insert(
        TAG.into(),
        Document {
            window: Some(WindowHandle::new(WINDOW)),
            ..Document::default()
        },
    );
    native::render_tag(&mut state, TAG, kind, &data);
    let mut runtime = Runtime::new(state, view::view, size, Env::new(true, 1.));
    runtime.set_window_key(Some(WINDOW));
    runtime.frame(0.);
    runtime
}

#[test]
fn composer_switches_profile_and_keeps_the_window_separate_from_the_dashboard() {
    let mut ui = surface(
        "composer",
        json!({
            "profiles":[{"key":"dev","label":"Developer"},{"key":"writer","label":"Writer"}],
            "selectedProfile":"writer"
        }),
        (690., 170.),
    );
    for id in [
        "tag-profile",
        "tag-cancel",
        "tag-query",
        "tag-attach",
        "tag-voice",
        "tag-send",
    ] {
        assert!(ui.find(id).is_some(), "missing {id}");
    }
    assert!(ui.find("shell").is_none());
    ui.click("tag-query");
    ui.key(KeyEvent::from(Key::Text("first".into())));
    ui.key(KeyEvent {
        key: Key::Enter,
        mods: Mods {
            shift: true,
            ..Default::default()
        },
    });
    ui.key(KeyEvent::from(Key::Text("second".into())));
    ui.frame(0.1);
    ui.click("tag-profile");
    assert!(ui.find("tag-query").is_none());
    ui.click("tag-profile-0");
    assert!(
        ui.accessibility_tree()
            .nodes
            .iter()
            .any(|(_, n)| n.label() == Some("Choose profile, currently dev"))
    );
    assert!(
        ui.accessibility_tree()
            .nodes
            .iter()
            .any(|(_, n)| n.value() == Some("first\nsecond")),
        "Shift+Return and profile switching must preserve the multiline draft"
    );
    ui.update(|s, _| {
        native::render_tag(
            s,
            TAG,
            "attachments",
            &json!({"items":[{"kind":"folder","label":"sample"}]}),
        )
    });
    ui.frame(0.1);
    assert!(ui.find("tag-clear").is_some());
    ui.set_window_key(Some("tag-1:1"));
    ui.frame(0.1);
    assert!(
        ui.find("tag-query").is_none(),
        "the retired window must not present the current request"
    );
}

#[test]
fn results_render_model_text_literally_and_only_offer_authorized_actions() {
    let message = "<b>Testing & reviewing</b>";
    for (interactive, copyable, height) in
        [(true, true, 226.), (true, false, 226.), (false, true, 92.)]
    {
        let ui = surface(
            "overlay",
            json!({
                "title":"Agent Zero", "message":message, "interactive":interactive, "copyable":copyable
            }),
            (390., height),
        );
        assert!(
            ui.accessibility_tree()
                .nodes
                .iter()
                .any(|(_, n)| n.label() == Some(message) || n.value() == Some(message))
        );
        assert_eq!(ui.find("tag-copy").is_some(), interactive && copyable);
        assert_eq!(ui.find("tag-dismiss").is_some(), interactive);
        assert!(ui.find("tag-query").is_none());
    }
}
