//! Shared Rune controls. Input models survive redraws, including an inventory
//! refresh while the user is editing. Secret fields use Rune's secure model.
use super::*;
use rune::{ScrollSpec, TextEdit, text_input};

pub(super) const WHITE: u32 = 0xf4f4f4;
pub(super) const GRAY: u32 = 0xb5b9c3;
pub(super) const LINE: u32 = 0x303339;
pub(super) const BG: u32 = 0x131313;
pub(super) const PANEL: u32 = 0x1b1d22;
pub(super) const BLUE: u32 = 0x9abaef;
pub(super) const GREEN: u32 = 0x68d89f;
pub(super) const RED: u32 = 0xff9ba6;
pub(super) const AMBER: u32 = 0xefbd70;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Style {
    Normal,
    Primary,
    Danger,
    Quiet,
    Selected,
}

pub(super) fn label(value: impl Into<String>, size: f32, weight: f32, rgb: u32) -> El {
    text(value.into())
        .font(TextStyle::new(size, weight))
        .color(Color::srgb(rgb))
}

pub(super) fn note(value: impl Into<String>) -> El {
    label(value, 13., 430., GRAY).w_full().wrap()
}

pub(super) fn heading(value: impl Into<String>) -> El {
    label(value, 22., 700., WHITE).role("heading")
}

pub(super) fn subheading(value: impl Into<String>) -> El {
    label(value, 14., 600., WHITE).role("heading")
}

pub(super) fn panel() -> El {
    col()
        .w_full()
        .padding(16.)
        .gap(12.)
        .radius(12.)
        .fill(Color::srgb(PANEL))
        .border(1., Color::srgb(LINE))
}

pub(super) fn scroll(key: impl Into<String>, body: El, w: f32, h: f32) -> El {
    col()
        .key(key.into())
        .size(w.max(1.), h.max(1.))
        .scroll(ScrollSpec::default())
        .child(body)
}

pub(super) fn button(
    key: impl Into<String>,
    title: impl Into<String>,
    style: Style,
    enabled: bool,
    press: impl Fn(&mut State) + 'static,
) -> El {
    let title = title.into();
    let (base, hover, fg) = match style {
        Style::Normal => (0x2b2e33, 0x383c45, WHITE),
        Style::Primary => (0x315fc7, 0x396edb, 0xffffff),
        Style::Danger => (0x42262d, 0x572f39, RED),
        Style::Quiet => (0x000000, 0x2a2d34, GRAY),
        Style::Selected => (0x233451, 0x2b4468, 0xe4edff),
    };
    let mut b = row()
        .key(key.into())
        .role("button")
        .label(title.clone())
        .h(34.)
        .px(13.)
        .center()
        .radius(7.)
        .focus_ring(2., 1., Color::srgb(BLUE))
        .child(label(title, 13., 570., fg).truncate().a11y_hidden());
    if style != Style::Quiet {
        b = b.fill(Color::srgb(base));
    }
    if style == Style::Selected {
        b = b.checked(true);
    }
    if enabled {
        b.focusable(true)
            .hover(Color::srgb(hover))
            .press(Color::srgb(base).alpha(0.75))
            .on_press(move |s: &mut State, _: &mut Tx| press(s))
    } else {
        b.disabled(true).opacity(0.53)
    }
}

pub(super) fn toggle(
    key: impl Into<String>,
    title: impl Into<String>,
    active: bool,
    enabled: bool,
    change: impl Fn(&mut State, bool) + 'static,
) -> El {
    let title = title.into();
    let lamp = row()
        .size(37., 22.)
        .radius(11.)
        .fill(Color::srgb(if active { 0x366cd9 } else { 0x484b51 }))
        .child(
            el().absolute(if active { 18. } else { 3. }, 3.)
                .size(16., 16.)
                .radius(8.)
                .fill(Color::WHITE),
        );
    let b = row()
        .key(key.into())
        .role("switch")
        .label(title.clone())
        .checked(active)
        .w_full()
        .center_y()
        .gap(10.)
        .min_h(30.)
        .radius(6.)
        .focus_ring(2., 1., Color::srgb(BLUE))
        .child(
            label(title, 13., 540., WHITE)
                .grow(1.)
                .shrink()
                .wrap()
                .a11y_hidden(),
        )
        .child(lamp.a11y_hidden());
    if enabled {
        b.focusable(true)
            .on_press(move |s: &mut State, _: &mut Tx| change(s, !active))
    } else {
        b.disabled(true).opacity(0.58)
    }
}

fn input(
    s: &State,
    key: String,
    value: &str,
    hint: &str,
    secret: bool,
    multiline: bool,
    change: impl Fn(&mut State, String) + 'static,
) -> El {
    let mut cache = s.ui.edits.borrow_mut();
    let edit = cache.entry(key.clone()).or_default();
    if edit.text != value || edit.is_secure() != secret {
        *edit = TextEdit::new(value);
        edit.set_secure(secret);
    }
    let access = key.clone();
    let mut widget = text_input(edit, TextStyle::new(13.5, 420.).lh(19.))
        .key(key.clone())
        .label(hint.to_owned())
        .color(Color::srgb(WHITE))
        .placeholder(hint.to_string(), Color::srgb(0x999fa9))
        .w_full()
        .px(11.)
        .radius(7.)
        .fill(Color::srgb(0x131416))
        .border(1., Color::srgb(0x393c43))
        .focus_ring(1., 0., Color::srgb(0x5086eb))
        .on_edit_opt(move |s: &mut State| s.ui.edits.get_mut().get_mut(&access))
        .on_input_change(move |s: &mut State, _: &mut Tx| {
            let Some(next) = s.ui.edits.get_mut().get(&key).map(|e| e.text.clone()) else {
                return;
            };
            change(s, next);
        });
    if multiline {
        widget = widget.h(160.).py(9.).return_inserts_newline(true);
    } else {
        widget = widget.h(36.).single_line().align_y(rune::Align::Center);
    }
    if secret { widget.secure() } else { widget }
}

pub(super) fn field(
    s: &State,
    key: impl Into<String>,
    value: &str,
    hint: &str,
    secret: bool,
    change: impl Fn(&mut State, String) + 'static,
) -> El {
    input(s, key.into(), value, hint, secret, false, change)
}

pub(super) fn editor(
    s: &State,
    key: impl Into<String>,
    value: &str,
    hint: &str,
    change: impl Fn(&mut State, String) + 'static,
) -> El {
    input(s, key.into(), value, hint, false, true, change)
}

type Selection = std::rc::Rc<dyn Fn(&mut State, String)>;

pub(super) struct Choices {
    pub(super) current: String,
    pub(super) options: Vec<(String, String)>,
    pub(super) filter: String,
    pub(super) action: Selection,
}

pub(super) fn select(
    key: impl Into<String>,
    current: &str,
    choices: Vec<(String, String)>,
    enabled: bool,
    change: impl Fn(&mut State, String) + 'static,
) -> El {
    let current = current.to_owned();
    let title = choices
        .iter()
        .find(|(v, _)| *v == current)
        .map(|(_, v)| v.clone())
        .unwrap_or_else(|| {
            if current.is_empty() {
                "Choose…".into()
            } else {
                current.clone()
            }
        });
    let change: Selection = std::rc::Rc::new(change);
    let b = row()
        .w_full()
        .key(key.into())
        .role("button")
        .label(title.clone())
        .h(36.)
        .px(11.)
        .center_y()
        .gap(8.)
        .radius(7.)
        .fill(Color::srgb(0x22252b))
        .border(1., Color::srgb(0x3a3d45))
        .focus_ring(2., 1., Color::srgb(BLUE))
        .child(
            label(title, 13., 510., WHITE)
                .grow(1.)
                .shrink()
                .truncate()
                .a11y_hidden(),
        )
        .child(label("⌄", 15., 500., GRAY).a11y_hidden());
    if !enabled || choices.is_empty() {
        return b.disabled(true).opacity(0.6);
    }
    b.focusable(true)
        .hover(Color::srgb(0x30343c))
        .on_press(move |s: &mut State, _: &mut Tx| {
            s.ui.choices = Some(Choices {
                current: current.clone(),
                options: choices.clone(),
                filter: String::new(),
                action: change.clone(),
            });
        })
}
