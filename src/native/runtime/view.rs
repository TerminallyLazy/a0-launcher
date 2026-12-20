use super::*;
use rune::Icon;

static DEVICE: Icon = Icon {
    name: "runtime-local",
    view: 24.,
    body: r#"<path d="M4 4h16a1 1 0 0 1 1 1v11H3V5a1 1 0 0 1 1-1ZM2 19h20M9 13l2-2-2-2m4 4h2" stroke="currentColor" fill="none" stroke-linecap="round" stroke-linejoin="round" stroke-width="1.7"/>"#,
};
static REMOTE: Icon = Icon {
    name: "runtime-remote",
    view: 24.,
    body: r#"<path d="m9 15 6-6m-4-2 2-2a4.25 4.25 0 1 1 6 6l-2 2m-4 4-2 2a4.25 4.25 0 0 1-6-6l2-2" stroke="currentColor" fill="none" stroke-linecap="round" stroke-linejoin="round" stroke-width="1.8"/>"#,
};
static CHECK: Icon = Icon {
    name: "runtime-check",
    view: 24.,
    body: r#"<path d="m5 12 4 4 10-10" stroke="currentColor" fill="none" stroke-linecap="round" stroke-linejoin="round" stroke-width="2.7"/>"#,
};

pub(super) fn welcome(s: &State, w: f32) -> El {
    let compact = w < 478.;
    let width = if compact { w } else { (w - 12.) / 2. };
    let mut body = if compact { col() } else { row() };
    for local in [true, false] {
        let (name, title, copy, cta, icon_ref, ink, action) = if local {
            (
                "local",
                "Run on this computer",
                "Set up a local runtime and create your first Agent Zero Instance.",
                "Set up local Instance",
                &DEVICE,
                BLUE,
                choose_local as fn(&mut State),
            )
        } else {
            (
                "remote",
                "Already hosting Agent Zero?",
                "Add its URL to connect to an existing Instance. No local setup is needed.",
                "Add remote Instance",
                &REMOTE,
                GREEN,
                choose_remote as fn(&mut State),
            )
        };
        let mut card = col()
            .w(width)
            .padding(16.)
            .gap(12.)
            .radius(11.)
            .fill(Color::srgb(0x191b20))
            .border(1., Color::srgb(LINE))
            .child(
                row()
                    .size(40., 40.)
                    .center()
                    .radius(10.)
                    .fill(Color::srgb(ink).alpha(0.12))
                    .child(icon(icon_ref, 24.).color(Color::srgb(ink)).a11y_hidden()),
            )
            .child(label(title, 16., 610., WHITE).w(width - 34.).wrap())
            .child(note(copy));
        if !compact {
            card = card.h(248.).child(spacer());
        }
        card = card.child(
            button(
                format!("welcome-{name}"),
                cta,
                Style::Normal,
                !s.ui.runtime.pending,
                action,
            )
            .w_full(),
        );
        body = body.child(card);
    }
    body.w(w).gap(12.)
}

fn checkpoint(status: &str) -> El {
    let color = match status {
        "done" => GREEN,
        "failed" => RED,
        "current" | "running" => BLUE,
        _ => GRAY,
    };
    let node = row().size(18., 18.).center().radius(9.).a11y_hidden();
    match status {
        "done" => node
            .fill(Color::srgb(color).alpha(0.12))
            .child(icon(&CHECK, 16.).color(Color::srgb(color))),
        "failed" => node
            .fill(Color::srgb(color).alpha(0.14))
            .child(label("!", 13., 680., color)),
        _ => node.child(
            el().size(8., 8.)
                .radius(4.)
                .fill(Color::srgb(color).alpha(if status == "pending" { 0.34 } else { 1. })),
        ),
    }
}

fn checklist(s: &State) -> El {
    let m = &s.ui.runtime;
    let control = row()
        .w_full()
        .key("runtime-details")
        .role("button")
        .label("See more")
        .checked(m.expanded)
        .h(32.)
        .gap(8.)
        .center_y()
        .radius(6.)
        .focusable(true)
        .focus_ring(2., 1., Color::srgb(BLUE))
        .hover(Color::srgb(0x2a2d33))
        .on_press(|s: &mut State, _: &mut Tx| s.ui.runtime.expanded = !s.ui.runtime.expanded)
        .child(label(if m.expanded { "−" } else { "+" }, 16., 510., GRAY).a11y_hidden())
        .child(label(
            if m.expanded { "See less" } else { "See more" },
            13.,
            550.,
            GRAY,
        ));
    if !m.expanded {
        return control;
    }
    let runtime = &s.ui.data["runtime"];
    let steps = flow::steps(runtime, &m.progress);
    let mut list_view = col()
        .w_full()
        .gap(10.)
        .padding(12.)
        .radius(9.)
        .fill(Color::srgb(0x15171a));
    for step in list(&steps) {
        let status = txt(&step["status"]);
        let title = txt(&step["label"]);
        let color = match status {
            "running" | "current" => WHITE,
            "failed" => RED,
            _ => GRAY,
        };
        list_view = list_view.child(
            row()
                .w_full()
                .gap(9.)
                .center_y()
                .label(format!("{title}, {status}"))
                .child(checkpoint(status))
                .child(label(title, 13., 480., color).grow(1.).shrink().wrap()),
        );
    }
    if !m.running() {
        let packages = list(&runtime["manualPackages"])
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>();
        if !packages.is_empty() {
            list_view = list_view.child(
                note(format!("Packages to install  ·  {}", packages.join(", "))).selectable(true),
            );
        }
        if let Some(command) = runtime["manualCommand"].as_str().filter(|s| !s.is_empty()) {
            list_view = list_view
                .child(label("Manual setup", 12., 550., GRAY))
                .child(
                    label(command, 13., 450., WHITE)
                        .w_full()
                        .wrap_anywhere()
                        .selectable(true),
                );
        }
    }
    col().w_full().gap(6.).child(control).child(list_view)
}

fn guide_link(url: &'static str) -> El {
    row()
        .key("runtime-guide")
        .role("button")
        .label("Open install guide")
        .h(34.)
        .px(13.)
        .center()
        .radius(7.)
        .fill(Color::srgb(0x315fc7))
        .hover(Color::srgb(0x396edb))
        .focusable(true)
        .focus_ring(2., 1., Color::srgb(BLUE))
        .on_press(move |s: &mut State, tx: &mut Tx| {
            if s.smoke_pass.is_none() && tx.open_url(url).is_err() {
                problem(s, "Could not open the installation guide in your browser.");
            }
        })
        .child(label("Open install guide", 13., 570., WHITE).a11y_hidden())
}

fn footer(s: &State) -> El {
    let mut row = row().w_full().gap(8.).center_y();
    if dismissible(s) {
        row = row.child(button(
            "runtime-close",
            "Close",
            Style::Quiet,
            true,
            dismiss,
        ));
    } else if can_choose(s) {
        row = row.child(button("runtime-back", "Back", Style::Quiet, true, back));
    }
    row.child(spacer())
}

pub(super) fn setup(s: &State, w: f32) -> El {
    let m = &s.ui.runtime;
    let data = &s.ui.data;
    let runtime = &data["runtime"];
    let event = &m.progress;
    let failure = event["status"] == "failed";
    let mut body = col().key("runtime-checklist").w_full().gap(14.);
    let detail = flow::detail(runtime, event);
    let mut buttons = footer(s);
    if m.running() {
        let percent = event["progress"]
            .as_f64()
            .filter(|_| event["indeterminate"] != true)
            .map(|v| v.clamp(0., 100.));
        let mut header = row()
            .w_full()
            .gap(8.)
            .center_y()
            .child(label(detail, 14., 530., WHITE).grow(1.).shrink().wrap());
        if let Some(n) = percent {
            header = header.child(label(format!("{n:.0}%"), 13., 520., BLUE));
        }
        body = body.child(header).child(progress::bar(w, percent));
        if event["canCancel"] == true {
            let id = txt(&event["opId"]).to_owned();
            buttons = buttons.child(button(
                "runtime-cancel",
                "Cancel",
                Style::Normal,
                !id.is_empty(),
                move |s| {
                    if s.ui.runtime.progress["opId"] == id
                        && s.ui.runtime.progress["canCancel"] == true
                    {
                        fire(s, "cancel", json!({"opId":id}));
                    }
                },
            ));
        }
        buttons = buttons.child(button(
            "runtime-wait",
            "Continue",
            Style::Primary,
            false,
            |_| {},
        ));
    } else {
        body = body.child(
            label(detail, 14., 460., if failure { RED } else { WHITE })
                .w_full()
                .wrap()
                .selectable(true),
        );
        // A retry may now target a different distribution. Keep its warning
        // visible even when the last operation's error is still on screen.
        if failure && !txt(&runtime["detail"]).is_empty() && runtime["detail"] != event["error"] {
            body = body.child(note(txt(&runtime["detail"])));
        }
        if runtime["requiresAdmin"] == true || runtime["requiresRestart"] == true {
            let text = match (
                runtime["requiresAdmin"] == true,
                runtime["requiresRestart"] == true,
            ) {
                (true, true) => "Setup requires administrator approval and a restart.",
                (true, false) => "Setup requires administrator approval.",
                _ => "Setup requires a restart.",
            };
            body = body.child(note(text));
        }
        let setup = flow::provision_label(runtime).filter(|_| event["status"] != "completed");
        let guide = flow::guide(runtime)
            .filter(|_| matches!(txt(&runtime["state"]), "manual_install" | "unsupported"));
        let primary = if setup.is_some() || guide.is_some() {
            Style::Normal
        } else {
            Style::Primary
        };
        let enabled = !m.pending && s.ui.loading == 0 && !s.ui.busy;
        buttons = buttons.child(button(
            "runtime-refresh",
            if s.ui.loading == 0 {
                "Refresh"
            } else {
                "Checking…"
            },
            primary,
            enabled,
            check_runtime,
        ));
        if let Some(label) = setup {
            let reviewed = crate::service::runtime_target(runtime);
            buttons = buttons.child(button(
                "runtime-provision",
                label,
                Style::Primary,
                enabled,
                move |s| provision(s, &reviewed),
            ));
        } else if let Some(url) = guide {
            buttons = buttons.child(guide_link(url));
        }
    }
    body.child(checklist(s)).child(buttons)
}

pub(super) fn success(s: &State) -> El {
    let m = &s.ui.runtime;
    let data = &s.ui.data;
    let first = m.first(data);
    let options = endpoints(data);
    let selected = selected(&options, &m.endpoint);
    let start = selected.is_some_and(|v| v.startable);
    let mut body = col().key("runtime-success").w_full().gap(13.);
    if m.progress["status"] == "failed" {
        body = body.child(
            label(flow::detail(&data["runtime"], &m.progress), 14., 470., RED)
                .w_full()
                .wrap(),
        );
    }
    body = body.child(
        row()
            .w_full()
            .center_y()
            .gap(9.)
            .child(checkpoint("done"))
            .child(
                label("Agent Zero can run on this computer.", 14., 520., WHITE)
                    .shrink()
                    .wrap(),
            ),
    );
    if let Some(item) = selected {
        let choices = options
            .iter()
            .map(|v| (v.id.clone(), v.label.clone()))
            .collect();
        body=body.child(col().w_full().gap(6.)
            .child(label("Container runtime",13.,580.,WHITE))
            .child(select("runtime-endpoint",&item.id,choices,!m.pending,
                |s,value|s.ui.runtime.endpoint=value).label("Container runtime"))
            .child(note("Launcher remembers this choice. Each runtime has its own images and Instances.")));
    }
    let mut cta = "Continue";
    let mut empty = false;
    if first && !start {
        let choices = versions::first_choices(s);
        let tag = chosen_tag(s, &choices);
        empty = choices.is_empty();
        if empty {
            body = body.child(note(
                "Refresh to check available Versions before creating your first Instance.",
            ));
        } else {
            let installed = versions::downloaded(s, &tag);
            cta = if installed {
                "Run Agent Zero"
            } else {
                "Download Agent Zero"
            };
            body = body.child(
                col()
                    .w_full()
                    .gap(6.)
                    .child(label("Version", 13., 580., WHITE))
                    .child(
                        select("runtime-version", &tag, choices, !m.pending, |s, value| {
                            s.ui.runtime.tag = value
                        })
                        .label("Version"),
                    )
                    .child(note(if installed {
                        "Agent Zero is already downloaded. Choose how to run your first Instance."
                    } else {
                        "Review your first Instance settings before the download starts."
                    })),
            );
        }
    }
    if start {
        cta = "Start Docker Desktop";
    }
    let enabled = !s.ui.busy && !m.pending;
    let button = if empty {
        button(
            "runtime-refresh",
            "Refresh",
            Style::Primary,
            enabled && s.ui.loading == 0,
            check_runtime,
        )
    } else {
        button(
            "runtime-continue",
            if m.pending { "Checking…" } else { cta },
            Style::Primary,
            enabled,
            advance,
        )
    };
    body.child(footer(s).child(button))
}
