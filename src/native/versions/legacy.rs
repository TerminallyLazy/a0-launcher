//! Recovery is specific to the older, single active Instance. Normal managed
//! Instances are independent. Running a second one never switches versions.
use super::*;

#[derive(Default)]
pub(super) struct Recovery {
    active: String,
    id: String,
    tag: String,
    keep: u64,
    acknowledgement: &'static str,
}

fn active(data: &Value) -> Option<&Value> {
    list(&data["containers"]).iter().find(|item| {
        item["isBackendImage"] == true
            && txt(&item["containerName"]).starts_with("a0-svc-active__")
            && !txt(&item["containerId"]).is_empty()
    })
}

fn active_id(data: &Value) -> &str {
    active(data).map_or("", |item| txt(&item["containerId"]))
}

fn retained<'a>(data: &'a Value, id: &str) -> Option<&'a Value> {
    list(&data["retainedInstances"])
        .iter()
        .find(|item| item["containerId"] == id && !id.is_empty())
}

fn keep(data: &Value) -> u64 {
    // The worker always protects the immediately previous Instance.
    data["retentionPolicy"]["keepCount"]
        .as_u64()
        .unwrap_or(1)
        .clamp(1, 20)
}

fn set_keep(s: &mut State, value: String) {
    let Some(count) = value.parse::<u64>().ok().filter(|n| (1..=20).contains(n)) else {
        return;
    };
    if s.ui.versions.saving_retention || s.ui.busy || keep(&s.ui.data) == count {
        return;
    }
    s.ui.versions.saving_retention = true;
    call(
        s,
        "setRetentionPolicy",
        json!({"keepCount":count}),
        |s, result| {
            s.ui.versions.saving_retention = false;
            match result {
                Ok(policy) => s.ui.data["retentionPolicy"] = policy,
                Err(e) => problem(s, e),
            }
        },
    );
}

fn delete(s: &mut State, id: &str) {
    let Some(item) = retained(&s.ui.data, id) else {
        return;
    };
    let title = format!("Delete retained {}?", txt(&item["versionTag"]));
    let id = id.to_owned();
    ask(
        s,
        &title,
        "This permanently deletes this rollback option and any data stored only inside the Instance. Separate workspace folders and Docker volumes are kept.",
        "Delete",
        true,
        move |s| {
            if retained(&s.ui.data, &id).is_none() || active_id(&s.ui.data) == id {
                return problem(
                    s,
                    "The retained Instance has changed. Refresh Versions and try again.",
                );
            }
            fire(s, "deleteRetainedInstance", json!({"containerId":id}));
        },
    );
}

fn choose(s: &mut State, id: &str) {
    let data = &s.ui.data;
    let (title, tag) = if id.is_empty() && active(data).is_some() {
        ("Update active Instance", "latest")
    } else if let Some(item) = retained(data, id) {
        ("Switch active Instance", txt(&item["versionTag"]))
    } else {
        return problem(s, "Refresh Versions and choose an available Instance.");
    };
    let request = Recovery {
        active: active_id(data).to_owned(),
        id: id.to_owned(),
        tag: tag.to_owned(),
        keep: keep(data),
        ..Recovery::default()
    };
    show(s, "versions.switch", title, 520.);
    close(s);
    s.ui.versions.recovery = request;
}

impl Recovery {
    fn valid(&self, data: &Value) -> bool {
        self.keep == keep(data)
            && self.active == active_id(data)
            && if self.id.is_empty() {
                !self.active.is_empty() && self.tag == "latest"
            } else {
                self.active != self.id
                    && retained(data, &self.id).is_some_and(|v| v["versionTag"] == self.tag)
            }
    }

    fn request(&self, data: &Value) -> Option<(&'static str, Value)> {
        if !matches!(
            self.acknowledgement,
            "has_backup" | "proceed_without_backup"
        ) || !self.valid(data)
        {
            return None;
        }
        let mut body = json!({"dataLossAck":self.acknowledgement});
        if self.id.is_empty() {
            Some(("updateToLatest", body))
        } else {
            body["containerId"] = self.id.clone().into();
            Some(("activateRetainedInstance", body))
        }
    }
}

fn switch(s: &mut State) {
    if s.ui.busy {
        return;
    }
    let Some((action, body)) = s.ui.versions.recovery.request(&s.ui.data) else {
        return problem(
            s,
            "The available Instances or retention policy changed. Review your selection again.",
        );
    };
    dismiss(s);
    fire(s, action, body);
}

pub(super) fn dialog(s: &State) -> El {
    let r = &s.ui.versions.recovery;
    let update = r.id.is_empty();
    let action = if update { "Update" } else { "Switch" };
    let description = if update {
        "Launcher will stop the active Instance, install the newest official release and start a replacement.".into()
    } else if r.active.is_empty() {
        format!(
            "Launcher will make the retained {} Instance active and start it.",
            r.tag
        )
    } else {
        format!(
            "Launcher will stop the active Instance and start the retained {} Instance.",
            r.tag
        )
    };
    let noun = if r.keep == 1 { "Instance" } else { "Instances" };
    let mut body=col().w_full().gap(12.)
        .child(note(description))
        .child(label("Back up your work before continuing.",14.,580.,AMBER))
        .child(note(format!("Unsaved changes can be lost. After a successful switch, Launcher keeps up to {} previous {noun} and deletes older ones.",r.keep)));
    for (value, name) in [
        ("has_backup", "I have a backup"),
        ("proceed_without_backup", "Proceed without a backup"),
    ] {
        let selected = r.acknowledgement == value;
        body = body.child(
            button(
                format!("switch-{value}"),
                name,
                if selected {
                    Style::Selected
                } else {
                    Style::Normal
                },
                true,
                move |s| s.ui.versions.recovery.acknowledgement = value,
            )
            .w_full()
            .checked(selected),
        );
    }
    if !r.valid(&s.ui.data) {
        body = body.child(note(
            "The selection changed. Close this dialog and review Versions again.",
        ));
    }
    body.child(
        row()
            .w_full()
            .gap(8.)
            .child(spacer())
            .child(button(
                "switch-cancel",
                "Cancel",
                Style::Normal,
                true,
                dismiss,
            ))
            .child(button(
                "switch-confirm",
                action,
                Style::Danger,
                !s.ui.busy && r.request(&s.ui.data).is_some(),
                switch,
            )),
    )
}

pub(super) fn section(s: &State, w: f32) -> Option<El> {
    let data = &s.ui.data;
    let previous = list(&data["retainedInstances"]);
    let current = active(data);
    if current.is_none() && previous.is_empty() {
        return None;
    }
    let enabled = runtime_ready(data) && !s.ui.busy && s.ui.versions.pending.is_none();
    let line = || {
        if w < 465. {
            col().w_full().gap(8.)
        } else {
            row().w_full().center_y().gap(8.)
        }
    };
    let mut block=panel()
        .child(label("Active and retained Instances",16.,600.,WHITE))
        .child(note("These controls are for earlier Launcher installations. Running a Version above creates a separate Instance."));
    if let Some(item) = current {
        let running = txt(&item["state"]).eq_ignore_ascii_case("running");
        let (name, action) = if running {
            ("Stop", "stopActive")
        } else {
            ("Start", "startActive")
        };
        let title = format!("Active  ·  {}", txt(&item["tag"]));
        let id = txt(&item["containerId"]).to_owned();
        block = block.child(
            line()
                .child(label(title, 14., 530., WHITE).grow(1.).shrink().truncate())
                .child(
                    row()
                        .gap(8.)
                        .child(button(
                            "version-active-state",
                            name,
                            Style::Normal,
                            enabled,
                            move |s| {
                                if active_id(&s.ui.data) == id {
                                    fire(s, action, json!({}));
                                }
                            },
                        ))
                        .child(button(
                            "version-update",
                            "Update to latest",
                            Style::Primary,
                            enabled,
                            |s| choose(s, ""),
                        )),
                ),
        );
    }
    let items = (1..=20).map(|n| (n.to_string(), n.to_string())).collect();
    block = block.child(
        row()
            .w_full()
            .gap(9.)
            .center_y()
            .child(
                label("Previous Instances to keep", 13., 480., GRAY)
                    .grow(1.)
                    .shrink()
                    .wrap(),
            )
            .child(
                select(
                    "versions-keep",
                    &keep(data).to_string(),
                    items,
                    enabled && !s.ui.versions.saving_retention,
                    set_keep,
                )
                .w(78.)
                .label("Previous Instances to keep"),
            ),
    );
    for item in previous {
        let id = txt(&item["containerId"]).to_owned();
        if id.is_empty() {
            continue;
        }
        let remove_id = id.clone();
        let date = catalog::date(txt(&item["retainedAt"])).unwrap_or_default();
        let identity = id.chars().take(12).collect::<String>();
        let details = col()
            .grow(1.)
            .shrink()
            .gap(4.)
            .child(label(txt(&item["versionTag"]), 14., 560., WHITE).truncate())
            .child(
                label(format!("{date}  ·  {identity}"), 12.5, 450., GRAY)
                    .truncate()
                    .selectable(true),
            );
        block = block
            .child(el().w_full().h(1.).fill(Color::srgb(LINE)))
            .child(
                line().child(details).child(
                    row()
                        .gap(8.)
                        .child(button(
                            format!("versions-delete-{remove_id}"),
                            "Delete",
                            Style::Quiet,
                            enabled,
                            move |s| delete(s, &remove_id),
                        ))
                        .child(button(
                            format!("versions-switch-{id}"),
                            "Switch",
                            Style::Normal,
                            enabled,
                            move |s| choose(s, &id),
                        )),
                ),
            );
    }
    Some(block)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switching_requires_conscious_acknowledgement_of_the_same_target() {
        let mut data =
            json!({"retainedInstances":[{"containerId":"123456abcdef","versionTag":"v2.0"}]});
        let mut recovery = Recovery {
            id: "123456abcdef".into(),
            tag: "v2.0".into(),
            keep: 1,
            ..Recovery::default()
        };
        assert!(recovery.request(&data).is_none());
        recovery.acknowledgement = "has_backup";
        let (action, body) = recovery.request(&data).unwrap();
        assert_eq!(action, "activateRetainedInstance");
        assert_eq!(body["containerId"], "123456abcdef");
        data["retainedInstances"][0]["versionTag"] = "v1.0".into();
        assert!(recovery.request(&data).is_none());
    }
}
