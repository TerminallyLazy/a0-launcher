use super::*;
use rune::Icon;

static MIC: Icon = Icon {
    name: "tag-microphone",
    view: 24.,
    body: r#"<g stroke="currentColor" stroke-width="1.8" fill="none" stroke-linecap="round"><rect x="9" y="2" width="6" height="13" rx="3"/><path d="M5 10v2a7 7 0 0 0 14 0v-2M12 19v3M9 22h6"/></g>"#,
};
static STOP: Icon = Icon {
    name: "tag-stop",
    view: 24.,
    body: r#"<rect x="5" y="5" width="14" height="14" rx="3" fill="currentColor"/>"#,
};
static CLIP: Icon = Icon {
    name: "tag-clip",
    view: 24.,
    body: r#"<path d="M8 12 15 5a4 4 0 0 1 6 6L12 20a6 6 0 0 1-9-9l9-9M7 15a2 2 0 0 0 3 3L18 10" stroke="currentColor" stroke-width="1.8" fill="none" stroke-linecap="round"/>"#,
};
static CLOSE: Icon = Icon {
    name: "tag-close",
    view: 24.,
    body: r#"<path d="M6 6l12 12M18 6 6 18" stroke="currentColor" stroke-width="2" stroke-linecap="round"/>"#,
};

fn logo(s: &State, size: f32) -> El {
    let badge = row()
        .size(size, size)
        .radius(size * 0.2)
        .center()
        .fill(Color::srgb(0x000217))
        .a11y_hidden();
    if let Some(image) = &s.splash.logo {
        badge.child(el().size(size, size).pixels(image.pixels()))
    } else {
        badge.child(label("@", 15., 630., WHITE))
    }
}

fn invoke(key: &str, action: Action) -> impl Fn(&mut State) + 'static {
    let key = key.to_owned();
    move |s| act(s, &key, action)
}

fn tool(
    key: &str,
    id: &str,
    title: &str,
    image: &'static Icon,
    action: Action,
    active: bool,
) -> El {
    let send = invoke(key, action);
    let (fg, bg) = if active && matches!(action, Action::Voice) {
        (RED, 0x4a282e)
    } else if active {
        (BLUE, 0x233451)
    } else {
        (WHITE, 0x2b2e33)
    };
    let mut button = row()
        .key(id.to_owned())
        .role("button")
        .label(title.to_owned())
        .focusable(true)
        .focus_ring(2., 1., Color::srgb(BLUE))
        .size(32., 32.)
        .center()
        .radius(8.)
        .fill(Color::srgb(bg))
        .hover(Color::srgb(0x3b4048))
        .press(Color::srgb(LINE))
        .child(icon(image, 18.).color(Color::srgb(fg)).a11y_hidden())
        .on_press(move |s: &mut State, _: &mut Tx| send(s));
    if matches!(action, Action::Attachments | Action::Voice) {
        button = button.checked(active);
    }
    button
}

fn profiles(key: &str, surface: &Surface, width: f32, height: f32) -> El {
    let mut items = col()
        .w_full()
        .gap(4.)
        .role("listbox")
        .label("Agent profiles");
    for (i, profile) in surface.profiles().iter().enumerate() {
        let current = surface.profile == i;
        let title = format!("{}    @a0.{}", txt(&profile["label"]), txt(&profile["key"]));
        items = items.child(
            button(
                format!("tag-profile-{i}"),
                title,
                if current {
                    Style::Selected
                } else {
                    Style::Quiet
                },
                true,
                invoke(key, Action::Select(i)),
            )
            .role("option")
            .a11y_selected(current)
            .w_full()
            .h(30.),
        );
    }
    col()
        .key("tag-profile-picker")
        .size(width, height)
        .gap(8.)
        .child(
            row()
                .w_full()
                .center_y()
                .h(32.)
                .child(label("Choose a profile", 15., 620., WHITE).role("heading"))
                .child(spacer())
                .child(
                    button(
                        "tag-back",
                        "Back",
                        Style::Normal,
                        true,
                        invoke(key, Action::Back),
                    )
                    .h(30.),
                ),
        )
        .child(scroll("tag-profiles", items, width, (height - 40.).max(1.)))
}

fn attachments_menu(key: &str) -> El {
    row()
        .key("tag-attachments-menu")
        .w_full()
        .h(92.)
        .center_y()
        .gap(10.)
        .child(button(
            "tag-file",
            "Attach files",
            Style::Selected,
            true,
            invoke(key, Action::AttachFile),
        ))
        .child(button(
            "tag-folder",
            "Attach folders",
            Style::Selected,
            true,
            invoke(key, Action::AttachFolder),
        ))
        .child(label("Up to 16 files or folders", 12., 470., GRAY))
        .child(spacer())
        .child(button(
            "tag-back",
            "Cancel",
            Style::Quiet,
            true,
            invoke(key, Action::Back),
        ))
}

fn header(s: &State, key: &str, surface: &Surface) -> El {
    let selected = surface
        .profiles()
        .get(surface.profile)
        .and_then(|p| p["label"].as_str())
        .unwrap_or("Choose profile");
    let profile = format!("{selected}   ⌄");
    row()
        .key("tag-header")
        .window_drag_only()
        .w_full()
        .center_y()
        .gap(9.)
        .h(32.)
        .child(logo(s, 28.))
        .child(label("A0 Tag", 15., 660., WHITE))
        .child(
            button(
                "tag-profile",
                profile,
                Style::Normal,
                true,
                invoke(key, Action::Profiles),
            )
            .h(30.)
            .shrink()
            .label(format!("Choose profile, currently {}", surface.profile())),
        )
        .child(spacer())
        .child(tool(
            key,
            "tag-cancel",
            "Cancel request",
            &CLOSE,
            Action::Cancel,
            false,
        ))
}

fn query(key: &str, surface: &Surface, h: f32) -> El {
    let id = key.to_owned();
    let focus = id.clone();
    let send = invoke(key, Action::Submit);
    rune::text_input(&surface.edit, TextStyle::new(15., 440.).lh(20.))
        .key(QUERY)
        .label("A0 Tag request")
        .max_len(MAX_QUERY)
        .w_full()
        .h(h.max(1.))
        .padding(11.)
        .radius(9.)
        .fill(Color::srgb(BG))
        .color(Color::srgb(WHITE))
        .border(1., Color::srgb(0x3b4048))
        .focus_ring(1., 0., Color::srgb(0x5688dc))
        .placeholder("Ask Agent Zero…", Color::srgb(0x9ba2ad))
        .autofocus()
        .on_edit_opt(move |s: &mut State| s.ui.tag.windows.get_mut(&id).map(|m| &mut m.edit))
        .on_focus_change(move |s: &mut State, focused, _: &mut Tx| {
            if focused && let Some(surface) = s.ui.tag.windows.get_mut(&focus) {
                let close = surface.close_attachments();
                emit(s, &focus, close);
            }
        })
        .on_submit(move |s: &mut State, _: &mut Tx| send(s))
}

fn attachment_summary(items: &[Value]) -> String {
    let Some(first) = items.first() else {
        return String::new();
    };
    let mut name = txt(&first["label"]).to_owned();
    if first["kind"] == "folder" {
        name.push('/');
    }
    if items.len() > 1 {
        name.push_str(&format!("  +{}", items.len() - 1));
    }
    name
}

fn footer(key: &str, surface: &Surface, w: f32) -> El {
    let active = surface.listening;
    let attachments = list(&surface.attachments);
    let mut controls = row()
        .key("tag-footer")
        .w_full()
        .center_y()
        .gap(8.)
        .h(34.)
        .child(tool(
            key,
            "tag-attach",
            "Attach files or folders",
            &CLIP,
            Action::Attachments,
            surface.attachments_open,
        ))
        .child(tool(
            key,
            "tag-voice",
            if active {
                "Stop voice input"
            } else {
                "Start voice input"
            },
            if active { &STOP } else { &MIC },
            Action::Voice,
            active,
        ));
    let (message, color) = if let Some((notice, _)) = &surface.feedback {
        (notice.clone(), AMBER)
    } else if active {
        let status = if surface.voice_status.is_empty() {
            "Listening…"
        } else {
            &surface.voice_status
        };
        (status.to_owned(), BLUE)
    } else if !attachments.is_empty() {
        (attachment_summary(attachments), WHITE)
    } else {
        (
            "Return to send   ·   Shift + Return for a new line".into(),
            GRAY,
        )
    };
    if surface.feedback.is_some() || active {
        let detail = label(message, 12., 470., color)
            .w_full()
            .wrap_anywhere()
            .role("status");
        controls = controls.child(scroll("tag-notice", detail, (w - 170.).max(1.), 32.));
    } else {
        controls = controls.child(label(message, 12., 480., color).truncate().shrink());
        if !attachments.is_empty() {
            controls = controls.child(
                button(
                    "tag-clear",
                    "Clear",
                    Style::Quiet,
                    true,
                    invoke(key, Action::Clear),
                )
                .label("Clear attachments"),
            );
        }
    }
    controls.child(spacer()).child(
        button(
            "tag-send",
            "Send",
            Style::Primary,
            surface.can_send(),
            invoke(key, Action::Submit),
        )
        .px(19.),
    )
}

fn result(s: &State, key: &str, data: &Value, w: f32, h: f32) -> El {
    let color = match txt(&data["kind"]) {
        "success" => GREEN,
        "warning" => AMBER,
        "error" => RED,
        _ => BLUE,
    };
    let interactive = data["interactive"] == true;
    let mut body = col().size(w, h).gap(8.).child(
        row()
            .w_full()
            .gap(8.)
            .center_y()
            .h(25.)
            .child(logo(s, 24.))
            .child(
                label(txt(&data["title"]), 15., 650., WHITE)
                    .role("heading")
                    .truncate()
                    .shrink(),
            )
            .child(spacer())
            .child(
                el().size(7., 7.)
                    .radius(4.)
                    .fill(Color::srgb(color))
                    .a11y_hidden(),
            ),
    );
    let content = label(txt(&data["message"]), 13., 440., 0xd6dce6)
        .w_full()
        .wrap_anywhere()
        .selectable(interactive)
        .role("status");
    body = body.child(scroll(
        "tag-result",
        content,
        w,
        (h - if interactive { 75. } else { 33. }).max(1.),
    ));
    if interactive {
        let mut controls = row().h(34.).w_full().gap(8.).center_y().child(spacer());
        if data["copyable"] == true {
            controls = controls.child(button(
                "tag-copy",
                "Copy",
                Style::Primary,
                true,
                invoke(key, Action::Copy),
            ));
        }
        body = body.child(controls.child(button(
            "tag-dismiss",
            "Dismiss",
            Style::Normal,
            true,
            invoke(key, Action::Dismiss),
        )));
    }
    body
}

pub(crate) fn view(s: &State, key: &str, w: f32, h: f32) -> El {
    let shell = col()
        .size(w, h)
        .padding(12.)
        .gap(8.)
        .fill(Color::srgb(PANEL))
        .border(1., Color::srgb(LINE));
    let Some(surface) = s.ui.tag.windows.get(key) else {
        return shell;
    };
    let width = (w - 24.).max(1.);
    let height = (h - 24.).max(1.);
    if !surface.composer {
        return shell.child(result(s, key, &surface.data, width, height));
    }
    if surface.profiles_open {
        return shell.child(profiles(key, surface, width, height));
    }
    let expanded = surface.attachments_open && h >= 250.;
    let mut content = shell;
    if expanded {
        content = content.child(attachments_menu(key));
    }
    let query_h = height - 82. - if expanded { 100. } else { 0. };
    let content = content
        .child(header(s, key, surface))
        .child(query(key, surface, query_h))
        .child(footer(key, surface, width));
    if surface.submitted {
        content.inert()
    } else {
        content
    }
}
