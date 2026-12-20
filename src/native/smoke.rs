//! Drives the normal Rune state machine against the worker's synthetic
//! inventory. scripts/smoke.js independently checks every HTTP session probe.
use super::*;
use crate::dashboard;
use Stage::*;

#[derive(Default, Clone, Copy, Debug, PartialEq)]
enum Stage {
    #[default]
    Ready,
    Versions,
    Settings,
    Home,
    Remote,
    First,
    ProbeFirst,
    SelectHome,
    HomeAgain,
    Reuse,
    Detach,
    Detached,
    RejectOther,
    Hide,
    Show,
    ProbeDetached,
    Return,
    ProbeReturn,
    Second,
    Favicon,
    ProbeSecond,
    SelectFirst,
    ProbeAgain,
    CloseSecond,
    CloseFirst,
    Preview,
    Cards,
    Create,
    Dashboard,
    Install,
    Walkthrough,
    Done,
    Waiting,
    Failed,
}

#[derive(Default)]
pub(crate) struct Model {
    step: Stage,
    last: Stage,
    after: Option<Instant>,
    first: String,
    second: String,
    capture: bool,
}
fn advance(s: &mut State, step: Stage) {
    s.ui.smoke.step = step;
    s.ui.smoke.after = Some(Instant::now() + Duration::from_millis(48));
}
fn wait_for_reply(s: &mut State) {
    s.ui.smoke.last = s.ui.smoke.step;
    s.ui.smoke.step = Waiting;
}

pub(crate) fn report_timeout(s: &State, tx: &Tx) {
    let driver = &s.ui.smoke;
    let step = if driver.step == Waiting {
        driver.last
    } else {
        driver.step
    };
    let mounts = s
        .instances
        .values()
        .filter(|tab| tab.pending.is_some())
        .count();
    eprintln!(
        "[smoke] timed out or startup failed during {step:?}. Waiting for reply {}, visible {}, pending mounts {mounts}",
        driver.step == Waiting,
        tx.window_visible()
    );
}
fn failed(s: &mut State, step: Stage, error: &str) {
    eprintln!("[smoke] {step:?} failed. {error}");
    s.ui.smoke.step = Failed;
}
fn perform(
    s: &mut State,
    owner: &str,
    action: &str,
    body: Value,
    next: Stage,
    check: impl FnOnce(&mut State, &Value) -> bool + 'static,
) {
    let step = s.ui.smoke.step;
    wait_for_reply(s);
    let method = if action == "smoke.report" || action == "get-app-version" {
        action.to_owned()
    } else {
        format!("docker-manager:{action}")
    };
    send(s, owner, &method, body, move |s, result| {
        match result.and_then(resolved) {
            Ok(v) if check(s, &v) => advance(s, next),
            Ok(_) => failed(s, step, "Unexpected fixture response"),
            Err(e) => failed(s, step, &e),
        }
    });
}

fn probe(s: &mut State, owner: &str, id: &str, next: Stage) {
    let Some(tab) = s.instances.get(id) else {
        return;
    };
    if owner != MAIN {
        if !tab.detached || !tab.visible {
            return;
        }
    } else if active(s) != id
        || s.active.as_ref().is_none_or(|(key, _, _)| key != id)
        || tab.detached
        || tab.returning.is_some()
        || !tab.surface.slot.in_window()
    {
        return;
    }
    let step = s.ui.smoke.step;
    wait_for_reply(s);
    send(
        s,
        owner,
        "smoke.report",
        json!({"probe":id}),
        move |s, result| match result {
            Ok(v) if v == true => advance(s, next),
            Ok(_) => advance(s, step),
            Err(e) => failed(s, step, &e),
        },
    );
}

fn preview(s: &mut State, name: &str, next: Stage) {
    perform(
        s,
        MAIN,
        "smoke.report",
        json!({"preview":name}),
        next,
        |s, v| {
            s.ui.smoke.capture = v == true;
            v.is_boolean()
        },
    );
}
fn ready_for_capture(s: &mut State, step: Stage, what: &str) {
    eprintln!("[smoke] main {what} ready");
    advance(s, step);
    if s.ui.smoke.capture {
        s.ui.smoke.after = Some(Instant::now() + Duration::from_millis(3500))
    }
}

pub(super) fn poll(s: &mut State, tx: &mut Tx) -> bool {
    let step = s.ui.smoke.step;
    if step == Waiting {
        return false;
    }
    if let Some(t) = s.ui.smoke.after.take().filter(|t| *t > Instant::now()) {
        s.ui.smoke.after = Some(t);
        tx.wake_after(t.saturating_duration_since(Instant::now()));
        return false;
    }
    if step == Failed {
        tx.request_quit();
        return false;
    }
    let first = s.ui.smoke.first.clone();
    let second = s.ui.smoke.second.clone();
    let target = json!({"kind":"remote","instanceId":"fixture"});
    let body = json!({"id":first});
    let tabs = list(&s.ui.tabs["tabs"]);
    macro_rules! ensure {
        ($ok:expr,$msg:literal) => {
            if !($ok) {
                failed(s, step, $msg);
                return true;
            }
        };
    }
    match step {
        Ready => {
            if s.ui.loading != 0 || !s.ui.initialized {
                return false;
            }
            ensure!(
                s.ui.data["remoteInstances"][0]["id"] == "fixture" && !blocking(s, MAIN),
                "Fixture dashboard unavailable"
            );
            eprintln!("[smoke] main document loaded");
            perform(s, MAIN, "get-app-version", Value::Null, Versions, |_, v| {
                !txt(v).is_empty()
            });
        }
        Versions | Settings | Home => {
            let (section, next) = match step {
                Versions => ("versions", Settings),
                Settings => ("settings", Home),
                _ => ("sessions", Remote),
            };
            toolbar(s, section);
            ensure!(s.ui.section == section, "Navigation failed");
            if section != "sessions" {
                toolbar(s, "connect");
                ensure!(
                    !blocking(s, MAIN),
                    "Stale toolbar command on another section"
                );
            }
            advance(s, next)
        }
        Remote => {
            if let Err(e) = inventory::smoke_check(s) {
                failed(s, step, &e);
                return true;
            }
            toolbar(s, "connect");
            ensure!(
                s.ui.modal == "inventory.remote",
                "Could not open Add remote"
            );
            toolbar(s, "settings");
            ensure!(
                s.ui.section == "sessions",
                "Settings bypassed the connection sheet"
            );
            advance(s, First)
        }
        First => {
            layers::back(s);
            ensure!(!blocking(s, MAIN), "Could not dismiss the remote form");
            eprintln!("[smoke] main dashboard, credential recovery and consent defaults verified");
            perform(s, MAIN, "openInstanceUi", target, ProbeFirst, |s, v| {
                s.ui.smoke.first = txt(&v["tabId"]).into();
                v["opened"] == true && crate::valid_tab(&s.ui.smoke.first)
            });
        }
        ProbeFirst => probe(s, MAIN, &first, SelectHome),
        SelectHome => perform(
            s,
            MAIN,
            "selectInstanceHome",
            Value::Null,
            HomeAgain,
            |_, v| v["tabs"][0]["active"] == false,
        ),
        HomeAgain => {
            if !active(s).is_empty() || s.active.is_some() {
                return false;
            }
            ensure!(
                dashboard::width(s, MAIN, 1024.) > 0. && tabs.len() == 1,
                "Home did not reclaim the dashboard"
            );
            toolbar(s, "connect");
            ensure!(
                blocking(s, MAIN),
                "Tab strip can overlay the connection form"
            );
            advance(s, Reuse);
        }
        Reuse => {
            layers::back(s);
            perform(s, MAIN, "openInstanceUi", target, Detach, |s, v| {
                v["focusedExisting"] == true && v["tabId"] == s.ui.smoke.first
            })
        }
        Detach => {
            eprintln!("[smoke] main opened Instance, returned home, reused live tab");
            perform(s, MAIN, "detachInstanceTab", body, Detached, |_, v| {
                v["detached"] == true
            });
        }
        Detached => {
            if !s.documents.contains_key(&first)
                || !tabs.iter().any(|t| {
                    t["id"] == first && t["detached"] == true && t["title"] == "Rune fixture"
                })
            {
                return false;
            }
            ensure!(
                dashboard::width(s, &first, 1280.) == 0.,
                "Detached window received a dashboard"
            );
            eprintln!("[smoke] {first} document loaded");
            advance(s, RejectOther)
        }
        RejectOther => {
            wait_for_reply(s);
            send(
                s,
                &first,
                "docker-manager:reloadInstanceTab",
                json!({"id":"instance-tab-999"}),
                move |s, r| {
                    if r.is_err() {
                        advance(s, Hide)
                    } else {
                        failed(s, step, "Detached window reached another Instance")
                    }
                },
            )
        }
        Hide | Show => {
            let visible = step == Show;
            perform(
                s,
                &first,
                "setDetachedInstanceContentVisible",
                json!({"id":first,"visible":visible}),
                if visible { ProbeDetached } else { Show },
                move |_, v| v["visible"] == visible,
            )
        }
        ProbeDetached => probe(s, &first, &first, Return),
        Return => {
            eprintln!("[smoke] {first} detached window rendered, permissions enforced");
            perform(
                s,
                &first,
                "reattachInstanceTab",
                body,
                ProbeReturn,
                |_, v| v["detached"] == false,
            )
        }
        ProbeReturn => probe(s, MAIN, &first, Second),
        Second => perform(
            s,
            MAIN,
            "openInstanceUi",
            json!({"kind":"remote","instanceId":"second"}),
            Favicon,
            |s, v| {
                s.ui.smoke.second = txt(&v["tabId"]).into();
                v["opened"] == true
                    && crate::valid_tab(&s.ui.smoke.second)
                    && s.ui.smoke.second != s.ui.smoke.first
            },
        ),
        Favicon => {
            if !tabs
                .iter()
                .any(|t| t["id"] == second && txt(&t["favicon"]).starts_with("data:image/"))
            {
                return false;
            }
            eprintln!("[smoke] main observed the new favicon after splash replacement");
            advance(s, ProbeSecond);
        }
        ProbeSecond => probe(s, MAIN, &second, SelectFirst),
        SelectFirst => perform(s, MAIN, "selectInstanceTab", body, ProbeAgain, |s, v| {
            v["activeTabId"] == s.ui.smoke.first
        }),
        ProbeAgain => probe(s, MAIN, &first, CloseSecond),
        CloseSecond => perform(
            s,
            MAIN,
            "closeInstanceTab",
            json!({"id":second}),
            CloseFirst,
            |_, v| list(&v["tabs"]).len() == 1,
        ),
        CloseFirst => perform(s, MAIN, "closeInstanceTab", body, Preview, |_, v| {
            v["tabs"] == json!([])
        }),
        Preview => {
            if !tabs.is_empty() || !s.instances.is_empty() || s.active.is_some() {
                return false;
            }
            preview(s, "dashboard", Cards);
        }
        Cards => {
            if list(&s.ui.data["containers"]).len() != 4 {
                return false;
            }
            if let Err(e) = inventory::smoke_filters(s) {
                failed(s, step, &e);
                return true;
            }
            ensure!(can_create(s), "Create disabled on installed image");
            toolbar(s, "create");
            advance(s, Create);
        }
        Create => {
            ensure!(
                s.ui.modal == "versions.create" && versions::smoke_check(s),
                "Invalid native creation defaults"
            );
            layers::back(s);
            advance(s, Dashboard);
        }
        Dashboard => ready_for_capture(s, Install, "local and remote cards"),
        Install => preview(s, "install", Walkthrough),
        Walkthrough => {
            if !progress::ready(s) {
                return false;
            }
            toolbar(s, "settings");
            ensure!(
                blocking(s, MAIN) && s.ui.section == "sessions",
                "Navigation bypassed installation"
            );
            ready_for_capture(s, Done, "installation walkthrough");
        }
        Done => {
            wait_for_reply(s);
            raw(
                s,
                "smoke.report",
                json!({"step":"reattached, checked same-origin isolation and closed both Instances","ok":true}),
                |_, _| {},
            );
        }
        Waiting | Failed => return false,
    }
    true
}
