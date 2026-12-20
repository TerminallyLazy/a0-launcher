use super::*;

fn dismissible(s: &State, route: &str) -> bool {
    match route {
        "access.open" => !access::saving(s),
        "versions.create" | "versions.run" => !versions::saving(s),
        _ if route.starts_with("runtime.") => runtime::dismissible(s),
        _ if route.starts_with("inventory.") => !inventory::saving(s),
        _ => true,
    }
}

pub(super) fn back(s: &mut State) {
    if s.ui.choices.take().is_some() || s.ui.confirm.take().is_some() {
        return;
    }
    if progress::visible(s) && s.ui.owner.is_empty() {
        progress::background(s);
    } else {
        if !dismissible(s, &s.ui.modal) {
            return;
        }
        if !inventory::cancel_first_run(s) {
            dismiss(s);
        }
    }
}

fn picker(s: &State, p: &Choices, h: f32) -> El {
    let mut body = col().w_full().gap(7.);
    if p.options.len() > 8 {
        body = body.child(
            field(
                s,
                "picker-filter",
                &p.filter,
                "Search options",
                false,
                |s, v| {
                    if let Some(p) = &mut s.ui.choices {
                        p.filter = v
                    }
                },
            )
            .autofocus(),
        );
    }
    let q = p.filter.trim().to_lowercase();
    let mut count = 0;
    for (id, display) in &p.options {
        if !q.is_empty() && !display.to_lowercase().contains(&q) && !id.to_lowercase().contains(&q)
        {
            continue;
        }
        let value = id.clone();
        let checked = id == &p.current;
        body = body.child(
            button(
                format!("option-{count}"),
                display.as_str(),
                if checked {
                    Style::Selected
                } else {
                    Style::Normal
                },
                true,
                move |s| {
                    if let Some(p) = s.ui.choices.take() {
                        (p.action)(s, value.clone());
                    }
                },
            )
            .w_full(),
        );
        count += 1;
    }
    if count == 0 {
        body = body.child(note("No matching options"))
    }
    body.max_h(h.max(90.)).scroll(rune::ScrollSpec::default())
}

fn confirm(c: &Confirmation) -> El {
    col().w_full().gap(16.).child(note(&c.body)).child(
        row()
            .w_full()
            .gap(8.)
            .child(spacer())
            .child(button("decline", "Cancel", Style::Normal, true, |s| {
                s.ui.confirm = None
            }))
            .child(button(
                "accept",
                &c.ok,
                if c.danger {
                    Style::Danger
                } else {
                    Style::Primary
                },
                true,
                |s| {
                    if let Some(c) = s.ui.confirm.take() {
                        (c.action)(s);
                    }
                },
            )),
    )
}

const NOTICE_HEIGHT: f32 = 70.;

fn notification(n: &Notice) -> El {
    row()
        .w_full()
        .center_y()
        .gap(10.)
        .px(12.)
        .py(8.)
        .role(if n.error { "alert" } else { "status" })
        .fill(Color::srgb(if n.error { 0x382127 } else { 0x20324a }))
        .radius(8.)
        .child(
            col()
                .key("notice-text")
                .grow(1.)
                .shrink()
                // Allow for 8 px inside the notice and 4 px outside on each side.
                .max_h(NOTICE_HEIGHT - 24.)
                .scroll(rune::ScrollSpec::default())
                .child(
                    label(&n.text, 13., 500., if n.error { RED } else { 0xe4ebfa })
                        .w_full()
                        .wrap_anywhere(),
                ),
        )
        .child(button("close-notice", "Dismiss", Style::Quiet, true, |s| {
            s.ui.notice = None
        }))
}

pub(crate) fn overlay(s: &State, key: &str, w: f32, h: f32) -> El {
    if !blocking(s, key) {
        if key != MAIN || !active(s).is_empty() {
            return el();
        }
        if let Some(n) = &s.ui.notice {
            return row()
                .absolute((w - 504.) / 2., h - 92.)
                .w(504.)
                .child(notification(n));
        }
        return progress::banner(s, w, h);
    }
    let overlay = col()
        .absolute(0., 0.)
        .size(w, h)
        .center()
        .fill(Color::srgb(0).alpha(0.52));
    if detached_form(s, key) {
        return overlay.child(
            panel()
                .w(380.)
                .child(subheading("Continue in the Instance window"))
                .child(note("An Instance is being edited in a detached window."))
                .child(button(
                    "focus-owner",
                    "Show window",
                    Style::Primary,
                    true,
                    |s| s.focus(&s.ui.owner),
                )),
        );
    }
    let progress = key == MAIN && progress::visible(s);
    let is_choice = s.ui.choices.is_some();
    let (title, width, route) = if let Some(c) = &s.ui.confirm {
        (c.title.as_str(), 454., "confirm")
    } else if is_choice {
        ("Choose an option", 425., "choices")
    } else if progress {
        (progress::title(s), 600., "operation")
    } else {
        (
            s.ui.modal_title.as_str(),
            s.ui.modal_width,
            s.ui.modal.as_str(),
        )
    };
    let width = width.min(w - 36.);
    let pad = if h < 680. { 15. } else { 20. };
    let inner = width - 2. * pad;
    let height = h - 2. * pad - 84.;
    let content = if let Some(c) = &s.ui.confirm {
        confirm(c)
    } else if let Some(p) = &s.ui.choices {
        picker(s, p, height)
    } else if progress {
        progress::dialog(s, inner, height)
    } else {
        match route.split('.').next().unwrap_or_default() {
            "inventory" => inventory::dialog(s, inner, height),
            "versions" => versions::dialog(s, inner, height),
            "access" => access::dialog(s, inner, height),
            "settings" | "advanced" => settings::dialog(s, inner, height),
            "runtime" => runtime::dialog(s, inner, height),
            _ => note("This window is no longer available."),
        }
    };
    let mut header = row().h(51.).w_full().px(pad).center_y().gap(8.).child(
        label(title, 17., 650., WHITE)
            .role("heading")
            .grow(1.)
            .shrink()
            .truncate(),
    );
    if !progress && dismissible(s, route) {
        header = header.child(
            button("close-sheet", "×", Style::Quiet, true, back)
                .label("Close")
                .w(36.),
        );
    }
    let mut sheet = col()
        .key(format!("sheet-{route}"))
        .w(width)
        .max_h(h - 32.)
        .role("dialog")
        .label(title.to_owned())
        .modal(false, back)
        .radius(14.)
        .fill(Color::srgb(PANEL))
        .border(1., Color::srgb(0x41454e))
        .shadow(10., 32., Color::srgb(0).alpha(0.35))
        .child(header)
        .child(el().w_full().h(1.).fill(Color::srgb(LINE)));
    let has_notice = s.ui.notice.is_some() && !is_choice && s.ui.confirm.is_none();
    if has_notice && let Some(n) = &s.ui.notice {
        sheet = sheet.child(row().w_full().px(pad).py(4.).child(notification(n)));
    }
    let max_h = (height + pad * 2. - if has_notice { NOTICE_HEIGHT } else { 0. }).max(120.);
    let wrap = col()
        .key(format!("body-{route}"))
        .w_full()
        .max_h(max_h)
        .scroll(rune::ScrollSpec::default())
        .child(col().w_full().padding(pad).child(content));
    overlay.child(sheet.child(wrap))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, Runtime};

    #[test]
    fn long_errors_scroll_without_displacing_dismiss_or_sheet_controls() {
        for in_sheet in [false, true] {
            let mut state = State::default();
            if in_sheet {
                show(&mut state, "settings.new", "New Docker file", 440.);
            }
            problem(&mut state, "Download failed.\n".repeat(30));
            let mut ui = Runtime::new(
                state,
                |s, _| el().size(800., 600.).child(overlay(s, MAIN, 800., 600.)),
                (800., 600.),
                Env::new(true, 1.),
            );
            ui.set_wheel_glide(false);
            ui.frame(0.);
            let (x, y) = ui.find("notice-text").unwrap();
            ui.wheel(x, y, -60.);
            ui.frame(0.1);
            assert!(ui.scroll_offset_f64("notice-text").unwrap().1 > 0.);
            if in_sheet {
                assert!(ui.find("developer-cancel").unwrap().1 < 600.);
            }
            ui.click("close-notice");
            assert!(ui.state.ui.notice.is_none());
        }
    }
}
