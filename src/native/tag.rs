//! Native A0 Tag palette and results. Keep transient input tied to the
//! specific window. The worker holds the Instance lease, actual attachment
//! paths, microphone session and clipboard text.
use super::*;
use url::Url;

mod view;
pub(crate) use view::view;

const QUERY: &str = "tag-query";
const MAX_QUERY: usize = 2048;

#[derive(Default)]
pub(crate) struct Model {
    windows: HashMap<String, Surface>,
}

#[derive(Default)]
struct Surface {
    data: Value,
    composer: bool,
    edit: TextEdit,
    profile: usize,
    profiles_open: bool,
    attachments_open: bool,
    attachments: Value,
    listening: bool,
    voice_status: String,
    feedback: Option<(String, Instant)>,
    submitted: bool,
    focus: Option<String>,
}

#[derive(Clone, Copy)]
enum Action {
    Cancel,
    Submit,
    Voice,
    Attachments,
    AttachFile,
    AttachFolder,
    Clear,
    Profiles,
    Select(usize),
    Back,
    Copy,
    Dismiss,
}

impl Surface {
    fn new(composer: bool, data: &Value) -> Self {
        let profile = list(&data["profiles"])
            .iter()
            .position(|item| item["key"] == data["selectedProfile"])
            .unwrap_or(0);
        Self {
            data: data.clone(),
            composer,
            profile,
            focus: composer.then(|| QUERY.to_owned()),
            ..Self::default()
        }
    }

    fn profiles(&self) -> &[Value] {
        list(&self.data["profiles"])
    }

    fn profile(&self) -> &str {
        self.profiles()
            .get(self.profile)
            .map_or("", |p| txt(&p["key"]))
    }

    fn can_send(&self) -> bool {
        self.composer
            && !self.submitted
            && !self.edit.text.trim().is_empty()
            && !self.profile().is_empty()
    }

    fn feedback(&mut self, heading: &str, message: &str) {
        self.feedback = Some((
            format!("{heading} · {}", message.trim()),
            Instant::now() + Duration::from_secs(6),
        ));
    }

    fn close_attachments(&mut self) -> Option<String> {
        std::mem::take(&mut self.attachments_open)
            .then(|| "a0-tag-compose://attachments-menu-close".into())
    }

    fn submit(&mut self) -> Option<String> {
        if !self.can_send() || self.edit.is_composing() {
            self.focus = Some(QUERY.into());
            return None;
        }
        let query = self.edit.text.replace('\0', "");
        if query.trim().is_empty() || query.chars().count() > MAX_QUERY {
            return None;
        }
        let mut url = Url::parse("a0-tag-compose://submit").ok()?;
        url.query_pairs_mut()
            .append_pair("query", query.trim())
            .append_pair("profile", self.profile());
        self.submitted = true;
        Some(url.into())
    }

    // Return only the fixed local intents understood by service/overlay.
    // A profile label, attachment or service message can never become a URL.
    fn act(&mut self, action: Action) -> Option<String> {
        use Action::*;
        if !self.composer {
            if self.data["interactive"] != true {
                return None;
            }
            return match action {
                Copy if self.data["copyable"] == true => Some("a0-tag-overlay://copy".into()),
                Dismiss | Back => Some("a0-tag-overlay://dismiss".into()),
                _ => None,
            };
        }
        if self.submitted {
            return None;
        }
        let intent = match action {
            Submit => return self.submit(),
            Cancel => "cancel",
            Back if self.profiles_open => {
                self.profiles_open = false;
                self.focus = Some(QUERY.into());
                return None;
            }
            Back if self.attachments_open => {
                self.focus = Some(QUERY.into());
                return self.close_attachments();
            }
            Back => "cancel",
            Profiles => {
                self.profiles_open = true;
                self.focus = Some(format!("tag-profile-{}", self.profile));
                return self.close_attachments();
            }
            Select(index) if self.profiles_open && index < self.profiles().len() => {
                self.profile = index;
                self.profiles_open = false;
                self.focus = Some(QUERY.into());
                return None;
            }
            Attachments if self.attachments_open => return self.close_attachments(),
            Attachments => {
                self.attachments_open = true;
                self.focus = Some("tag-file".into());
                "attachments-menu-open"
            }
            AttachFile if self.attachments_open => "attach-file",
            AttachFolder if self.attachments_open => "attach-folder",
            Clear if !list(&self.attachments).is_empty() => "attachments-clear",
            Voice => {
                self.listening = !self.listening;
                self.voice_status.clear();
                self.feedback = None;
                if self.listening {
                    "microphone"
                } else {
                    "microphone-cancel"
                }
            }
            _ => return None,
        };
        Some(format!("a0-tag-compose://{intent}"))
    }

    fn update(&mut self, view: &str, data: &Value) -> Option<String> {
        if !self.composer || self.submitted {
            return None;
        }
        let error = txt(&data["error"]).trim();
        match view {
            "attachments" => {
                self.attachments = data["items"].clone();
                self.focus = Some(QUERY.into());
                if !error.is_empty() {
                    self.feedback("Attachments", error);
                }
            }
            "closeMenu" => {
                self.attachments_open = false;
                self.profiles_open = false;
            }
            // A canceled recording must never replace or submit typed text,
            // even if an already queued transcription arrives after cancel.
            "microphone" if self.listening => {
                self.listening = false;
                self.voice_status.clear();
                self.focus = Some(QUERY.into());
                if !error.is_empty() {
                    self.feedback("Whisper STT", error);
                    return None;
                }
                self.feedback = None;
                let value = txt(&data["text"]).trim();
                if !value.is_empty() {
                    self.edit = TextEdit::new(value.chars().take(MAX_QUERY).collect::<String>());
                    if data["sendImmediately"] == true {
                        return self.submit();
                    }
                }
            }
            "microphoneStatus" if self.listening => {
                if !error.is_empty() {
                    self.voice_status.clear();
                    self.feedback("Whisper STT", error);
                } else {
                    self.voice_status = txt(&data["message"]).trim().into();
                }
            }
            _ => {}
        }
        None
    }
}

fn emit(s: &State, key: &str, intent: Option<String>) {
    if let Some(url) = intent {
        s.pipe()
            .event("tag.intent", json!({"surface":key,"url":url}));
    }
}

fn act(s: &mut State, key: &str, action: Action) {
    let Some(surface) = s.ui.tag.windows.get_mut(key) else {
        return;
    };
    let close = if matches!(action, Action::Voice | Action::Clear) {
        surface.close_attachments()
    } else {
        None
    };
    let intent = surface.act(action);
    emit(s, key, close);
    emit(s, key, intent);
}

pub(crate) fn render(s: &mut State, key: &str, view: &str, data: &Value) {
    let windows = &mut s.ui.tag.windows;
    if matches!(view, "composer" | "overlay") {
        windows.insert(key.to_owned(), Surface::new(view == "composer", data));
    } else if let Some(surface) = windows.get_mut(key) {
        let intent = surface.update(view, data);
        emit(s, key, intent);
    }
}

pub(super) fn closed(s: &mut State, key: &str) {
    s.ui.tag.windows.remove(key);
}

pub(super) fn poll(s: &mut State, tx: &mut Tx) -> bool {
    let Some(key) = tx.window_key().and_then(|id| s.document_key(id)) else {
        return false;
    };
    let Some(surface) = s.ui.tag.windows.get_mut(key) else {
        return false;
    };
    let mut changed = false;
    if let Some((_, until)) = &surface.feedback {
        let remaining = until.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            surface.feedback = None;
            changed = true;
        } else {
            tx.wake_after(remaining);
        }
    }
    if let Some(focus) = surface.focus.take() {
        tx.focus(focus, false);
        changed = true;
    }
    changed
}

pub(super) fn on_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let Some(key) = tx.window_key().and_then(|id| s.document_key(id)) else {
        return false;
    };
    let Some(surface) = s.ui.tag.windows.get(key) else {
        return false;
    };
    if surface.edit.is_composing() {
        return false;
    }
    match ev.key {
        Key::Escape => act(s, key, Action::Back),
        Key::Down | Key::Up if surface.profiles_open => {
            let count = surface.profiles().len();
            if count == 0 {
                return false;
            }
            let current = tx
                .focused()
                .and_then(|id| id.strip_prefix("tag-profile-")?.parse::<usize>().ok())
                .unwrap_or(surface.profile);
            let step = if ev.key == Key::Down { 1 } else { count - 1 };
            tx.focus(format!("tag-profile-{}", (current + step) % count), true);
        }
        _ => return false,
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn composer() -> Surface {
        Surface::new(
            true,
            &json!({
                "profiles":[{"key":"dev","label":"Developer"},{"key":"writer","label":"Writer"}],
                "selectedProfile":"writer"
            }),
        )
    }

    #[test]
    fn submission_keeps_query_data_out_of_the_intent_and_never_includes_paths() {
        let mut c = composer();
        assert_eq!(c.profile(), "writer");
        assert!(c.act(Action::Submit).is_none());
        assert!(c.act(Action::Profiles).is_none());
        assert!(c.act(Action::Select(0)).is_none());
        assert_eq!(c.profile(), "dev");
        c.update(
            "attachments",
            &json!({"items":[{"kind":"file","label":"demo.txt"}]}),
        );
        c.edit = TextEdit::new("  A&B? #中\nprofile=other  ");
        let raw = c.act(Action::Submit).unwrap();
        assert!(raw.starts_with("a0-tag-compose://submit?"));
        let url = Url::parse(&raw).unwrap();
        let pairs: Vec<_> = url.query_pairs().collect();
        assert_eq!(pairs.len(), 2);
        assert_eq!(&pairs[0].0, "query");
        assert_eq!(&pairs[0].1, "A&B? #中\nprofile=other");
        assert_eq!(&pairs[1].0, "profile");
        assert_eq!(&pairs[1].1, "dev");
        assert!(c.act(Action::Submit).is_none());
    }

    #[test]
    fn voice_requires_an_active_recording_and_explicit_auto_send() {
        let mut c = composer();
        c.edit = TextEdit::new("typed");
        assert_eq!(
            c.act(Action::Voice).as_deref(),
            Some("a0-tag-compose://microphone")
        );
        assert_eq!(
            c.act(Action::Voice).as_deref(),
            Some("a0-tag-compose://microphone-cancel")
        );
        assert!(
            c.update("microphone", &json!({"text":"late","sendImmediately":true}))
                .is_none()
        );
        assert_eq!(c.edit.text, "typed");
        c.act(Action::Voice);
        assert!(
            c.update("microphone", &json!({"text":"中".repeat(2050)}))
                .is_none()
        );
        assert_eq!(c.edit.text.chars().count(), MAX_QUERY);
        c.act(Action::Voice);
        let sent = c.update("microphone", &json!({"text":"go","sendImmediately":true}));
        assert_eq!(
            sent.as_deref(),
            Some("a0-tag-compose://submit?query=go&profile=writer")
        );
    }

    #[test]
    fn escape_unwinds_menus_and_only_copyable_results_can_request_copy() {
        let mut c = composer();
        c.act(Action::Attachments);
        assert_eq!(
            c.act(Action::Back).as_deref(),
            Some("a0-tag-compose://attachments-menu-close")
        );
        assert_eq!(
            c.act(Action::Back).as_deref(),
            Some("a0-tag-compose://cancel")
        );
        assert!(c.act(Action::Copy).is_none());
        let mut result = Surface::new(false, &json!({"interactive":true,"copyable":true}));
        assert_eq!(
            result.act(Action::Copy).as_deref(),
            Some("a0-tag-overlay://copy")
        );
        assert!(result.act(Action::Voice).is_none());
        let mut toast = Surface::new(false, &json!({"interactive":false,"copyable":false}));
        assert!(toast.act(Action::Copy).is_none());
        assert!(toast.act(Action::Dismiss).is_none());
    }
}
