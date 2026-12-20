use super::*;

fn first<'a>(options: &[&'a Value], fallback: &'a str) -> &'a str {
    options
        .iter()
        .map(|v| txt(v).trim())
        .find(|s| !s.is_empty())
        .unwrap_or(fallback)
}

fn count(value: &Value) -> String {
    value
        .as_u64()
        .map(|v| v.to_string())
        .unwrap_or_else(|| "Unknown".into())
}

fn bytes(value: &Value) -> String {
    let Some(mut size) = value.as_u64().map(|v| v as f64) else {
        return "Unknown".into();
    };
    for suffix in ["B", "KiB", "MiB", "GiB", "TiB", "PiB"] {
        if size < 1024. || suffix == "PiB" {
            return if suffix == "B" {
                format!("{size:.0} B")
            } else {
                format!("{size:.1} {suffix}")
            };
        }
        size /= 1024.;
    }
    unreachable!()
}

fn yes_no(value: &Value) -> &'static str {
    match value.as_bool() {
        Some(true) => "Yes",
        Some(false) => "No",
        None => "Unknown",
    }
}

fn flavor(value: &str) -> &str {
    match value {
        "docker_desktop" => "Docker Desktop",
        "docker_engine" => "Docker Engine",
        "colima" => "Colima",
        "orbstack" => "OrbStack",
        "rancher_desktop" => "Rancher Desktop",
        "podman" => "Podman",
        "wsl_engine" => "Agent Zero local runtime",
        "unknown" | "" => "Docker runtime",
        other => other,
    }
}

fn group(title: &str, width: f32, rows: &[(&str, &str)]) -> El {
    let key_width = (width * 0.30).clamp(122., 220.);
    let mut group = col()
        .w_full()
        .gap(9.)
        .child(label(title, 16., 600., WHITE).role("heading"))
        .child(line());
    for &(name, value) in rows {
        let value = if value.trim().is_empty() {
            "Unknown"
        } else {
            value
        };
        group = group.child(
            row()
                .w_full()
                .gap(12.)
                .child(label(name, 13., 470., GRAY).w(key_width).wrap())
                .child(
                    label(value, 13., 500., WHITE)
                        .w((width - key_width - 12.).max(1.))
                        .wrap_anywhere()
                        .selectable(true),
                ),
        );
    }
    group
}

fn pick<'a>(key: &str, inventory: &'a Value, data: &'a Value) -> &'a Value {
    inventory
        .get(key)
        .filter(|value| !value.is_null())
        .unwrap_or(&data[key])
}

pub(super) fn report(s: &State, width: f32) -> El {
    let data = &s.ui.data;
    let inv = &s.ui.inventory_data;
    let env = pick("environment", inv, data);
    let runtime = pick("runtime", data, inv);
    let d = pick("runtimeDiagnostics", inv, data);
    let available = d["reachable"] == true || pick("dockerAvailable", inv, data) == true;
    let loading = data["loading"] == true;
    let (title, color) = if available {
        ("Runtime reachable", GREEN)
    } else if loading {
        ("Checking runtime…", GRAY)
    } else {
        ("Runtime unavailable", AMBER)
    };
    let name = flavor(first(
        &[
            &d["dockerFlavor"],
            &runtime["dockerFlavor"],
            &env["dockerFlavor"],
        ],
        "",
    ));
    let detail = first(
        &[
            &d["diagnosticMessage"],
            &env["diagnosticMessage"],
            &runtime["detail"],
            &data["error"],
        ],
        "",
    );
    let mut header = col().gap(6.).w_full().child(
        row()
            .w_full()
            .center_y()
            .gap(9.)
            .child(
                el().size(8., 8.)
                    .radius(4.)
                    .fill(Color::srgb(color))
                    .a11y_hidden(),
            )
            .child(
                label(format!("{name}   ·   {title}"), 15., 600., color)
                    .role("status")
                    .wrap()
                    .shrink(),
            ),
    );
    if !detail.is_empty() {
        header = header.child(note(detail).selectable(true));
    }
    let cgroup = [txt(&d["cgroupDriver"]), txt(&d["cgroupVersion"])]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" / ");
    let security = list(&d["securityOptions"])
        .iter()
        .map(txt)
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(", ");
    let containers = &d["containers"];
    let images = list(pick("images", inv, data)).len().to_string();
    let detected = format!(
        "{} running   ·   {} paused   ·   {} stopped",
        count(&containers["running"]),
        count(&containers["paused"]),
        count(&containers["stopped"])
    );
    let mut body = col()
        .w_full()
        .gap(22.)
        .child(header)
        .child(group(
            "Engine",
            width,
            &[
                (
                    "Endpoint",
                    first(
                        &[
                            &d["dockerHost"],
                            &runtime["dockerHost"],
                            &env["dockerHost"]["raw"],
                        ],
                        "Default Docker host",
                    ),
                ),
                (
                    "Server version",
                    first(&[&d["serverVersion"], &env["daemonVersion"]], ""),
                ),
                ("API version", txt(&d["apiVersion"])),
                (
                    "Operating system",
                    first(&[&d["operatingSystem"], &d["os"]], ""),
                ),
                ("Architecture", first(&[&d["arch"], &env["arch"]], "")),
                ("Kernel", txt(&d["kernelVersion"])),
                ("Docker root", txt(&d["dockerRootDir"])),
            ],
        ))
        .child(group(
            "Configuration",
            width,
            &[
                ("Storage driver", txt(&d["storageDriver"])),
                ("Cgroup", &cgroup),
                ("Logging driver", txt(&d["loggingDriver"])),
                ("Rootless", yes_no(&d["rootless"])),
                ("Live restore", yes_no(&d["liveRestoreEnabled"])),
                (
                    "Security",
                    if security.is_empty() {
                        "None reported"
                    } else {
                        &security
                    },
                ),
            ],
        ))
        .child(group(
            "Resources",
            width,
            &[
                ("Containers", &detected),
                (
                    "Images",
                    &d["images"]
                        .as_u64()
                        .map(|n| n.to_string())
                        .unwrap_or_else(|| images.clone()),
                ),
                ("CPUs", &count(&d["cpus"])),
                ("Memory", &bytes(&d["memoryBytes"])),
                ("Docker free", &bytes(&data["storage"]["freeBytes"])),
                ("Images used", &bytes(&data["storage"]["usedBytes"])),
            ],
        ))
        .child(group(
            "Launcher inventory",
            width,
            &[
                ("Versions", &images),
                (
                    "Local Instances",
                    &list(pick("containers", data, inv)).len().to_string(),
                ),
                (
                    "Remote Instances",
                    &list(pick("remoteInstances", data, inv)).len().to_string(),
                ),
                (
                    "Storage volumes",
                    &list(pick("volumes", inv, data)).len().to_string(),
                ),
            ],
        ));
    let warnings: Vec<_> = list(&d["warnings"])
        .iter()
        .map(|item| ("Docker", txt(item)))
        .collect();
    if !warnings.is_empty() {
        body = body.child(group("Warnings", width, &warnings));
    }
    body.child(launcher(s, width))
}

fn endpoint(s: &State) -> &str {
    let inv = &s.ui.inventory_data;
    first(
        &[
            &inv["environment"]["dockerHost"]["raw"],
            &inv["runtimeDiagnostics"]["dockerHost"],
            &s.ui.data["runtime"]["dockerHost"],
        ],
        "",
    )
}

fn remove(s: &mut State, name: Option<&str>) {
    let selected = endpoint(s).to_owned();
    let (title, detail, confirm, action, body) = match name {
        Some(name) => (
            format!("Remove storage volume {name}?"),
            "This permanently deletes the data in this volume.",
            "Remove",
            "removeVolume",
            json!({"volumeName":name}),
        ),
        None => (
            "Clear unused storage volumes?".to_owned(),
            "Docker will permanently delete data in unused volumes on the selected runtime.",
            "Clear unused",
            "pruneVolumes",
            json!({}),
        ),
    };
    ask(s, &title, detail, confirm, true, move |s| {
        if s.ui.busy || s.ui.settings.removing || endpoint(s) != selected {
            problem(
                s,
                "The runtime changed or became busy. Review the volume list and try again.",
            );
            return;
        }
        s.ui.settings.removing = true;
        call(s, action, body, |s, result| {
            s.ui.settings.removing = false;
            match result {
                Ok(_) => refresh(s),
                Err(error) => problem(s, error),
            }
        });
    });
}

pub(super) fn volumes(s: &State, w: f32) -> El {
    let inv = &s.ui.inventory_data;
    let data = &s.ui.data;
    let rows = list(pick("volumes", inv, data));
    let available = pick("dockerAvailable", inv, data) == true;
    let enabled = available && !s.ui.busy && !s.ui.settings.removing && data["loading"] != true;
    let suffix = if rows.len() == 1 { "" } else { "s" };
    let mut body = col().w_full().gap(14.).child(
        row()
            .w_full()
            .gap(10.)
            .center_y()
            .child(label(
                format!("{} storage volume{suffix}", rows.len()),
                17.,
                600.,
                WHITE,
            ))
            .child(spacer())
            .child(button(
                "volumes-prune",
                "Clear unused",
                Style::Danger,
                enabled && !rows.is_empty(),
                |s| remove(s, None),
            )),
    );
    if rows.is_empty() {
        return body.child(note(if data["loading"] == true {
            "Checking for storage volumes…"
        } else if !available {
            "Start the Docker runtime to see its storage volumes."
        } else {
            "No storage volumes found on this runtime."
        }));
    }
    for (index, volume) in rows.iter().enumerate() {
        let name = txt(&volume["name"]).to_owned();
        let driver = [txt(&volume["driver"]), txt(&volume["scope"])]
            .into_iter()
            .filter(|item| !item.is_empty())
            .collect::<Vec<_>>()
            .join("   ·   ");
        let mut description = col()
            .w((w - 108.).max(1.))
            .gap(4.)
            .child(caption(&name).wrap_anywhere().selectable(true));
        if !driver.is_empty() {
            description = description.child(note(driver));
        }
        if let Some(path) = volume["mountpoint"].as_str().filter(|s| !s.is_empty()) {
            description = description.child(note(path).wrap_anywhere().selectable(true));
        }
        let aria = format!("Remove storage volume {name}");
        body = body.child(line()).child(
            row()
                .w_full()
                .center_y()
                .gap(10.)
                .child(description)
                .child(spacer())
                .child(
                    button(
                        format!("volume-{index}"),
                        "Remove",
                        Style::Danger,
                        enabled && !name.is_empty(),
                        move |s| remove(s, Some(&name)),
                    )
                    .label(aria),
                ),
        );
    }
    body
}

#[derive(Default)]
pub(super) struct Updates {
    expanded: bool,
    installed: String,
    content: String,
    requested: String,
    preparing: bool,
}

fn expand(s: &mut State) {
    let u = &mut s.ui.settings.updates;
    u.expanded = !u.expanded;
    if !u.expanded || !u.installed.is_empty() {
        return;
    }
    raw(s, "get-app-version", Value::Null, |s, r| match r {
        Ok(v) => s.ui.settings.updates.installed = txt(&v).into(),
        Err(e) => problem(s, e),
    });
    raw(s, "get-content-version", Value::Null, |s, r| {
        if let Ok(v) = r {
            s.ui.settings.updates.content = txt(&v).into()
        }
    });
}

fn version_target(requested: &str, current: &str) -> Option<String> {
    let raw = if requested.trim().is_empty() {
        current
    } else {
        requested
    };
    crate::service::launcher_tag(raw).ok()
}

fn can_prepare(s: &State) -> bool {
    s.resources.as_ref().is_some_and(|r| r.packaged && !r.smoke)
        && !s.ui.settings.updates.preparing
        && !s.applying_update
        && !s.ui.busy
        && matches!(
            txt(&s.splash.update["state"]),
            "error" | "update-available" | "up-to-date" | "no-release" | "downloaded"
        )
}

fn prepare(s: &mut State) {
    if !can_prepare(s) {
        return;
    }
    let u = &s.ui.settings.updates;
    let Some(tag) = version_target(&u.requested, &u.installed) else {
        return problem(s, "Enter a Launcher version such as v1.11.");
    };
    let replace = if s.splash.update["state"] == "downloaded" {
        " This replaces your pending update."
    } else {
        ""
    };
    ask(
        s,
        &format!("Download Launcher {tag}?"),
        &format!(
            "Launcher will verify the release for this platform and ask again before installation.{replace}"
        ),
        "Download",
        false,
        move |s| {
            if !can_prepare(s) {
                return;
            }
            s.ui.settings.updates.preparing = true;
            raw(
                s,
                "launcher-debug-reinstall",
                json!({"version":tag}),
                |s, r| {
                    s.ui.settings.updates.preparing = false;
                    update_feedback(s, r);
                },
            );
        },
    )
}

fn launcher(s: &State, width: f32) -> El {
    let u = &s.ui.settings.updates;
    let update = &s.splash.update;
    let mut body = panel().key("launcher-updates").child(
        row()
            .w_full()
            .center_y()
            .gap(10.)
            .child(label("Launcher updates", 16., 620., WHITE).role("heading"))
            .child(spacer())
            .child(button(
                "launcher-expand",
                if u.expanded { "Collapse" } else { "Details" },
                Style::Normal,
                true,
                expand,
            )),
    );
    if !u.expanded {
        return body;
    }
    let system = format!("{}  ·  {}", std::env::consts::OS, std::env::consts::ARCH);
    body = body.child(group(
        "Installed",
        width - 32.,
        &[
            ("Launcher", &u.installed),
            ("Setup guide", &u.content),
            ("Platform", &system),
        ],
    ));
    if !s.resources.as_ref().is_some_and(|r| r.packaged && !r.smoke)
        || update["state"] == "disabled"
    {
        return body.child(note("Update controls are available in packaged builds."));
    }
    let status = txt(&update["state"]);
    let mut msg = txt(&update["message"]).to_owned();
    if status == "downloading"
        && let Some(fraction) = update["progress"].as_f64()
    {
        msg.push_str(&format!("  {:.0}%", fraction.clamp(0., 1.) * 100.));
    }
    if !msg.is_empty() {
        body = body.child(
            label(msg, 13., 490., if status == "error" { RED } else { GRAY })
                .w_full()
                .wrap()
                .role("status"),
        );
    }
    let available = can_prepare(s);
    let action = match status {
        "up-to-date" | "no-release" => Some(("check", "Check for updates")),
        "error" => Some(("check", "Retry update check")),
        "update-available" => Some(("download", "Download update")),
        "downloaded" => Some((
            "install",
            match txt(&update["button"]) {
                label @ ("Install and restart"
                | "Open installer"
                | "Open disk image"
                | "Show AppImage") => label,
                _ => "Install update",
            },
        )),
        _ => None,
    };
    if let Some((action, text)) = action {
        let blocked = action == "install" && dirty(s);
        body = body.child(row().w_full().child(button(
            "launcher-update",
            text,
            Style::Primary,
            available && !blocked,
            move |s| toolbar(s, action),
        )));
        if blocked {
            body = body.child(note(
                "Save your Docker project before installing this update.",
            ));
        }
    }
    let valid = version_target(&u.requested, &u.installed).is_some();
    body = body
        .child(line())
        .child(caption("Reinstall a stable release"))
        .child(note(
            "Leave the version blank to download the installed release again.",
        ))
        .child(
            row()
                .w_full()
                .center_y()
                .gap(10.)
                .child(
                    field(
                        s,
                        "launcher-version",
                        &u.requested,
                        "Version, e.g. v1.11",
                        false,
                        |s, v| s.ui.settings.updates.requested = v,
                    )
                    .grow(1.)
                    .shrink(),
                )
                .child(button(
                    "launcher-reinstall",
                    "Download release…",
                    Style::Normal,
                    available && valid,
                    prepare,
                )),
        );
    if !valid && !u.requested.trim().is_empty() {
        body = body.child(label(
            "Enter a release version such as v1.11.",
            13.,
            490.,
            RED,
        ));
    }
    body
}

#[cfg(test)]
mod update_tests {
    use super::*;

    #[test]
    fn manual_results_distinguish_failure_and_blocked_handoff_from_success() {
        let mut s = State::default();
        for (state, ok, text) in [
            ("error", false, "Could not check for Launcher updates."),
            (
                "downloaded",
                false,
                "Could not open the installer. Try again.",
            ),
            ("up-to-date", true, "Launcher is up to date."),
            (
                "no-release",
                true,
                "No compatible Launcher update was found.",
            ),
        ] {
            update_feedback(&mut s, Ok(json!({"state":state, "ok":ok, "message":text})));
            let notice = s.ui.notice.take().unwrap();
            assert_eq!(notice.text, text);
            assert_eq!(notice.error, !ok);
        }
        // Declining the native installer prompt keeps the verified file ready.
        update_feedback(&mut s, Ok(json!({"state":"downloaded","ok":true})));
        assert!(s.ui.notice.is_none());
    }

    #[test]
    fn reinstall_selects_only_canonical_release_tags() {
        assert_eq!(version_target(" ", "1.11").as_deref(), Some("v1.11"));
        assert_eq!(version_target("V1.10.0", "1.11").as_deref(), Some("v1.10"));
        assert_eq!(version_target("1.10.2", "1.11").as_deref(), Some("v1.10.2"));
        for invalid in [
            "v1.2-beta",
            "https://example.invalid/v1.2",
            "../v1.2",
            "1.2.3.4",
        ] {
            assert!(version_target(invalid, "1.11").is_none());
        }
    }
}
