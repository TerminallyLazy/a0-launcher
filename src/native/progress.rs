//! Foreground operations share one serialized worker slot. The dashboard can
//! reclaim its window during image downloads without canceling that operation.
use super::*;
use crate::showcase;
use std::sync::OnceLock;

#[derive(Default)]
pub(crate) struct Model {
    event: Value,
    hidden: bool,
    dismissed: bool,
    retrying: bool,
    index: usize,
    slides: Vec<(showcase::Slide, rune::Image)>,
    loading: bool,
    last_failure: String,
}

fn walkthrough(p: &Value) -> bool {
    p["type"] == "install"
        && p["status"] == "running"
        && (p["canCancel"] == true
            || p["downloadProgress"].is_number()
            || p["extractProgress"].is_number()
            || ["message", "phase"].iter().any(|&key| {
                let value = txt(&p[key]).to_ascii_lowercase();
                value.contains("download") || value.contains("extract")
            }))
}

fn percent(p: &Value) -> Option<f64> {
    p["progress"]
        .as_f64()
        .filter(|v| v.is_finite() && p["indeterminate"] != true)
        .map(|v| v.clamp(0., 100.))
}

// The worker restarts the clock when Docker changes from download to
// extraction. Only work actually observed in this phase supports an estimate.
fn progress_meta(p: &Value, now_ms: i64) -> String {
    let Some(pct) = percent(p) else {
        return String::new();
    };
    let label = format!("{}%", pct.round() as u8);
    if p["status"] != "running" || p["type"] == "runtime_setup" || pct <= 2. || pct >= 99.5 {
        return label;
    }
    let start = p["progressStartedAt"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| txt(&p["startedAt"]));
    let Ok(start) = chrono::DateTime::parse_from_rfc3339(start) else {
        return label;
    };
    let elapsed = now_ms.saturating_sub(start.timestamp_millis());
    let gained = pct
        - p["progressStartValue"]
            .as_f64()
            .unwrap_or(0.)
            .clamp(0., 100.);
    if elapsed < 15_000 || gained <= 0. {
        return label;
    }
    let left = elapsed as f64 * (100. - pct) / gained;
    if left > 86_400_000. {
        label
    } else if left < 60_000. {
        format!("{label} · <1 min remaining")
    } else {
        format!("{label} · ~{:.0} min remaining", (left / 60_000.).ceil())
    }
}

fn limited(p: &Value) -> bool {
    p["status"] == "failed"
        && (p["errorCode"] == "DOCKER_PULL_RATE_LIMIT"
            || ["error", "detail", "message"].iter().any(|&k| {
                txt(&p[k])
                    .to_ascii_lowercase()
                    .contains("docker hub pull limit reached")
            }))
}

fn migrated(p: &Value) -> bool {
    p["type"] == "migrate_workspace" && p["status"] == "completed"
}

fn migration_summary(p: &Value) -> String {
    let m = &p["workspaceMigration"];
    let display = |name: &str, container: &str, fallback: &str| {
        let label = match txt(&m[name]).trim() {
            "" => fallback,
            name => name,
        };
        match txt(&m[container]).trim() {
            "" => label.to_owned(),
            value if value == label => label.to_owned(),
            value => format!("{label} ({value})"),
        }
    };
    let replacement = display(
        "replacementName",
        "replacementContainerName",
        "the new persistent Instance",
    );
    let old = display("sourceName", "sourceContainerName", "the original Instance");
    format!(
        "Open {replacement} and verify your /a0/usr files before deleting {old}. The original Instance is stopped. To reuse its ports, stop the replacement first."
    )
}

fn load_slides(s: &mut State) {
    if !s.ui.progress.slides.is_empty() || s.ui.progress.loading {
        return;
    }
    let Some((root, app)) = s.root.clone().zip(s.app.clone()) else {
        return;
    };
    s.ui.progress.loading = true;
    let task = rune::task::spawn("Load setup guide", move || {
        let slides = showcase::read_slides(&root);
        app.update(move |s, _| {
            s.ui.progress.loading = false;
            if let Ok(slides) = slides
                && let Some(cache) = &s.splash.images
            {
                s.ui.progress.slides = slides
                    .into_iter()
                    .map(|mut page| {
                        let image = cache.load(std::mem::take(&mut page.bytes));
                        (page, image)
                    })
                    .collect();
            }
        });
    });
    if task.is_err() {
        s.ui.progress.loading = false;
    }
}

pub(super) fn receive(s: &mut State, p: &Value) {
    let m = &mut s.ui.progress;
    let id = txt(&p["opId"]);
    if id.is_empty() {
        return;
    }
    let same = m.event["opId"] == id;
    if !same || p["status"] != m.event["status"] {
        m.hidden = (p["presentation"] == "toast" && !limited(p) && !migrated(p))
            || (same && m.hidden && p["status"] == "canceled");
        m.dismissed = false;
        m.retrying = false;
        m.index = 0;
    }
    m.event = p.clone();
    s.ui.busy = p["status"] == "running";
    if p["type"] == "runtime_setup" {
        return;
    }
    if walkthrough(p) {
        load_slides(s)
    }
    if !s.ui.busy {
        match txt(&p["status"]) {
            "completed" if p["type"] == "install" || p["type"] == "update" => {
                message(s, format!("{} is ready.", txt(&p["targetTag"])))
            }
            "completed" if matches!(txt(&p["type"]), "backup_workspace" | "restore_workspace") => {
                message(s, format!("{} · {}", title(s), detail(p)));
            }
            "failed" if s.ui.progress.hidden => problem(s, detail(p)),
            "canceled" if s.ui.progress.hidden => message(s, "Operation canceled."),
            _ => {}
        }
    }
}
pub(super) fn failures(s: &mut State, data: &Value) {
    if let Some(op) = list(&data["backgroundOperations"])
        .iter()
        .rev()
        .find(|op| op["status"] == "failed")
    {
        let id = txt(&op["opId"]);
        if !id.is_empty() && s.ui.progress.last_failure != id {
            s.ui.progress.last_failure = id.into();
            problem(s, detail(op));
        }
    }
}

pub(super) fn ready(s: &State) -> bool {
    visible(s)
        && s.ui.progress.slides.len() == showcase::FILES.len()
        && s.ui.progress.slides[s.ui.progress.index].1.size().is_some()
}
pub(super) fn visible(s: &State) -> bool {
    let m = &s.ui.progress;
    !m.hidden
        && m.event["type"] != "runtime_setup"
        && s.ui.owner.is_empty()
        && (matches!(txt(&m.event["status"]), "running" | "failed" | "canceled")
            || migrated(&m.event))
}

pub(super) fn background(s: &mut State) {
    if !s.ui.busy || walkthrough(&s.ui.progress.event) {
        s.ui.progress.hidden = true;
        s.ui.progress.dismissed = false;
    }
}

pub(super) fn title(s: &State) -> &str {
    let p = &s.ui.progress.event;
    match txt(&p["status"]) {
        "completed" if migrated(p) => "Workspace saved to persistent storage",
        "failed" if p["type"] == "install" => "Install failed",
        "failed" if p["type"] == "update" => "Update failed",
        "failed" => "Operation failed",
        "canceled" => "Operation canceled",
        _ if !txt(&p["headline"]).is_empty() => txt(&p["headline"]),
        _ => match txt(&p["type"]) {
            "activate" => "Running Agent Zero",
            "start" => "Starting Agent Zero",
            "stop" => "Stopping Agent Zero",
            "install" => "Installing Agent Zero",
            "update" => "Updating Agent Zero",
            "rollback" => "Rolling back Agent Zero",
            "clone_instance" => "Cloning Instance",
            "delete_instance" => "Deleting Instance",
            "migrate_workspace" => "Saving workspace data",
            "backup_workspace" => "Backing up workspace",
            "restore_workspace" => "Restoring workspace",
            "developer_run" => "Running developer image",
            "developer_project" => "Running Docker project",
            _ => "Working on Agent Zero",
        },
    }
}
fn phase(p: &Value) -> &str {
    ["phase", "message", "detail"]
        .iter()
        .map(|&k| txt(&p[k]))
        .find(|v| !v.is_empty())
        .unwrap_or("Please wait…")
}
fn detail(p: &Value) -> &str {
    ["error", "detail", "message"]
        .iter()
        .map(|&k| txt(&p[k]))
        .find(|v| !v.is_empty())
        .unwrap_or(if p["status"] == "failed" {
            "The operation could not be completed."
        } else {
            "Please wait…"
        })
}

pub(super) fn poll(s: &State, tx: &mut Tx) -> bool {
    let event = &s.ui.progress.event;
    if s.ui.busy
        && percent(event).is_none()
        && tx.window_visible()
        && (visible(s)
            || s.ui.modal.starts_with("runtime.")
            || (!s.ui.progress.dismissed && active(s).is_empty()))
    {
        tx.wake_after(Duration::from_millis(50));
        return true;
    }
    false
}

pub(super) fn bar(w: f32, progress: Option<f64>) -> El {
    static START: OnceLock<Instant> = OnceLock::new();
    let (x, width) = if let Some(value) = progress {
        (0., w * (value.clamp(0., 100.) as f32 / 100.))
    } else {
        let t = START.get_or_init(Instant::now).elapsed().as_secs_f32();
        ((t * 3.).sin().mul_add(0.5, 0.5) * w * 0.71, w * 0.29)
    };
    let base = el()
        .size(w, 6.)
        .radius(3.)
        .fill(Color::srgb(0x303540))
        .role("progressbar")
        .label(progress.map_or_else(|| "Working".into(), |p| format!("{p:.0}%")));
    if width <= 0. {
        return base;
    }
    base.child(
        el().absolute(x, 0.)
            .size(width, 6.)
            .radius(3.)
            .linear_gradient(
                std::f32::consts::FRAC_PI_2,
                [(0., Color::srgb(0x4776df)), (1., Color::srgb(0x84b6ff))],
            ),
    )
}

fn slide(s: &State, w: f32, h: f32) -> El {
    let m = &s.ui.progress;
    let Some((page, image)) = m.slides.get(m.index) else {
        return el();
    };
    let media = (h - 278.).clamp(108., (w * 0.56).max(109.));
    let mut frame = el()
        .size(w, media)
        .radius(8.)
        .fill(Color::srgb(0x0b0c10))
        .role("img")
        .label(page.media_label.clone());
    if let Some([iw, ih]) = image.size() {
        let scale = (w / iw as f32).min(media / ih as f32);
        let (iw, ih) = (iw as f32 * scale, ih as f32 * scale);
        frame = frame.child(
            el().absolute((w - iw) / 2., (media - ih) / 2.)
                .size(iw, ih)
                .pixels(image.pixels()),
        );
    } else {
        frame = frame.child(el().size(w, media).pixels(image.pixels()));
    }
    let count = m.slides.len();
    let mut pages = row().w_full().center_y().gap(4.).child(
        button("guide-prev", "‹", Style::Normal, true, move |s| {
            let index = &mut s.ui.progress.index;
            *index = (*index + count - 1) % count
        })
        .w(34.)
        .h(30.)
        .label("Previous slide"),
    );
    for (i, (page, _)) in m.slides.iter().enumerate() {
        let current = m.index == i;
        pages = pages.child(
            row()
                .key(format!("slide-{i}"))
                .role("button")
                .label(page.title.clone())
                .checked(current)
                .h(30.)
                .w(if current { 20. } else { 13. })
                .center()
                .focusable(true)
                .child(
                    el().size(if current { 20. } else { 9. }, 5.)
                        .radius(2.5)
                        .fill(Color::srgb(if current { BLUE } else { 0x565c69 })),
                )
                .on_press(move |s: &mut State, _: &mut Tx| s.ui.progress.index = i),
        );
    }
    pages = pages
        .child(spacer())
        .child(label(
            format!("{} of {count}", m.index + 1),
            12.,
            500.,
            GRAY,
        ))
        .child(
            button("guide-next", "›", Style::Normal, true, move |s| {
                s.ui.progress.index = (s.ui.progress.index + 1) % count
            })
            .w(34.)
            .h(30.)
            .label("Next slide"),
        );
    col()
        .w_full()
        .gap(10.)
        .child(frame)
        .child(label(&page.title, 16., 660., WHITE).wrap())
        .child(note(&page.description))
        .child(pages)
}

fn cancel(p: &Value) -> El {
    let id = txt(&p["opId"]).to_owned();
    let title = if matches!(txt(&p["type"]), "install" | "update" | "developer_run") {
        "Cancel download"
    } else {
        "Cancel"
    };
    button(
        "cancel-operation",
        title,
        Style::Danger,
        p["canCancel"] == true,
        move |s| {
            if s.ui.progress.event["opId"] == id && s.ui.progress.event["canCancel"] == true {
                fire(s, "cancel", json!({"opId":id}))
            }
        },
    )
}

fn retry(s: &mut State, id: &str) {
    let m = &mut s.ui.progress;
    let p = &m.event;
    // A failed Create drops its pending launch and credentials. Retrying
    // this pull alone must never cause an implicit Instance activation.
    if m.retrying
        || !limited(p)
        || p["opId"] != id
        || txt(&p["targetTag"]).is_empty()
        || !matches!(txt(&p["type"]), "install" | "update")
    {
        return;
    }
    let request = json!({"tag":p["targetTag"],"operationType":p["type"]});
    let id = id.to_owned();
    m.retrying = true;
    call(s, "install", request, move |s, result| {
        if s.ui.progress.event["opId"] != id {
            return;
        }
        s.ui.progress.retrying = false;
        match result {
            Ok(v) if !txt(&v["opId"]).is_empty() => background(s),
            Ok(_) => problem(s, "The download did not start. Try again."),
            Err(e) => problem(s, e),
        }
    });
}

fn phase_row(p: &Value) -> El {
    let label_text = phase(p);
    let mut line = row().w_full().center_y().gap(10.).child(
        label(label_text, 14., 580., WHITE)
            .shrink()
            .grow(1.)
            .truncate()
            .help_when_truncated(label_text),
    );
    let meta = progress_meta(p, chrono::Utc::now().timestamp_millis());
    if !meta.is_empty() {
        line = line.child(label(meta, 13., 510., GRAY));
    }
    line
}
pub(super) fn dialog(s: &State, w: f32, h: f32) -> El {
    let p = &s.ui.progress.event;
    let mut body = col().w_full().gap(14.);
    let mut actions = row().w_full().center_y().gap(8.);
    // Keep all actions, the phase and the bar outside the scrollable area,
    // including at minimum window height and while a notice is present.
    let available = (h - if s.ui.notice.is_some() { 70. } else { 0. }).max(150.);
    if s.ui.busy {
        if walkthrough(p) {
            let guide = col()
                .key("install-guide")
                .w_full()
                .max_h(available - 111.)
                .scroll(rune::ScrollSpec::default())
                .child(slide(s, w, available));
            body = body.child(guide);
        }
        body = body.child(phase_row(p)).child(bar(w - 2., percent(p)));
        if p["canCancel"] == true {
            actions = actions.child(cancel(p));
        }
        if walkthrough(p) {
            actions = actions.child(spacer()).child(button(
                "background",
                "Download in background",
                Style::Primary,
                true,
                background,
            ));
        } else if p["canCancel"] != true {
            return body;
        }
    } else {
        let summary = if migrated(p) {
            migration_summary(p)
        } else {
            detail(p).into()
        };
        body = body.child(
            col()
                .key("operation-detail")
                .w_full()
                .max_h(available - 50.)
                .scroll(rune::ScrollSpec::default())
                .child(note(summary).selectable(true)),
        );
        actions = actions
            .child(button(
                "dismiss-progress",
                "Close",
                Style::Normal,
                true,
                background,
            ))
            .child(spacer());
        if limited(p) {
            let id = txt(&p["opId"]).to_owned();
            let login_id = id.clone();
            let enabled = !s.ui.progress.retrying
                && !txt(&p["targetTag"]).is_empty()
                && matches!(txt(&p["type"]), "install" | "update");
            actions = actions
                .child(button(
                    "retry-pull",
                    "Retry",
                    Style::Normal,
                    enabled,
                    move |s| retry(s, &id),
                ))
                .child(button(
                    "registry-login",
                    "Docker login",
                    Style::Primary,
                    !s.ui.progress.retrying,
                    move |s| {
                        if s.ui.progress.event["opId"] == login_id && limited(&s.ui.progress.event)
                        {
                            fire(s, "openDockerLoginTerminal", Value::Null)
                        }
                    },
                ));
        }
    }
    body.child(actions)
}
pub(super) fn banner(s: &State, w: f32, h: f32) -> El {
    let m = &s.ui.progress;
    let p = &m.event;
    if !s.ui.busy || p["type"] == "runtime_setup" || !m.hidden || m.dismissed {
        return el();
    }
    let mut controls = row().w_full().center_y().gap(8.).child(
        label(title(s), 13., 590., WHITE)
            .shrink()
            .truncate()
            .grow(1.),
    );
    if p["canCancel"] == true {
        controls = controls.child(cancel(p));
    }
    controls = controls
        .child(button("show-progress", "View", Style::Normal, true, |s| {
            s.ui.progress.hidden = false
        }))
        .child(
            button("hide-progress", "×", Style::Quiet, true, |s| {
                s.ui.progress.dismissed = true
            })
            .w(34.)
            .label("Dismiss progress")
            .help("Hide progress without canceling"),
        );
    col()
        .absolute((w - 480.) / 2., h - 120.)
        .w(480.)
        .padding(12.)
        .gap(8.)
        .radius(10.)
        .fill(Color::srgb(0x232731))
        .border(1., Color::srgb(0x3a414c))
        .child(controls)
        .child(phase_row(p))
        .child(bar(454., percent(p)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, Runtime};

    #[test]
    fn estimate_uses_current_phase_only_and_omits_unreliable_samples() {
        let mut event = json!({
            "type":"install","status":"running","startedAt":"1970-01-01T00:00:00Z",
            "message":"Extracting","progressStartedAt":"1970-01-01T00:05:00Z",
            "progressStartValue":20,"progress":40,"downloadProgress":100
        });
        assert_eq!(progress_meta(&event, 314_999), "40%");
        assert_eq!(progress_meta(&event, 360_000), "40% · ~3 min remaining");
        event["progress"] = 90.into();
        assert_eq!(progress_meta(&event, 360_000), "90% · <1 min remaining");
        event["type"] = "runtime_setup".into();
        assert_eq!(progress_meta(&event, 360_000), "90%");
        event["indeterminate"] = true.into();
        assert_eq!(progress_meta(&event, 360_000), "");
    }

    #[test]
    fn background_download_keeps_scope_and_rate_limit_recovery_in_a_small_window() {
        let mut state = State::default();
        let mut event = json!({"type":"install","status":"running","opId":"fixture","targetTag":"latest",
            "message":"Downloading","canCancel":true,"progress":31});
        receive(&mut state, &event);
        let mut ui = Runtime::new(
            state,
            |s, cx| {
                let (w, h) = cx.window_size();
                el().size(w, h).child(overlay(s, MAIN, w, h))
            },
            (800., 600.),
            Env::new(true, 1.),
        );
        ui.frame(0.);
        ui.click("background");
        assert!(!visible(&ui.state));
        assert!(ui.find("show-progress").is_some());
        assert!(ui.find("cancel-operation").is_some());
        event["canCancel"] = false.into();
        ui.update(|s, _| receive(s, &event));
        ui.frame(0.1);
        assert!(ui.find("cancel-operation").is_none());
        ui.click("hide-progress");
        assert!(ui.find("show-progress").is_none());
        event["status"] = "failed".into();
        event["errorCode"] = "DOCKER_PULL_RATE_LIMIT".into();
        event["error"] = "Retry after signing into Docker Hub.\n".repeat(50).into();
        ui.update(|s, _| receive(s, &event));
        ui.frame(0.2);
        assert!(visible(&ui.state));
        for key in ["registry-login", "retry-pull", "dismiss-progress"] {
            let rect = ui
                .elements()
                .into_iter()
                .find(|item| item.key.as_deref() == Some(key))
                .unwrap()
                .rect;
            assert!(
                rect[1] >= 0. && rect[1] + rect[3] <= 600.,
                "{key} off screen {rect:?}"
            );
        }
        ui.click("dismiss-progress");
        assert!(!visible(&ui.state));
    }

    #[test]
    fn completed_migration_calls_out_the_retained_source_until_acknowledged() {
        let mut state = State::default();
        let event = json!({"opId":"fixture","type":"migrate_workspace","status":"completed",
          "workspaceMigration":{"sourceName":"Work","sourceContainerName":"original","replacementName":"Work","replacementContainerName":"replacement"}});
        receive(&mut state, &event);
        assert!(visible(&state));
        let summary = migration_summary(&event);
        assert!(summary.contains("Work (replacement)") && summary.contains("Work (original)"));
        background(&mut state);
        receive(&mut state, &event);
        assert!(!visible(&state));
    }
}
