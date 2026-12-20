use super::*;

pub(super) fn open(s: &mut State, target: &Target, update: bool) {
    let Some(item) = target.resolve(&s.ui.data) else {
        return unavailable(s);
    };
    if update {
        if !item.has_update(data::latest(&s.ui.data)) {
            return;
        }
        if !item.running {
            return power(s, target, "startLocalInstance");
        }
    }
    if !item.can_open() {
        return;
    }
    let body = if target.remote {
        json!({"kind":"remote", "instanceId":target.id})
    } else {
        json!({"kind":"local", "containerId":target.id,"title":item.name,
               "color":item.color,"icon":item.icon,"section":if update {"self-update"}else{""}})
    };
    fire(s, "openInstanceUi", body);
}

pub(super) fn power(s: &mut State, target: &Target, action: &str) {
    let Some(item) = target.resolve(&s.ui.data) else {
        return unavailable(s);
    };
    let allowed = match action {
        "startLocalInstance" => !item.pending && !item.running,
        "stopLocalInstance" => item.stopping_allowed || !item.pending && item.running,
        "restartLocalInstance" => !item.pending && item.running,
        _ => false,
    };
    if !target.remote && allowed {
        fire(s, action, target.body());
    }
}

pub(super) fn menu(s: &mut State, target: Target) {
    let Some(item) = target.resolve(&s.ui.data) else {
        return unavailable(s);
    };
    let title = item.name.to_owned();
    begin(s, "inventory.menu", &title, 510., target);
}

pub(super) fn dialog(s: &State, w: f32, h: f32) -> El {
    let form = &s.ui.inventory.form;
    if s.ui.modal == "inventory.logs" {
        return log_view(s, w, h);
    }
    let Some(item) = form.target.resolve(&s.ui.data) else {
        return col()
            .gap(16.)
            .child(note("This Instance is no longer available."))
            .child(cancel(s));
    };
    match s.ui.modal.as_str() {
        "inventory.rename" => rename_view(s),
        "inventory.delete" => delete_view(s, &item),
        "inventory.clone" => clone_view(s, &item, h),
        _ => actions(s, &item, w),
    }
}

fn option(key: &str, name: &str, enabled: bool, run: impl Fn(&mut State, Target) + 'static) -> El {
    button(
        format!("inventory-{key}"),
        name,
        Style::Normal,
        enabled,
        move |s| {
            let target = s.ui.inventory.form.target.clone();
            run(s, target);
        },
    )
}

fn choices(w: f32, buttons: Vec<El>) -> El {
    let columns = if w < 400. { 1 } else { 2 };
    let width = if columns == 1 { w } else { (w - 8.) / 2. };
    let mut group = col().w(w).gap(8.);
    let mut options = buttons.into_iter();
    while let Some(first) = options.next() {
        let mut line = row().w(w).gap(8.).child(first.w(width));
        if columns == 2
            && let Some(second) = options.next()
        {
            line = line.child(second.w(width));
        }
        group = group.child(line);
    }
    group
}

fn actions(s: &State, item: &Instance<'_>, w: f32) -> El {
    let available = !item.pending && !s.ui.busy;
    let mut group = col().w(w).gap(13.);
    if !item.url.is_empty() {
        group = group.child(
            label(item.url, 13., 450., GRAY)
                .w(w)
                .wrap()
                .selectable(true),
        );
    }
    let error = txt(&item.row["health"]["error"]);
    if !error.is_empty() {
        group = group.child(label(error, 13., 450., AMBER).w(w).wrap());
    }
    let mut options = vec![
        option("rename", "Rename", !item.pending, rename),
        option(
            "appearance",
            "Colour and icon",
            !item.deleting,
            appearance::open,
        ),
        option(
            "credentials",
            remote::credential_title(&item.row["launcherCredentials"]),
            !item.deleting,
            remote::credentials,
        ),
    ];
    if item.target.remote {
        options.push(option("configure", "Configure", true, |s, t| {
            remote::open(s, Some(t), false)
        }));
    } else {
        options.push(option("logs", "See logs", true, logs));
    }
    let cli = &s.ui.data["cli"];
    let installed = cli["installed"] == true;
    let ready = cli["installing"] != true
        && (!installed
            || available
                && (item.target.remote || item.running && data::loopback_port(item.url).is_some()));
    options.push(option(
        "cli",
        if installed {
            "Open A0 CLI"
        } else {
            "Install A0 CLI"
        },
        ready,
        move |s, target| {
            let Some(item) = target.resolve(&s.ui.data) else {
                return unavailable(s);
            };
            let body = if target.remote {
                json!({"kind":"remote","instanceId":target.id})
            } else {
                json!({"kind":"local","host":item.url,"containerId":target.id})
            };
            dismiss(s);
            if installed {
                fire(s, "openCliTerminal", body)
            } else {
                fire(s, "installCli", json!({}))
            }
        },
    ));
    if let Some(local) = item.clone_target(&s.ui.data) {
        let enabled = available && local.resolve(&s.ui.data).is_some_and(|i| !i.pending);
        options.push(option(
            "clone",
            if item.target.remote {
                "Clone locally"
            } else {
                "Clone"
            },
            enabled,
            move |s, _| clone_instance(s, local.clone()),
        ));
    }
    group = group.child(choices(w, options));
    if !item.target.remote {
        let storage = &item.row["workspaceStorage"];
        let mut data = vec![
            option("backup", "Backup /a0/usr", available, |s, t| {
                dismiss(s);
                fire(s, "backupLocalInstance", t.body());
            }),
            option("restore", "Restore /a0/usr", available, |s, t| {
                confirm_storage(s, t, StorageChange::Restore)
            }),
        ];
        if has_folder(storage) {
            data.push(option("folder", "Open storage folder", true, |s, t| {
                fire(s, "openLocalInstanceStorageFolder", t.body())
            }));
        }
        if can_migrate(storage) {
            data.push(option(
                "persist",
                "Persist /a0/usr data",
                available,
                |s, t| confirm_storage(s, t, StorageChange::Persist),
            ));
        }
        group = group.child(subheading("Storage")).child(choices(w, data));
    }
    let mut controls = row()
        .w(w)
        .center_y()
        .gap(8.)
        .child(button(
            "inventory-delete",
            "Delete…",
            Style::Danger,
            !item.pending,
            |s| {
                let target = s.ui.inventory.form.target.clone();
                begin(s, "inventory.delete", "Delete Instance?", 514., target);
            },
        ))
        .child(spacer());
    if !item.target.remote {
        if item.running {
            controls = controls.child(option("restart", "Restart", !item.pending, |s, t| {
                dismiss(s);
                power(s, &t, "restartLocalInstance")
            }));
        }
        let stop = item.running || item.stopping_allowed;
        controls = controls.child(option(
            "power",
            if stop { "Stop" } else { "Start" },
            !item.pending || item.stopping_allowed,
            move |s, t| {
                dismiss(s);
                power(
                    s,
                    &t,
                    if stop {
                        "stopLocalInstance"
                    } else {
                        "startLocalInstance"
                    },
                );
            },
        ));
    }
    group
        .child(el().w(w).h(1.).fill(Color::srgb(LINE)))
        .child(controls)
}

fn rename(s: &mut State, target: Target) {
    let Some(item) = target.resolve(&s.ui.data) else {
        return unavailable(s);
    };
    let name = item.name.to_owned();
    begin(s, "inventory.rename", "Rename Instance", 440., target);
    s.ui.inventory.form.name = name;
}

fn rename_view(s: &State) -> El {
    let form = &s.ui.inventory.form;
    let valid = (1..=80).contains(&form.name.trim().chars().count());
    col()
        .w_full()
        .gap(12.)
        .child(note("Choose a name up to 80 characters long."))
        .child(field(
            s,
            "inventory-name",
            &form.name,
            "Instance name",
            false,
            |s, name| s.ui.inventory.form.name = name,
        ))
        .child(
            row()
                .w_full()
                .gap(8.)
                .child(spacer())
                .child(cancel(s))
                .child(button(
                    "inventory-save",
                    "Rename",
                    Style::Primary,
                    !form.saving && valid,
                    |s| {
                        let form = &s.ui.inventory.form;
                        let mut body = form.target.body();
                        body["name"] = form.name.trim().into();
                        let action = if form.target.remote {
                            "renameRemoteInstance"
                        } else {
                            "renameLocalInstance"
                        };
                        save(s, action, body)
                    },
                )),
        )
}

enum StorageChange {
    Restore,
    Persist,
}

fn can_migrate(storage: &Value) -> bool {
    storage["legacy"] == true
        || storage["migrationAvailable"] == true
        || storage["persistent"] == false
}

fn confirm_storage(s: &mut State, target: Target, change: StorageChange) {
    let Some(item) = target.resolve(&s.ui.data) else {
        return unavailable(s);
    };
    // Long names fit the wrapping body but get truncated in the header.
    let name = item.name;
    let (title, prompt, ok, action) = match change {
        StorageChange::Restore => (
            "Restore a backup?",
            format!(
                "Restoring a backup into “{name}” can overwrite files in /a0/usr. Restart Agent Zero afterward to load the restored settings."
            ),
            "Choose backup",
            "restoreLocalInstance",
        ),
        StorageChange::Persist => (
            "Create persistent storage?",
            format!(
                "Launcher copies /a0/usr from “{name}” into persistent storage and stops the original Instance so its replacement can use the same ports. The original stays available but stopped. If migration fails, Launcher tries to restart it. Resume any AI work manually."
            ),
            "Create storage",
            "migrateLocalInstanceStorage",
        ),
    };
    ask(s, title, &prompt, ok, false, move |s| {
        let Some(item) = target.resolve(&s.ui.data) else {
            return unavailable(s);
        };
        if item.pending || s.ui.busy {
            return problem(s, "Wait for the current operation to finish.");
        }
        if matches!(change, StorageChange::Persist) && !can_migrate(&item.row["workspaceStorage"]) {
            return problem(s, "This Instance no longer needs storage migration.");
        }
        dismiss(s);
        fire(s, action, target.body());
    });
}

fn has_folder(storage: &Value) -> bool {
    storage["persistent"] == true && !txt(&storage["hostPath"]).trim().is_empty()
}

fn removable(storage: &Value) -> Option<(&'static str, &str)> {
    if storage["persistent"] != true || storage["mode"] == "custom_mount" {
        return None;
    }
    [("folder", "hostPath"), ("volume", "volumeName")]
        .into_iter()
        .map(|(kind, key)| (kind, txt(&storage[key]).trim()))
        .find(|(_, value)| !value.is_empty())
}

fn delete_view(s: &State, item: &Instance<'_>) -> El {
    let storage = &item.row["workspaceStorage"];
    let can_delete = !s.ui.inventory.form.saving && !item.pending;
    let mut page = col().w_full().gap(14.).child(subheading(item.name).wrap());
    if item.target.remote {
        return page.child(note("Launcher will forget this connection and its saved credentials. The remote server and its data will stay intact."))
            .child(row().w_full().gap(8.).child(spacer()).child(cancel(s))
                .child(button("inventory-delete-remote","Delete",Style::Danger,can_delete,|s|{
                    save(s,"deleteRemoteInstance",s.ui.inventory.form.target.body());
                })));
    }
    let mut controls = row().w_full().gap(8.).child(spacer()).child(cancel(s));
    if let Some((kind, path)) = removable(storage) {
        page=page.child(note(format!("Deleting this Instance removes its container. You can keep the /a0/usr {kind} to use the data again.")))
            .child(label(path,13.,520.,WHITE).w_full().wrap().selectable(true));
        if has_folder(storage) {
            page = page.child(option(
                "open-storage",
                "Open storage folder",
                true,
                |s, t| fire(s, "openLocalInstanceStorageFolder", t.body()),
            ));
        }
        let title = format!("Permanently delete the {kind}?");
        let prompt = format!(
            "Launcher will delete this Instance and all files in {path}. This cannot be undone."
        );
        let path = path.to_owned();
        controls = controls
            .child(button(
                "inventory-delete-container",
                format!("Keep {kind}"),
                Style::Primary,
                can_delete,
                |s| delete_local(s, None),
            ))
            .child(button(
                "inventory-delete-all",
                format!("Delete {kind}"),
                Style::Danger,
                can_delete,
                move |s| {
                    let path = path.clone();
                    ask(s, &title, &prompt, "Delete permanently", true, move |s| {
                        delete_local(s, Some((kind, &path)))
                    });
                },
            ));
    } else {
        page=page.child(note(if storage["persistent"]==true {
            "The container will be deleted. Data on your external mount will be kept."
        } else {
            "This will delete the container and any data stored inside it. Back up /a0/usr before continuing."
        }));
        controls = controls.child(button(
            "inventory-delete-container",
            "Delete",
            Style::Danger,
            can_delete,
            |s| delete_local(s, None),
        ));
    }
    page.child(controls)
}

fn delete_local(s: &mut State, remove: Option<(&str, &str)>) {
    let target = &s.ui.inventory.form.target;
    let Some(item) = target.resolve(&s.ui.data) else {
        return unavailable(s);
    };
    if target.remote || item.pending {
        return;
    }
    if remove.is_some() && remove != removable(&item.row["workspaceStorage"]) {
        return problem(
            s,
            "The storage location changed. Check it again before deleting.",
        );
    }
    let mut body = target.body();
    body["removeStorage"] = remove.is_some().into();
    save(s, "deleteLocalInstance", body);
}

// These keys mirror service::replacement::selection. Sending [] is important:
// an omitted selection would ask the service to copy the entire workspace.
const CATEGORIES: &[(&str, &str, &str)] = &[
    (
        "auth",
        "Authentication",
        "Web login, root and RFC passwords",
    ),
    (
        "secrets",
        "Secrets and API keys",
        "Provider keys, secrets.env and OAuth accounts",
    ),
    (
        "providers",
        "Models and providers",
        "Model presets and _model_config settings",
    ),
    ("mcp", "MCPs", "Client, server and A2A settings"),
    (
        "settings",
        "Settings and preferences",
        "Time zone, workdir and variables",
    ),
    ("agents", "Agent profiles", "Files in /a0/usr/agents"),
    ("chats", "Chats", "Conversations and message files"),
    ("skills", "Skills", "Global user skills"),
    (
        "plugins",
        "Plugins",
        "Custom plugins except model and OAuth state",
    ),
    (
        "projects",
        "Projects",
        "Project folders, repositories and metadata",
    ),
    (
        "memory",
        "Memory and knowledge",
        "Memory, knowledge, schedules and time travel data",
    ),
    (
        "files",
        "Workspace files",
        "Workdir, uploads, downloads and API files",
    ),
];

fn select_all(s: &mut State) {
    s.ui.inventory.form.categories = CATEGORIES.iter().map(|entry| entry.0).collect();
}

fn clone_instance(s: &mut State, target: Target) {
    begin(s, "inventory.clone", "Clone Instance", 562., target);
    select_all(s);
}

fn clone_view(s: &State, item: &Instance<'_>, h: f32) -> El {
    let form = &s.ui.inventory.form;
    let enabled = !form.saving && !item.pending && !s.ui.busy;
    let summary = if form.categories.is_empty() {
        "Empty /a0/usr".to_owned()
    } else {
        format!("{} of {} selected", form.categories.len(), CATEGORIES.len())
    };
    let mut choices = panel();
    for &(id, title, detail) in CATEGORIES {
        choices = choices.child(
            col()
                .w_full()
                .gap(2.)
                .child(toggle(
                    format!("clone-{id}"),
                    title,
                    form.categories.contains(&id),
                    enabled,
                    move |s, active| {
                        let categories = &mut s.ui.inventory.form.categories;
                        categories.retain(|&key| key != id);
                        if active {
                            categories.push(id);
                        }
                    },
                ))
                .child(note(detail)),
        );
    }
    let description = format!(
        "Clone “{}” with its image and free ports. Choose workspace data and Launcher settings to copy. Logins and secrets are selected by default. Other Docker variables carry over.",
        item.name
    );
    let tools = row()
        .w_full()
        .gap(8.)
        .center_y()
        .child(label(summary, 13., 520., WHITE))
        .child(spacer())
        .child(button(
            "inventory-all",
            "Select all",
            Style::Quiet,
            enabled,
            select_all,
        ))
        .child(button(
            "inventory-clear",
            "Clear",
            Style::Normal,
            enabled,
            |s| s.ui.inventory.form.categories.clear(),
        ));
    let controls = row()
        .w_full()
        .gap(8.)
        .child(spacer())
        .child(cancel(s))
        .child(button(
            "inventory-copy",
            "Clone",
            Style::Primary,
            enabled,
            |s| {
                save(s, "cloneLocalInstance", clone_request(&s.ui.inventory.form));
            },
        ));
    col()
        .w_full()
        .gap(12.)
        .child(note(description))
        .child(tools)
        .child(
            choices
                .key("inventory-clone-options")
                .max_h((h - 220.).clamp(150., 380.))
                .scroll(rune::ScrollSpec::default()),
        )
        .child(controls)
}

fn clone_request(form: &Form) -> Value {
    json!({"containerId":form.target.id, "workspaceCategories":form.categories})
}

#[derive(Default)]
pub(super) struct Logs {
    loading: bool,
    lines: Vec<(bool, String)>,
    summary: String,
}

impl Logs {
    fn from_reply(reply: &Value) -> Self {
        let lines = list(&reply["lines"]);
        let count = lines.len();
        let mut summary = format!("{count} line{}", if count == 1 { "" } else { "s" });
        if let Ok(stamp) = chrono::DateTime::parse_from_rfc3339(txt(&reply["fetchedAt"])) {
            let local = stamp.with_timezone(&chrono::Local);
            summary.push_str(&format!(" · {}", local.format("%Y-%m-%d %H:%M:%S")));
        }
        Self {
            loading: false,
            lines: lines
                .iter()
                .map(|line| (line["stream"] == "stderr", txt(&line["line"]).to_owned()))
                .collect(),
            summary,
        }
    }
    fn clipboard(&self) -> String {
        self.lines
            .iter()
            .map(|(error, line)| format!("{} {line}", if *error { "err" } else { "out" }))
            .collect::<Vec<_>>()
            .join("\n")
    }
}

pub(super) fn logs(s: &mut State, target: Target) {
    let Some(item) = target.resolve(&s.ui.data) else {
        return unavailable(s);
    };
    let title = format!("Logs for {}", item.name);
    begin(s, "inventory.logs", &title, 850., target);
    reload_logs(s);
}

fn reload_logs(s: &mut State) {
    let model = &mut s.ui.inventory;
    if model.form.logs.loading {
        return;
    }
    // Give every snapshot its own scroll position and invalidate any pending
    // clipboard callback. A failed reload must leave nothing stale to copy.
    model.epoch = model.epoch.wrapping_add(1);
    model.form.logs = Logs {
        loading: true,
        ..Logs::default()
    };
    let epoch = model.epoch;
    let body = json!({"containerId":model.form.target.id,"maxLines":500});
    call(s, "getLocalInstanceLogs", body, move |s, result| {
        if s.ui.inventory.epoch != epoch {
            return;
        }
        match result {
            Ok(reply) => s.ui.inventory.form.logs = Logs::from_reply(&reply),
            Err(error) => {
                s.ui.inventory.form.logs.loading = false;
                problem(s, error);
            }
        }
    });
}

fn log_viewport(s: &State) -> String {
    format!("inventory-logs-{}", s.ui.inventory.epoch)
}

fn log_view(s: &State, w: f32, h: f32) -> El {
    let logs = &s.ui.inventory.form.logs;
    let mut content = col().w(w).gap(4.).padding(10.).fill(Color::srgb(BG));
    for (error, line) in &logs.lines {
        let fg = if *error { RED } else { GRAY };
        content = content.child(
            row()
                .w(w - 20.)
                .gap(10.)
                .child(label(if *error { "err" } else { "out" }, 12., 600., fg).w(26.))
                .child(
                    text(line.clone())
                        .font(TextStyle::new(12., 430.).mono().lh(17.))
                        .color(Color::srgb(if *error { RED } else { WHITE }))
                        .w(w - 56.)
                        .wrap()
                        .selectable(true),
                ),
        );
    }
    if logs.lines.is_empty() {
        content = content.child(note(if logs.loading {
            "Reading logs…"
        } else {
            "No logs available."
        }));
    }
    let copy = row()
        .key("inventory-copy-logs")
        .role("button")
        .label("Copy logs")
        .h(34.)
        .px(13.)
        .center()
        .radius(7.)
        .fill(Color::srgb(0x2b2e33))
        .focus_ring(2., 1., Color::srgb(BLUE))
        .child(label("Copy logs", 13., 570., WHITE).a11y_hidden());
    let copy = if logs.lines.is_empty() {
        copy.disabled(true).opacity(0.53)
    } else {
        copy.focusable(true)
            .hover(Color::srgb(0x383c45))
            .on_press(|s: &mut State, tx: &mut Tx| {
                let epoch = s.ui.inventory.epoch;
                tx.copy_then(
                    s.ui.inventory.form.logs.clipboard(),
                    move |s: &mut State, result, _| {
                        if s.ui.inventory.epoch != epoch {
                            return;
                        }
                        if result.is_ok() {
                            message(s, "Logs copied.")
                        } else {
                            problem(s, "Could not copy the logs.")
                        }
                    },
                );
            })
    };
    col()
        .w(w)
        .gap(12.)
        .child(
            row()
                .w(w)
                .gap(8.)
                .center_y()
                .child(
                    label(&logs.summary, 12., 440., GRAY)
                        .grow(1.)
                        .shrink()
                        .truncate(),
                )
                .child(button(
                    "inventory-refresh-logs",
                    if logs.loading {
                        "Reading…"
                    } else {
                        "Refresh"
                    },
                    Style::Normal,
                    !logs.loading,
                    reload_logs,
                ))
                .child(copy),
        )
        .child(
            col()
                .key(log_viewport(s))
                .size(w, (h - 65.).clamp(160., 530.))
                .scroll(rune::ScrollSpec::stick_bottom())
                .child(content),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_named_managed_storage_has_a_removal_choice() {
        assert_eq!(
            removable(&json!({"persistent":true,"volumeName":"home"})),
            Some(("volume", "home"))
        );
        assert_eq!(
            removable(&json!({"persistent":true,"hostPath":"/home","volumeName":"home"})),
            Some(("folder", "/home"))
        );
        assert_eq!(
            removable(&json!({"persistent":false,"hostPath":"/home"})),
            None
        );
        assert_eq!(
            removable(&json!({"persistent":true,"mode":"custom_mount","hostPath":"/home"})),
            None
        );
    }
    #[test]
    fn log_copy_preserves_empty_lines_and_streams() {
        let logs =
            Logs::from_reply(&json!({"lines":[{"line":"running"},{"stream":"stderr","line":""}]}));
        assert_eq!(logs.clipboard(), "out running\nerr ");
    }
    fn sheet(state: State) -> rune::Runtime<State> {
        let mut ui = rune::Runtime::new(
            state,
            |s, cx| {
                let (w, h) = cx.window_size();
                el().size(w, h).child(layers::overlay(s, MAIN, w, h))
            },
            (800., 600.),
            rune::Env::new(true, 1.),
        );
        ui.frame(0.);
        ui
    }

    #[test]
    fn clone_choices_keep_the_submit_button_in_view_and_empty_selection_explicit() {
        let mut s = State::default();
        let row = json!({"containerId":"src", "instanceName":"Test"});
        s.ui.data = json!({"containers":[row]});
        clone_instance(&mut s, Target::from_body(&row).unwrap());
        let mut ui = sheet(s);
        assert_eq!(ui.state.ui.inventory.form.categories.len(), 12);
        let rect = ui
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("inventory-copy"))
            .unwrap()
            .rect;
        assert!(rect[1] >= 0. && rect[1] + rect[3] <= 600., "{rect:?}");
        ui.click("inventory-clear");
        assert_eq!(
            clone_request(&ui.state.ui.inventory.form),
            json!({"containerId":"src", "workspaceCategories":[]})
        );
        ui.click("clone-auth");
        assert_eq!(
            clone_request(&ui.state.ui.inventory.form)["workspaceCategories"],
            json!(["auth"])
        );
        ui.click("inventory-all");
        assert_eq!(ui.state.ui.inventory.form.categories.len(), 12);
    }

    #[test]
    fn storage_confirmations_name_the_target_and_recheck_it_on_accept() {
        for change in [StorageChange::Restore, StorageChange::Persist] {
            let mut s = State::default();
            let row = json!({"containerId":"src", "instanceName":"Science", "workspaceStorage":{"legacy":true}});
            s.ui.data = json!({"containers":[row]});
            confirm_storage(&mut s, Target::from_body(&row).unwrap(), change);
            let confirmation = s.ui.confirm.take().unwrap();
            assert!(confirmation.body.contains("Science") && confirmation.body.contains("/a0/usr"));
            s.ui.data["containers"] = json!([{"containerId":"other", "instanceName":"Science"}]);
            (confirmation.action)(&mut s);
            assert!(s.ui.notice.unwrap().text.contains("no longer available"));
        }
    }

    #[test]
    fn logs_open_at_the_newest_entry_and_clear_on_failed_reload() {
        let mut s = State::default();
        begin(&mut s, "inventory.logs", "Logs", 850., Target::default());
        let lines = vec![json!({"line":"working"}); 100];
        let reply = json!({"lines":lines,"fetchedAt":"2026-04-23T11:55:22.000Z"});
        s.ui.inventory.form.logs = Logs::from_reply(&reply);
        let mut ui = sheet(s);
        let summary = &ui.state.ui.inventory.form.logs.summary;
        assert!(summary.starts_with("100 lines · "));
        let viewport = log_viewport(&ui.state);
        assert_eq!(ui.scroll_at_bottom(&viewport), Some(true));
        ui.update(|_, tx| tx.scroll_to_instant(viewport.clone(), 0., 0.));
        ui.frame(0.1);
        assert_eq!(ui.scroll_at_bottom(&viewport), Some(false));
        // The synthetic UI has no worker, so a new request fails immediately.
        ui.click("inventory-refresh-logs");
        assert!(ui.state.ui.notice.as_ref().unwrap().error);
        let logs = &ui.state.ui.inventory.form.logs;
        assert!(!logs.loading && logs.clipboard().is_empty() && logs.summary.is_empty());
        // A subsequent successful fetch should once again open at the bottom.
        ui.update(|s, _| s.ui.inventory.form.logs = Logs::from_reply(&reply));
        ui.frame(0.2);
        assert_eq!(ui.scroll_at_bottom(&log_viewport(&ui.state)), Some(true));
    }
}
