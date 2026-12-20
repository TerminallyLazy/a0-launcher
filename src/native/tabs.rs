//! Tab navigation and the native content rectangles leased to Instance views.
use super::*;
use crate::dashboard::{ARROW, GRID, REFRESH};
use rune::{Drag, Icon, Phase};
use std::collections::HashSet;

const HEIGHT: f32 = 47.;
#[derive(Default)]
pub(crate) struct Model {
    pub(super) hidden: HashSet<String>,
    pub(super) collapsed_headers: HashSet<String>,
    bounds: Option<(u32, u32)>,
    first: usize,
    collapsed: bool,
    gesture: Option<Gesture>,
    invalidated_press: Option<String>,
    angle: f32,
}

struct Gesture {
    id: String,
    order: Vec<String>,
    deferred: Option<Value>,
    ghost: Option<[f32; 3]>,
    destination: Option<usize>,
}

fn attached(value: &Value) -> Vec<String> {
    list(&value["tabs"])
        .iter()
        .filter(|t| t["detached"] != true)
        .map(|t| txt(&t["id"]).to_owned())
        .collect()
}

pub(crate) fn dragging(s: &State, key: &str) -> bool {
    key == MAIN
        && s.ui
            .strip
            .gesture
            .as_ref()
            .is_some_and(|g| g.ghost.is_some())
}

pub(super) fn poll(s: &mut State, tx: &mut Tx) -> bool {
    if tx.window_visible()
        && list(&s.ui.tabs["tabs"])
            .iter()
            .any(|t| t["loading"] == true)
    {
        let angle = (s.ui.strip.angle + 0.20) % std::f32::consts::TAU;
        s.ui.strip.angle = angle;
        tx.wake_after(Duration::from_millis(36));
        return true;
    }
    false
}

fn opening(s: &State, id: &str) -> Option<Value> {
    tab(s, id).filter(|t| t["loading"] == true && t["canReload"] != true)
}

pub(crate) fn loading_first_page(s: &State, id: &str) -> bool {
    active(s) == id && opening(s, id).is_some()
}

pub(crate) fn feedback(s: &State, key: &str, w: f32, h: f32) -> El {
    if dragging(s, key)
        && let Some(g) = &s.ui.strip.gesture
        && let Some([x, y, width]) = g.ghost
        && let Some(t) = tab(s, &g.id)
    {
        let title = txt(&t["title"]);
        let color = inventory::tone(txt(&t["instanceId"]), txt(&t["color"]));
        return row()
            .key("drag-preview")
            .absolute(x, y)
            .size(width, 35.)
            .center_y()
            .px(10.)
            .gap(7.)
            .radius(8.)
            .border(1., Color::srgb(BLUE))
            .fill(Color::srgb(0x283c5a))
            .shadow(5., 16., Color::srgb(0).alpha(0.42))
            .child(inventory::emblem(
                txt(&t["icon"]),
                txt(&t["favicon"]),
                17.,
                color,
            ))
            .child(label(title, 13., 580., WHITE).truncate().shrink())
            .inert()
            .a11y_hidden();
    }
    let id = if key == MAIN { active(s) } else { key };
    if !id.is_empty()
        && let Some(t) = opening(s, id)
    {
        return col()
            .absolute(0., HEIGHT)
            .size(w, h - HEIGHT)
            .center()
            .gap(14.)
            .role("status")
            .child(
                icon(&REFRESH, 24.)
                    .color(Color::srgb(BLUE))
                    .rotate(s.ui.strip.angle),
            )
            .child(label(
                format!("Opening {}…", txt(&t["title"])),
                14.,
                550.,
                WHITE,
            ));
    }
    el()
}

pub(crate) fn strip_height(s: &State, key: &str) -> f32 {
    if key == MAIN
        && !list(&s.ui.tabs["tabs"])
            .iter()
            .any(|t| t["detached"] != true)
    {
        0.
    } else {
        HEIGHT
    }
}

fn tab(s: &State, id: &str) -> Option<Value> {
    list(&s.ui.tabs["tabs"])
        .iter()
        .find(|t| t["id"] == id)
        .cloned()
}

fn detached(s: &mut State, owner: &str, action: &str, body: Value) {
    send(
        s,
        owner,
        &format!("docker-manager:{action}"),
        body,
        |s, r| {
            if let Err(e) = r.and_then(resolved) {
                problem(s, e)
            }
        },
    );
}

// The native slot always follows Rune's logical points. Conceal it immediately
// when hosting a sheet and update service-side keyboard and microphone gates.
pub(crate) fn layout(s: &mut State, key: &str, w: f32, h: f32) {
    if key == MAIN {
        let bounds = (!active(s).is_empty()
            && !blocking(s, MAIN)
            && !dragging(s, MAIN)
            && w >= 80.
            && h >= 80. + HEIGHT)
            .then_some((w.round() as u32, (h - HEIGHT).round() as u32));
        if s.ui.strip.bounds != bounds {
            s.ui.strip.bounds = bounds;
            let value = bounds
                .map(|(w, h)| json!({"x":0,"y":HEIGHT,"width":w,"height":h}))
                .unwrap_or(Value::Null);
            fire(s, "setInstanceTabBounds", value);
        }
    } else if s.documents.contains_key(key) {
        let hide = blocking(s, key);
        if if hide {
            s.ui.strip.hidden.insert(key.to_owned())
        } else {
            s.ui.strip.hidden.remove(key)
        } {
            detached(
                s,
                key,
                "setDetachedInstanceContentVisible",
                json!({"id":key,"visible":!hide}),
            );
        }
    }
}

pub(super) fn on_key(s: &mut State, key: &str, ev: &KeyEvent) -> bool {
    let main = key == MAIN;
    let selected = !main || !active(s).is_empty();
    let m = ev.mods;
    let count = list(&s.ui.tabs["tabs"])
        .iter()
        .filter(|t| t["detached"] != true)
        .count();
    let input = match ev.key {
        Key::Function(5) if selected => "F5".into(),
        Key::Tab if main && count > 0 && m.ctrl && !m.logo && !m.alt => "Tab".into(),
        Key::Command(d @ ('0' | '+' | '-' | '=')) if selected && !m.alt => d.to_string(),
        Key::Command(d @ '1'..='9')
            if main && count > 0 && !m.alt && !m.shift && (d as usize - '1' as usize) <= count =>
        {
            d.to_string()
        }
        _ => return false,
    };
    send(
        s,
        key,
        "launcher-shortcut",
        json!({"type":"keyDown","key":input,"control":m.ctrl,
        "meta":cfg!(target_os="macos") && m.cmd,"shift":m.shift,"alt":m.alt}),
        |_, _| {},
    );
    true
}

macro_rules! symbol {
    ($key:ident,$name:literal,$d:literal) => {
        static $key:Icon=Icon{name:$name,view:24.,body:concat!(r#"<path fill="none" stroke="currentColor" stroke-width="1.8" stroke-linejoin="round" stroke-linecap="round" d=""#,$d,r#""/>"#)};
    };
}
symbol!(
    SHIELD,
    "a0-tabs-host",
    "M12 3 4 6v6q0 6 8 9 8-3 8-9V6zM9 12l2 2 4-5"
);
symbol!(
    LOGIN,
    "a0-tabs-login",
    "M21 8a5 5 0 0 1-6.6 4.7L11 16H8v3H5v2H3v-5l8.1-8.1A5 5 0 0 1 21 8ZM17 7h.1"
);
symbol!(CLOSE, "a0-tabs-close", "M6 6l12 12M18 6 6 18");
symbol!(EXPAND, "a0-tabs-names", "M4 6h8l7 6-7 6H4zM8 12h1");
symbol!(
    REDUCE,
    "a0-tabs-icons",
    "M4 8h3M4 12h3M4 16h3M12 9l-3 3 3 3M20 9l-3 3 3 3"
);
symbol!(LEFT, "a0-tabs-left", "M15 6l-6 6 6 6");
symbol!(RIGHT, "a0-tabs-right", "M9 6l6 6-6 6");
fn tool(
    key: impl Into<String>,
    title: impl Into<String>,
    mark: &'static Icon,
    tint: u32,
    enabled: bool,
    f: impl Fn(&mut State) + 'static,
) -> El {
    let title = title.into();
    let b = row()
        .key(key.into())
        .role("button")
        .label(title.clone())
        .help(title)
        .size(28., 30.)
        .center()
        .radius(6.)
        .focus_ring(2., 0., Color::srgb(BLUE))
        .child(icon(mark, 16.).color(Color::srgb(tint)).a11y_hidden());
    if !enabled {
        return b.disabled(true).opacity(0.37);
    }
    b.focusable(true)
        .hover(Color::srgb(0x383d47))
        .on_press(move |s: &mut State, _: &mut Tx| f(s))
}
fn edit(s: &mut State, id: &str, action: &str) {
    let Some(mut target) = tab(s, id) else { return };
    if !s.ui.modal.is_empty()
        || s.ui.choices.is_some()
        || s.ui.confirm.is_some()
        || progress::visible(s)
    {
        s.focus(if s.ui.owner.is_empty() {
            MAIN
        } else {
            &s.ui.owner
        });
        return;
    }
    if action == "inventory.credentials" && inventory::login_shortcut(s, &target).is_none() {
        return;
    }
    if target["detached"] == true {
        s.ui.owner = id.into()
    }
    target["tabId"] = id.into();
    navigate(s, action, target);
}
fn host(tab: &Value) -> El {
    let id = txt(&tab["id"]).to_owned();
    let (status, tint) = match txt(&tab["hostAccess"]["state"]) {
        "connected" => ("connected", GREEN),
        "connecting" => ("connecting", BLUE),
        "paused" => ("paused", AMBER),
        "needs_action" => ("needs action", AMBER),
        "error" => ("error", RED),
        _ => ("disconnected", GRAY),
    };
    tool(
        format!("host-{id}"),
        format!("Host access {status}. Open settings"),
        &SHIELD,
        tint,
        true,
        move |s| edit(s, &id, "access.open"),
    )
}

fn badge(s: &State, tab: &Value, selected: bool) -> El {
    let id = txt(&tab["id"]).to_owned();
    let tint = inventory::tone(txt(&tab["instanceId"]), txt(&tab["color"]));
    let title = txt(&tab["title"]);
    let name = if selected {
        format!("Change {title} colour or icon")
    } else {
        format!("Show {title}")
    };
    row()
        .key(format!("badge-{id}"))
        .role("button")
        .label(name.clone())
        .help(name)
        .size(29., 30.)
        .center()
        .radius(6.)
        .focusable(true)
        .hover(Color::srgb(0x383d47))
        .child(if tab["loading"] == true {
            icon(&REFRESH, 16.)
                .color(Color::srgb(BLUE))
                .rotate(s.ui.strip.angle)
        } else {
            inventory::emblem(txt(&tab["icon"]), txt(&tab["favicon"]), 18., tint)
        })
        .on_press(move |s: &mut State, _: &mut Tx| {
            if selected {
                edit(s, &id, "inventory.appearance")
            } else {
                fire(s, "selectInstanceTab", json!({"id":id}))
            }
        })
}

fn secondary(mut bar: El, key: &str, s: &State) -> El {
    let Some(t) = tab(s, key) else {
        return bar.child(note("Opening Instance…"));
    };
    let (id, owner, header) = (key.to_owned(), key.to_owned(), key.to_owned());
    let collapsed = s.ui.strip.collapsed_headers.contains(key);
    bar = bar
        .child(badge(s, &t, true))
        .child(if collapsed {
            spacer()
        } else {
            label(txt(&t["title"]), 14., 640., WHITE)
                .truncate()
                .grow(1.)
                .shrink()
        })
        .child(host(&t))
        .child(tool(
            "detached-names",
            if collapsed {
                "Show tab name"
            } else {
                "Hide tab name"
            },
            if collapsed { &EXPAND } else { &REDUCE },
            GRAY,
            true,
            move |s| {
                if !s.ui.strip.collapsed_headers.remove(&header) {
                    s.ui.strip.collapsed_headers.insert(header.clone());
                }
            },
        ))
        .child(tool(
            "reload",
            "Reload Instance",
            &REFRESH,
            GRAY,
            t["canReload"] == true,
            move |s| detached(s, &id, "reloadInstanceTab", json!({"id":id})),
        ))
        .child(button(
            "attach",
            "Reattach",
            Style::Normal,
            t["detached"] == true,
            move |s| detached(s, &owner, "reattachInstanceTab", json!({"id":owner})),
        ));
    bar
}

fn drag_tab(s: &mut State, id: &str, step: f32, max_x: f32, d: &mut Drag) {
    if d.phase == Phase::Down {
        s.ui.strip.invalidated_press = None;
        if tab(s, id).is_some_and(|t| t["canReload"] == true) {
            s.ui.strip.gesture = Some(Gesture {
                id: id.into(),
                order: attached(&s.ui.tabs),
                deferred: None,
                ghost: None,
                destination: None,
            });
        }
        return;
    }
    let Some(mut g) = s.ui.strip.gesture.take().filter(|g| g.id == id) else {
        return;
    };
    let Some(old) = g.order.iter().position(|v| v == id) else {
        return;
    };
    let [x, y] = d.window_point();
    let outside = !(0.0..=HEIGHT).contains(&y) || !(0.0..=max_x).contains(&x);
    if g.ghost.is_some() || d.dx.hypot(d.dy) >= 6. {
        let at = (old as isize + (d.dx / step).round() as isize)
            .clamp(0, g.order.len() as isize - 1) as usize;
        g.destination = (!outside).then_some(at);
        g.ghost = Some([x - d.start_x - 32., y - d.start_y - 3., step - 5.]);
    }
    if d.phase != Phase::Up && !d.cancelled() {
        s.ui.strip.gesture = Some(g);
        return;
    }
    if let Some(deferred) = g.deferred.take() {
        snapshot(s, &deferred)
    }
    if d.cancelled() || g.ghost.is_none() || blocking(s, MAIN) {
        return;
    }
    if let Some(target) = g.destination {
        if old != target {
            let item = g.order.remove(old);
            g.order.insert(target, item);
            fire(s, "reorderInstanceTabs", json!({"ids":g.order}));
        }
    } else {
        fire(s, "detachInstanceTab", json!({"id":id}));
    }
}

fn item(s: &State, t: &Value, idx: usize, width: f32, window_w: f32) -> El {
    let id = txt(&t["id"]);
    let selected = active(s) == id;
    let title = txt(&t["title"]);
    let mut body = row()
        .key(format!("tab-{id}"))
        .size(width, 35.)
        .center_y()
        .px(3.)
        .radius(8.)
        .fill(Color::srgb(if selected { 0x263854 } else { 0x232529 }))
        .child(badge(s, t, selected));
    if let Some(g) = &s.ui.strip.gesture
        && g.ghost.is_some()
    {
        if g.id == id {
            body = body.opacity(0.5);
        }
        if g.destination == Some(idx) {
            let after = g
                .order
                .iter()
                .position(|v| *v == g.id)
                .is_some_and(|old| old < idx);
            body = body.child(
                el().key("drop-marker")
                    .absolute(if after { width + 1. } else { -4. }, 1.)
                    .size(3., 33.)
                    .radius(1.5)
                    .fill(Color::srgb(BLUE)),
            );
        }
    }
    let (choose, drag, close) = (id.to_owned(), id.to_owned(), id.to_owned());
    let mut handle = row()
        .key(format!("select-{id}"))
        .role("tab")
        .label(title.to_owned())
        .checked(selected)
        .press_on_return()
        .h(30.)
        .grow(1.)
        .shrink()
        .center_y()
        .focusable(true)
        .help(title.to_string());
    if !s.ui.strip.collapsed {
        handle = handle.child(
            label(title, 13., 580., if selected { WHITE } else { GRAY })
                .truncate()
                .shrink(),
        );
    } else {
        handle = handle.center().child(label("⋮", 14., 600., GRAY));
    }
    if t["loading"] == true {
        handle = handle.child(el().size(5., 5.).radius(3.).fill(Color::srgb(BLUE)))
    }
    body.child(
        handle
            .on_press(move |s: &mut State, tx: &mut Tx| {
                // Rune discards a moved drag's click. An order change can also
                // invalidate a stationary pointer, but never a keyboard press.
                if tx.press_point().is_none()
                    || s.ui.strip.invalidated_press.take().as_deref() != Some(&choose)
                {
                    fire(s, "selectInstanceTab", json!({"id":choose}))
                }
            })
            .on_drag(move |s: &mut State, d: &mut Drag, _: &mut Tx| {
                drag_tab(s, &drag, width + 5., window_w, d)
            }),
    )
    .child(host(t))
    .child(tool(
        format!("close-{id}"),
        format!("Close {title}"),
        &CLOSE,
        GRAY,
        true,
        move |s| fire(s, "closeInstanceTab", json!({"id":close})),
    ))
}

pub(super) fn snapshot(s: &mut State, value: &Value) {
    if let Some(g) = &mut s.ui.strip.gesture {
        if attached(value) == g.order {
            g.deferred = Some(value.clone());
            return;
        }
        s.ui.strip.invalidated_press = Some(g.id.clone());
        s.ui.strip.gesture = None;
    }
    if value["activeTabId"] != s.ui.tabs["activeTabId"] {
        s.ui.strip.first = list(&value["tabs"])
            .iter()
            .filter(|t| t["detached"] != true)
            .position(|t| t["id"] == value["activeTabId"])
            .unwrap_or(0);
    }
    s.ui.tabs = value.clone();
    access::state_changed(s);
}

pub(crate) fn strip(s: &State, key: &str, w: f32, _h: f32) -> El {
    let mut bar = row()
        .absolute(0., 0.)
        .size(w, HEIGHT)
        .px(10.)
        .center_y()
        .gap(5.)
        .key("instance-strip")
        .fill(Color::srgb(0x191b1f))
        .child(
            el().absolute(0., HEIGHT - 1.)
                .size(w, 1.)
                .fill(Color::srgb(LINE)),
        );
    if key != MAIN {
        return secondary(bar, key, s);
    }
    let tabs: Vec<_> = list(&s.ui.tabs["tabs"])
        .iter()
        .filter(|t| t["detached"] != true)
        .collect();
    let collapsed = s.ui.strip.collapsed;
    let id = active(s);
    let selected = tabs.iter().find(|t| t["id"] == id);
    let ready = selected.is_some_and(|t| t["canReload"] == true);
    let home = id.is_empty();
    bar = bar.child(
        row()
            .key("home-tab")
            .role("tab")
            .label("Launcher")
            .checked(home)
            .press_on_return()
            .focusable(true)
            .size(if collapsed { 36. } else { 105. }, 35.)
            .center()
            .radius(8.)
            .gap(6.)
            .fill(Color::srgb(if home { 0x263854 } else { 0x191b1f }))
            .hover(Color::srgb(0x31363f))
            .child(icon(&GRID, 16.).color(Color::srgb(if home { BLUE } else { GRAY })))
            .help("Launcher")
            .child(if collapsed {
                el()
            } else {
                label("Launcher", 13., 600., if home { WHITE } else { GRAY })
            })
            .on_press(|s: &mut State, _: &mut Tx| fire(s, "selectInstanceHome", Value::Null)),
    );
    let login = selected.and_then(|t| inventory::login_shortcut(s, t));
    let room = w - if collapsed { 166. } else { 235. };
    let room = if login.is_some() { room - 33. } else { room };
    let min = if collapsed { 111. } else { 174. };
    let overflow = tabs.len() as f32 * (min + 5.) > room;
    let room = if overflow { room - 66. } else { room };
    let count = (((room / (min + 5.)).floor() as usize).max(1)).min(tabs.len());
    let first = s.ui.strip.first.min(tabs.len().saturating_sub(count));
    let width = if collapsed {
        min
    } else {
        (room / count.max(1) as f32 - 5.).min(267.)
    };
    if overflow {
        bar = bar.child(tool(
            "prev-tabs",
            "Previous tabs",
            &LEFT,
            GRAY,
            first > 0,
            move |s| s.ui.strip.first = first.saturating_sub(count),
        ));
    }
    for (i, t) in tabs.iter().enumerate().skip(first).take(count) {
        bar = bar.child(item(s, t, i, width, w));
    }
    if overflow {
        bar = bar.child(tool(
            "next-tabs",
            "Next tabs",
            &RIGHT,
            GRAY,
            first + count < tabs.len(),
            move |s| s.ui.strip.first = first + count,
        ));
    }
    let (reload, detach) = (id.to_owned(), id.to_owned());
    bar = bar.child(spacer());
    if let Some(title) = login {
        let login_id = id.to_owned();
        bar = bar.child(tool("login", title, &LOGIN, BLUE, true, move |s| {
            edit(s, &login_id, "inventory.credentials")
        }));
    }
    bar.child(tool(
        "names",
        if collapsed {
            "Show tab names"
        } else {
            "Hide tab names"
        },
        if collapsed { &EXPAND } else { &REDUCE },
        GRAY,
        true,
        |s| s.ui.strip.collapsed = !s.ui.strip.collapsed,
    ))
    .child(tool(
        "reload",
        "Reload active Instance",
        &REFRESH,
        GRAY,
        ready,
        move |s| fire(s, "reloadInstanceTab", json!({"id":reload})),
    ))
    .child(tool(
        "detach",
        "Detach active Instance",
        &ARROW,
        GRAY,
        ready,
        move |s| fire(s, "detachInstanceTab", json!({"id":detach})),
    ))
}
