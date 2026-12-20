//! Native Launcher navigation, health and Instance actions. This view only mirrors the main
//! document's aggregate presentation state. It cannot select a server, run
//! Docker, perform an update or grant access by itself.

use crate::{MAIN, State};
use rune::{Color, El, Icon, Image, Tx, col, el, icon, row, spacer, text, tok::TextStyle};
use serde::Deserialize;
use wry::WebView;

#[derive(Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Section {
    Sessions,
    Versions,
    Advanced,
    Settings,
}

#[derive(Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
enum UpdateState {
    Disabled,
    Checking,
    UpToDate,
    Error,
    UpdateAvailable,
    Downloading,
    Downloaded,
    Installing,
}

#[derive(Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum CreateReason {
    Versions,
    Busy,
}

#[derive(Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct InstanceTools {
    create: bool,
    create_reason: Option<CreateReason>,
    connect: bool,
    runtime: Option<bool>,
}

#[derive(Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    #[serde(default)]
    tools: Option<InstanceTools>,
    section: Section,
    active: bool,
    blocked: bool,
    loading: bool,
    loaded: bool,
    failed: bool,
    available: bool,
    local: u32,
    running: u32,
    remote: u32,
    online: u32,
    checking: bool,
    update: UpdateState,
    percent: u8,
    install: String,
}

impl Snapshot {
    pub fn tools_ready(&self) -> bool {
        self.tools.is_some()
    }
}

pub fn acknowledge(web: &WebView, tools: bool) {
    let _ = web.evaluate_script("window.dispatchEvent(new Event('dm:dashboard-ready'))");
    if tools {
        let _ = web.evaluate_script("window.dispatchEvent(new Event('dm:instance-tools-ready'))");
    }
}

// The native slot fills the full window for every Instance, including when a
// dialog temporarily hides the live page or a tab is being dragged. Keep the
// trusted document mounted through all transitions.
pub fn width(state: &State, key: &str, window_width: f32) -> f32 {
    if key == MAIN && state.active.is_none() && state.dashboard.as_ref().is_some_and(|s| !s.active)
    {
        (window_width * 0.19).round().clamp(184., 256.)
    } else {
        0.
    }
}

fn send_action(state: &mut State, action: &'static str, tx: &mut Tx) {
    if let Some(snapshot) = &state.dashboard
        && !snapshot.active
        && !snapshot.blocked
        && snapshot.update != UpdateState::Installing
        && let Some(web) = state
            .documents
            .get(MAIN)
            .and_then(|d| d.surface.web.as_ref())
    {
        // Static commands only. The page checks its current modal and update
        // state again before dispatching a named action.
        let _ = web.evaluate_script(&format!(
            "window.dispatchEvent(new CustomEvent('dm:dashboard-action',{{detail:{}}}))",
            serde_json::json!(action)
        ));
        tx.focus_when_shown("launcher", false);
    }
}

const WHITE: u32 = 0xf4f4f4;
const GRAY: u32 = 0xb5b9c3;
const SOFT_BLUE: u32 = 0x9abaef;
const GREEN: u32 = 0x68d89f;
const AMBER: u32 = 0xefbd70;
const LINE: u32 = 0x303339;

const fn glyph(name: &'static str, body: &'static str) -> Icon {
    Icon {
        name,
        view: 24.,
        body,
    }
}

static GRID: Icon = glyph(
    "a0-instances",
    r#"<g stroke="currentColor" stroke-width="1.8" fill="none"><rect x="3" y="3" width="7" height="7" rx="1.4"/><rect x="14" y="3" width="7" height="7" rx="1.4"/><rect x="3" y="14" width="7" height="7" rx="1.4"/><rect x="14" y="14" width="7" height="7" rx="1.4"/></g>"#,
);
static BOOK: Icon = glyph(
    "a0-docs",
    r#"<path d="M12 6v14C9 17 6 17 2 17V4c4 0 7 0 10 2 3-2 6-2 10-2v13c-4 0-7 0-10 3" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"/>"#,
);
static CHART: Icon = glyph(
    "a0-api",
    r#"<path d="M4 4v16h16M9 15V9m5 6V4m5 11v-4" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"/>"#,
);
static HELP: Icon = glyph(
    "a0-support",
    r#"<g stroke="currentColor" stroke-width="1.7" fill="none" stroke-linecap="round"><circle cx="12" cy="12" r="9.5"/><path d="M9 9a3 3 0 1 1 4.6 2.5c-1.2.7-1.6 1.1-1.6 2.3m0 3v.1"/></g>"#,
);
static DOWNLOAD: Icon = glyph(
    "a0-download",
    r#"<path d="M12 3v11m-5-5 5 5 5-5M4 15v4a1 1 0 0 0 1 1h14a1 1 0 0 0 1-1v-4" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
);
static TERMINAL: Icon = glyph(
    "a0-terminal",
    r#"<rect x="2" y="4" width="20" height="16" rx="2" fill="none" stroke="currentColor" stroke-width="1.8"/><path d="m6 9 3 3-3 3m6 0h5" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
);
static SETTINGS: Icon = glyph(
    "a0-settings",
    r#"<path d="M4 7h3m6 0h7M4 17h7m6 0h3" stroke="currentColor" stroke-linecap="round" stroke-width="1.8"/><g stroke="currentColor" stroke-width="1.8" fill="none"><circle cx="10" cy="7" r="3"/><circle cx="14" cy="17" r="3"/></g>"#,
);
static ARROW: Icon = glyph(
    "a0-link",
    r#"<path d="M6 18 18 6M7 6h11v11" fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="1.8"/>"#,
);
static REFRESH: Icon = glyph(
    "a0-refresh",
    r#"<path d="M20 12a8 8 0 1 1-2-5.3L20 9M20 4v5h-5" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
);

fn button(action: &'static str, label: &str, enabled: bool) -> El {
    let button = row()
        .key(format!("dashboard-{action}"))
        .role("button")
        .label(label.to_owned())
        .w_full()
        .px(10.)
        .h(34.)
        .gap(9.)
        .center_y()
        .radius(6.)
        .focus_ring(2., 1., Color::srgb(SOFT_BLUE));
    if enabled {
        button
            .focusable(true)
            .hover(Color::srgb(0x292c32))
            .press(Color::srgb(0x353941))
            .on_press(move |s: &mut State, tx: &mut Tx| send_action(s, action, tx))
    } else {
        button.disabled(true)
    }
}

fn link(action: &'static str, label: &'static str, glyph: &'static Icon) -> El {
    button(action, label, true)
        .h(33.)
        .child(icon(glyph, 16.).color(Color::srgb(GRAY)).a11y_hidden())
        .child(
            text(label)
                .font(rune::tok::type_::BODY)
                .color(Color::srgb(GRAY))
                .a11y_hidden(),
        )
        .child(spacer())
        .child(icon(&ARROW, 14.).color(Color::srgb(GRAY)).a11y_hidden())
}

fn navigation(s: &Snapshot) -> El {
    let mut nav = col()
        .role("navigation")
        .label("Launcher sections")
        .gap(3.)
        .w_full();
    for (section, action, label, image) in [
        (Section::Sessions, "sessions", "Instances", &GRID),
        (Section::Versions, "versions", "Versions", &DOWNLOAD),
        (Section::Advanced, "advanced", "Advanced", &TERMINAL),
        (Section::Settings, "settings", "Settings", &SETTINGS),
    ] {
        let selected = section == s.section;
        let mut item = button(action, label, true).h(40.).a11y_selected(selected);
        if selected {
            item = item
                .fill(Color::srgb(0x223450))
                .hover(Color::srgb(0x2c4065));
        }
        item = item
            .child(
                icon(image, 18.)
                    .color(if selected {
                        Color::srgb(SOFT_BLUE)
                    } else {
                        Color::srgb(GRAY)
                    })
                    .a11y_hidden(),
            )
            .child(
                text(label)
                    .font(TextStyle::new(14., 500.))
                    .color(if selected {
                        Color::srgb(WHITE)
                    } else {
                        Color::srgb(GRAY)
                    })
                    .a11y_hidden(),
            );
        if action == "sessions" && s.loaded && !s.failed {
            let total = s.local.saturating_add(s.remote);
            item =
                item.child(spacer())
                    .child(
                        text(count(total))
                            .font(rune::tok::type_::LABEL)
                            .color(if selected {
                                Color::srgb(SOFT_BLUE)
                            } else {
                                Color::srgb(GRAY)
                            }),
                    );
        }
        nav = nav.child(item);
    }
    nav
}

fn count(n: u32) -> String {
    if n > 999 {
        "999+".to_owned()
    } else {
        n.to_string()
    }
}

fn status(label: &'static str, detail: String, color: Color) -> El {
    row()
        .w_full()
        .px(7.)
        .gap(5.)
        .h(24.)
        .center_y()
        .role("status")
        .label(format!("{label} {detail}"))
        .child(el().size(7., 7.).radius(3.5).fill(color).a11y_hidden())
        .child(
            text(label)
                .font(rune::tok::type_::LABEL)
                .color(Color::srgb(GRAY))
                .a11y_hidden(),
        )
        .child(spacer())
        .child(
            text(detail)
                .font(rune::tok::type_::LABEL)
                .color(Color::srgb(WHITE))
                .a11y_hidden(),
        )
}

fn health(s: &Snapshot) -> El {
    let mut rows = col().w_full();
    if s.failed {
        return rows.child(status(
            "Inventory",
            "Unavailable".into(),
            Color::srgb(AMBER),
        ));
    }
    if !s.loaded {
        return rows.child(status("Instances", "Checking…".into(), Color::srgb(GRAY)));
    }
    if s.available {
        let running = s.running.min(s.local);
        rows = rows.child(status(
            "Local",
            format!("{} running", count(running)),
            if running > 0 {
                Color::srgb(GREEN)
            } else {
                Color::srgb(GRAY)
            },
        ));
    } else {
        rows = rows.child(status("Docker", "Unavailable".into(), Color::srgb(GRAY)));
    }
    let online = s.online.min(s.remote);
    let (detail, color) = if s.remote == 0 {
        ("None saved".into(), Color::srgb(GRAY))
    } else if s.checking && online == 0 {
        ("Checking…".into(), Color::srgb(GRAY))
    } else {
        (
            if s.remote > 99 {
                format!("{} online", count(online))
            } else {
                format!("{online}/{} online", s.remote)
            },
            if online == s.remote {
                Color::srgb(GREEN)
            } else if s.checking {
                Color::srgb(GRAY)
            } else {
                Color::srgb(AMBER)
            },
        )
    };
    rows.child(status("Remote", detail, color))
}

fn update(s: &Snapshot) -> Option<El> {
    let (action, label, enabled, primary) = match s.update {
        UpdateState::Disabled => return None,
        UpdateState::Checking => ("checking", "Checking…".into(), false, false),
        UpdateState::Error | UpdateState::UpToDate => {
            ("check", "Check for updates".into(), true, false)
        }
        UpdateState::UpdateAvailable => ("download", "Download update".into(), true, true),
        UpdateState::Downloading => (
            "downloading",
            format!("Downloading {}%", s.percent.min(100)),
            false,
            false,
        ),
        UpdateState::Installing => ("installing", "Preparing update…".into(), false, false),
        UpdateState::Downloaded => {
            let label = match s.install.as_str() {
                "Open disk image" | "Open installer" | "Show AppImage" | "Install and restart" => {
                    &s.install
                }
                _ => "Install update",
            };
            ("install", label.into(), true, true)
        }
    };
    let mut item = button(action, &label, enabled).center();
    if primary {
        item = item
            .fill(Color::srgb(0x2b5ab9))
            .hover(Color::srgb(0x3569cf));
    }
    Some(
        item.child(
            text(label)
                .font(rune::tok::type_::LABEL)
                .color(if primary {
                    Color::srgb(WHITE)
                } else {
                    Color::srgb(GRAY)
                })
                .a11y_hidden(),
        ),
    )
}

pub(super) const TOOLS_HEIGHT: f32 = 80.;
static PLUS: Icon = glyph(
    "a0-add-instance",
    r#"<path d="M12 5v14M5 12h14" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"/>"#,
);
static LINK: Icon = glyph(
    "a0-connect-instance",
    r#"<path d="M8 16 16 8M10 6l2-2a5.65 5.65 0 0 1 8 8l-2 2M14 18l-2 2a5.65 5.65 0 0 1-8-8l2-2" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round"/>"#,
);
fn action_button(
    action: &'static str,
    label: &'static str,
    image: &'static Icon,
    primary: bool,
    enabled: bool,
) -> El {
    let mut item = row()
        .key(format!("dashboard-{action}"))
        .role("button")
        .label(label)
        .h(36.)
        .px(12.)
        .radius(6.)
        .gap(6.)
        .center_y()
        .fill(Color::srgb(if primary { 0x3065d3 } else { 0x2b2e34 }))
        .focus_ring(2., 1., Color::srgb(SOFT_BLUE))
        .child(icon(image, 16.).color(Color::srgb(WHITE)).a11y_hidden())
        .child(
            text(label)
                .font(TextStyle::new(13., 500.))
                .color(Color::srgb(WHITE))
                .a11y_hidden(),
        );
    if enabled {
        item = item
            .focusable(true)
            .hover(Color::srgb(if primary { 0x356edb } else { 0x353941 }))
            .press(Color::srgb(if primary { 0x2651a9 } else { 0x222222 }))
            .on_press(move |state: &mut State, tx: &mut Tx| send_action(state, action, tx));
    } else {
        item = item.disabled(true).opacity(0.48);
    }
    item
}

/// Show the native action row only when this content version exposes its
/// existing dialog handlers. No address, resource id or Docker option crosses
/// the presentation channel. The webview owns the forms and confirmation.
pub fn toolbar(s: &Snapshot, x: f32, width: f32) -> Option<(El, f32)> {
    let tools = s.tools.as_ref()?;
    if s.section != Section::Sessions || s.active {
        return None;
    }
    let compact = width < 762.;
    let mut bar = row()
        .key("instance-tools")
        .absolute(x, 0.)
        .size(width, TOOLS_HEIGHT)
        .center_y()
        .px(if compact { 16. } else { 24. })
        .gap(8.)
        .role("toolbar")
        .label("Instances")
        .child(
            text("Instances")
                .font(TextStyle::new(if compact { 22. } else { 26. }, 600.))
                .color(Color::srgb(WHITE))
                .role("heading"),
        )
        .child(spacer());
    if let Some(enabled) = tools.runtime {
        bar = bar.child(action_button(
            "runtime",
            "Runtime Setup",
            &SETTINGS,
            false,
            enabled,
        ));
    }
    let mut create = action_button(
        "create",
        if compact {
            "Create local"
        } else {
            "Create local Instance"
        },
        &PLUS,
        true,
        tools.create,
    );
    if !tools.create
        && let Some(reason) = &tools.create_reason
    {
        create.set_help(match reason {
            CreateReason::Versions => "Agent Zero versions are not ready yet",
            CreateReason::Busy => "Another operation is running",
        });
    }
    bar = bar.child(create).child(action_button(
        "connect",
        if compact {
            "Add remote"
        } else {
            "Add remote Instance"
        },
        &LINK,
        false,
        tools.connect,
    ));
    if s.blocked || s.update == UpdateState::Installing {
        // Extend the document's modal scrim across the native toolbar.
        bar = bar.inert().child(
            el().absolute(0., 0.)
                .size(width, TOOLS_HEIGHT)
                .fill(Color::srgb(0).alpha(0.56))
                .a11y_hidden(),
        );
    }
    Some((bar, TOOLS_HEIGHT))
}

pub fn rail(s: &Snapshot, wordmark: Option<&Image>, width: f32, height: f32, glass: bool) -> El {
    // Match the 14.5rem HTML header and its 4:1 viewBox. The SVG includes its own inset.
    let mark_width = (width - 10.).min(232.);
    let mut brand = row()
        .key("dashboard-brand")
        .w_full()
        .h(58.)
        .center()
        .role("heading")
        .label("Agent Zero Launcher");
    if let Some(mark) = wordmark {
        brand = brand.child(
            el().absolute(
                (width - 24. - mark_width) / 2.,
                (58. - mark_width / 4.) / 2.,
            )
            .size(mark_width, mark_width / 4.)
            .pixels(mark.pixels())
            .a11y_hidden(),
        );
    }
    let refresh = if s.loading {
        "Refreshing…"
    } else {
        "Refresh"
    };
    let mut content = col()
        .w_full()
        .h_full()
        .px(12.)
        .py(if height < 660. { 10. } else { 16. })
        .gap(if height < 660. { 8. } else { 15. })
        .child(brand)
        .child(navigation(s))
        .child(spacer())
        .child(
            col()
                .role("navigation")
                .label("Agent Zero resources")
                .w_full()
                .child(link("docs", "Docs", &BOOK))
                .child(link("apiDashboard", "API Dashboard", &CHART))
                .child(link("support", "Support", &HELP)),
        )
        .child(el().w_full().h(1.).fill(Color::srgb(LINE)))
        .child(health(s))
        .child(
            button("refresh", refresh, !s.loading)
                .center()
                .fill(Color::srgb(0x292c32))
                .hover(Color::srgb(0x353941))
                .child(icon(&REFRESH, 16.).color(Color::srgb(WHITE)).a11y_hidden())
                .child(
                    text(refresh)
                        .font(rune::tok::type_::TITLE)
                        .color(Color::srgb(WHITE))
                        .a11y_hidden(),
                ),
        );
    if let Some(update) = update(s) {
        content = content.child(update);
    }
    if s.blocked || s.update == UpdateState::Installing {
        content = content.inert().opacity(0.45);
    }
    // AppKit replaces the parent's fill when glass is available. Put the
    // dark tint on a child so text remains legible over bright backgrounds.
    // Keep the fallback and hit targets identical on opaque surfaces.
    let mut panel = row()
        .key("dashboard")
        .size(width, height)
        .fill(Color::srgb(0x191b1f));
    if glass {
        panel = panel.system_material(rune::SystemMaterial::Glass);
        content = content.fill(Color::srgb(0x15171d).alpha(0.68));
    }
    panel.child(content).child(
        el().absolute(width - 1., 0.)
            .size(1., height)
            .fill(Color::srgb(LINE)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_a_ready_home_document_reserves_rail_space() {
        let mut state = State::default();
        assert_eq!(width(&state, MAIN, 800.), 0.);
        let mut data = json!({
            "section":"sessions", "active":false, "blocked":false, "loading":false,
            "loaded":true, "failed":false, "available":false, "local":0, "running":0,
            "remote":2, "online":1, "checking":false, "update":"up-to-date",
            "percent":0, "install":"Install update"
        });
        state.dashboard = Some(serde_json::from_value(data.clone()).unwrap());
        assert_eq!(width(&state, MAIN, 800.), 184.);
        assert_eq!(width(&state, MAIN, 1920.), 256.);
        assert_eq!(width(&state, "instance-tab-1", 1280.), 0.);
        // Either signal may arrive first as the shell and renderer switch tabs.
        state.active = Some(("instance-tab-1".to_owned(), 0., 47.));
        assert_eq!(width(&state, MAIN, 1280.), 0.);
        state.active = None;
        state.dashboard.as_mut().unwrap().active = true;
        assert_eq!(width(&state, MAIN, 1280.), 0.);
        data["tools"] = json!({"create":false, "createReason":"versions", "connect":true});
        assert!(serde_json::from_value::<Snapshot>(data.clone()).is_ok());
        data["tools"]["createReason"] = json!("untrusted text");
        assert!(serde_json::from_value::<Snapshot>(data.clone()).is_err());
        data["tools"] = serde_json::Value::Null;
        data["url"] = json!("https://private.invalid");
        assert!(serde_json::from_value::<Snapshot>(data).is_err());
    }
}
