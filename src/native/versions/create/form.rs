use super::*;

fn caption(text: &str) -> El {
    label(text, 13., 580., WHITE)
}

fn divider() -> El {
    el().w_full().h(1.).fill(Color::srgb(LINE))
}

fn identify(s: &State, w: f32) -> El {
    let f = &s.ui.versions.form;
    let compact = w < 405.;
    let version_w = if f.mode == Mode::Run {
        0.
    } else if compact {
        w
    } else {
        (w * 0.38).min(230.)
    };
    let name_w = if f.mode == Mode::Run || compact {
        w
    } else {
        w - version_w - 12.
    };
    let name = col()
        .w(name_w)
        .gap(6.)
        .child(caption("Instance name"))
        .child(field(
            s,
            "create-name",
            &f.name,
            "Instance name",
            false,
            |s, value| {
                let f = &mut s.ui.versions.form;
                f.name = value;
                f.named = true;
            },
        ));
    if f.mode == Mode::Run {
        return name;
    }
    let version = col().w(version_w).gap(6.).child(caption("Version")).child(
        select(
            "create-version",
            &f.tag,
            catalog::choices(&s.ui.data, f.mode),
            true,
            |s, tag| {
                let f = &mut s.ui.versions.form;
                f.update = catalog::channel(&tag);
                f.tag = tag;
                if !f.named {
                    f.name = unused_name(&s.ui.data);
                }
            },
        )
        .label("Version"),
    );
    let fields = if compact { col() } else { row() };
    let mut block = col()
        .w_full()
        .gap(6.)
        .child(fields.w_full().gap(12.).child(name).child(version));
    if let Some(entry) = catalog::find(&s.ui.data, &f.tag) {
        if catalog::channel(&f.tag)
            && catalog::installed(entry)
            && entry["installability"] != "not_yet_available"
        {
            block = block.child(toggle(
                "create-check",
                format!("Check for updates to {} before creating", f.tag),
                f.update,
                true,
                |s, v| s.ui.versions.form.update = v,
            ));
        } else if !catalog::installed(entry) {
            block = block.child(note(format!(
                "Launcher will download {} before creating the Instance.",
                f.tag
            )));
        }
    }
    block
}

fn login(s: &State, w: f32) -> El {
    let f = &s.ui.versions.form;
    let compact = w < 360.;
    let width = if compact { w } else { (w - 10.) / 2. };
    let fields = if compact { col() } else { row() };
    col()
        .w_full()
        .gap(6.)
        .child(
            row()
                .w_full()
                .center_y()
                .gap(7.)
                .child(caption("Set Instance login"))
                .child(label("Optional", 12., 440., GRAY)),
        )
        .child(
            fields
                .w_full()
                .gap(10.)
                .child(
                    field(s, "create-login", &f.username, "Username", false, |s, v| {
                        s.ui.versions.form.username = v
                    })
                    .w(width)
                    .label("Instance username"),
                )
                .child(
                    field(
                        s,
                        "create-password",
                        &f.password,
                        "Password",
                        true,
                        |s, v| s.ui.versions.form.password = v,
                    )
                    .w(width)
                    .label("Instance password"),
                ),
        )
        .child(toggle(
            "create-remember",
            "Remember in Launcher for automatic sign-in",
            f.remember,
            true,
            |s, v| s.ui.versions.form.remember = v,
        ))
}

fn host(s: &State) -> El {
    let f = &s.ui.versions.form;
    let mut body = col()
        .w_full()
        .gap(5.)
        .child(toggle(
            "create-host",
            "Allow this Instance to use this computer",
            f.host,
            true,
            |s, v| s.ui.versions.form.host = v,
        ))
        .child(note(
            "Host access is available only while this Instance is open in Launcher.",
        ));
    if !f.host {
        return body;
    }
    let path = f.folder();
    let action = if path.is_empty() {
        "Choose folder"
    } else {
        "Change folder"
    };
    let hint = if f.storage == Storage::Volume {
        "Commands start here and can also reach other folders."
    } else {
        "This is the Instance workspace. Commands can also reach other folders."
    };
    body = body
        .child(
            row()
                .w_full()
                .center_y()
                .gap(8.)
                .pt(5.)
                .child(
                    col()
                        .grow(1.)
                        .shrink()
                        .gap(4.)
                        .child(caption("Local folder for files and commands"))
                        .child(
                            label(
                                if path.is_empty() {
                                    "No folder selected"
                                } else {
                                    &path
                                },
                                13.,
                                460.,
                                BLUE,
                            )
                            .wrap_anywhere()
                            .selectable(true),
                        ),
                )
                .child(button(
                    "create-pick",
                    action,
                    Style::Normal,
                    true,
                    pick_folder,
                )),
        )
        .child(note(hint))
        .child(access::scopes(s, "create-scopes", &f.scopes, |s, v| {
            s.ui.versions.form.scopes = v
        }));
    body
}

fn workspace(s: &State, w: f32) -> El {
    let f = &s.ui.versions.form;
    let mode = match f.storage {
        Storage::PerInstance => "per_instance",
        Storage::Folder => "exact",
        Storage::Volume => "named_volume",
    };
    let choices = vec![
        (
            "per_instance".into(),
            "Create a folder named after the Instance".into(),
        ),
        ("exact".into(), "Choose a custom folder".into()),
        ("named_volume".into(), "Named Docker volume".into()),
    ];
    let mut body = col()
        .w_full()
        .gap(7.)
        .child(caption("Workspace storage"))
        .child(
            select("create-storage", mode, choices, true, |s, v| {
                s.ui.versions.form.use_saved_folder = false;
                s.ui.versions.form.storage = match v.as_str() {
                    "exact" => Storage::Folder,
                    "named_volume" => Storage::Volume,
                    _ => Storage::PerInstance,
                }
            })
            .label("Workspace storage"),
        );
    body = match f.storage {
        Storage::PerInstance => body.child(note(f.folder()).wrap_anywhere().selectable(true)),
        Storage::Folder => body
            .child(
                row()
                    .w_full()
                    .gap(8.)
                    .center_y()
                    .child(
                        field(
                            s,
                            "create-custom-folder",
                            &f.folder(),
                            "Workspace folder",
                            false,
                            |s, v| {
                                s.ui.versions.form.use_saved_folder = false;
                                s.ui.versions.form.folder = Some(v);
                            },
                        )
                        .w((w - 99.).max(60.)),
                    )
                    .child(
                        button("create-browse", "Browse", Style::Normal, true, pick_folder).w(91.),
                    ),
            )
            .child(note(
                "Agent Zero will use this folder directly, including its existing files.",
            )),
        Storage::Volume => body
            .child(field(
                s,
                "create-volume",
                &f.volume,
                "Optional Docker volume name",
                false,
                |s, v| s.ui.versions.form.volume = v,
            ))
            .child(note(
                "Leave the name blank to create a volume for this Instance.",
            )),
    };
    body
}

fn advanced(s: &State, w: f32) -> El {
    let f = &s.ui.versions.form;
    let control = row()
        .key("create-advanced")
        .role("button")
        .label("Advanced")
        .checked(f.advanced)
        .w_full()
        .h(34.)
        .gap(9.)
        .center_y()
        .radius(6.)
        .focusable(true)
        .focus_ring(2., 1., Color::srgb(BLUE))
        .hover(Color::srgb(0x292c32))
        .on_press(|s: &mut State, _: &mut Tx| {
            let f = &mut s.ui.versions.form;
            f.advanced = !f.advanced;
        })
        .child(caption("Advanced"))
        .child(
            label("Models, ports and storage", 12.5, 430., GRAY)
                .shrink()
                .truncate(),
        )
        .child(spacer())
        .child(label(if f.advanced { "−" } else { "+" }, 18., 440., GRAY));
    if !f.advanced {
        return control;
    }
    col().w_full().gap(14.).child(control)
        .child(col().w_full().gap(5.).child(label("Choose your models",15.,590.,WHITE))
            .child(note("Optional. Your choices also become defaults for future Instances. Connect subscriptions in Agent Zero.")))
        .child(models::controls(s,"create-model",&f.models,w,|s,slot,key,value|{
            s.ui.versions.form.models["models"][slot][key]=value.into();
        }))
        .child(divider())
        .child(col().w_full().gap(7.)
            .child(caption("Port mappings"))
            .child(editor(s,"create-ports",&f.ports,"0:80",|s,v|s.ui.versions.form.ports=v)
                .h(59.).label("Port mappings"))
            .child(note("Enter one host:container mapping per line. Use 0:80 to choose an open local port for Agent Zero.")))
        .child(workspace(s,w))
        .child(col().w_full().gap(7.)
            .child(caption("Environment variables"))
            .child(editor(s,"create-environment",&f.environment,"NAME=value",
                |s,v|s.ui.versions.form.environment=v).h(105.).label("Environment variables"))
            .child(note("Use one NAME=value per line. These values override the helpers above. Saved Agent Zero settings take precedence over A0_SET_ defaults.")))
}

pub(in crate::native::versions) fn dialog(s: &State, w: f32) -> El {
    let f = &s.ui.versions.form;
    let entry = catalog::find(&s.ui.data, &f.tag);
    let enabled = entry.is_some_and(|v| catalog::usable(v, f.mode));
    let title = if f.saving {
        "Saving…"
    } else if f.mode == Mode::Run {
        "Run"
    } else if entry.is_some_and(|v| f.pull(v) == Some("install")) {
        "Download & create"
    } else {
        "Create Instance"
    };
    let mut inputs = col()
        .w_full()
        .gap(12.)
        .child(identify(s, w))
        .child(login(s, w))
        .child(divider())
        .child(host(s))
        .child(divider())
        .child(advanced(s, w));
    if f.saved_workspace() {
        inputs = inputs.child(
            col()
                .w_full()
                .gap(6.)
                .child(caption("Saved workspace folder"))
                .child(note(&f.root).selectable(true).wrap_anywhere())
                .child(toggle(
                    "create-use-saved-folder",
                    "Use this folder and allow changes to its existing files",
                    f.use_saved_folder,
                    true,
                    |s, value| s.ui.versions.form.use_saved_folder = value,
                )),
        );
    } else if f.storage == Storage::Volume && !f.advanced {
        inputs = inputs.child(note(if f.volume.trim().is_empty() {
            "Docker will create a named volume for this Instance."
        } else {
            "This Instance will use the named volume selected in Advanced."
        }));
    }
    if f.saving {
        inputs = inputs.inert();
    }
    if !enabled {
        inputs = inputs.child(note(
            "The selected Version is unavailable. Refresh Versions and try again.",
        ));
    }
    col().w_full().gap(14.).child(inputs).child(
        row()
            .w_full()
            .gap(9.)
            .center_y()
            .child(spacer())
            .child(button(
                "create-cancel",
                "Cancel",
                Style::Normal,
                !f.saving,
                dismiss,
            ))
            .child(button(
                "create-submit",
                title,
                Style::Primary,
                enabled && !f.saving && !s.ui.busy && (!f.saved_workspace() || f.use_saved_folder),
                submit,
            )),
    )
}
