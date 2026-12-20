use super::*;

fn status(value: &Value) -> String {
    txt(value).trim().to_ascii_lowercase().replace('_', " ")
}

pub(super) fn browser_message(message: &str) -> bool {
    message
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|word| {
            matches!(
                word.to_ascii_lowercase().as_str(),
                "browser"
                    | "chromium"
                    | "chrome"
                    | "playwright"
                    | "webdriver"
                    | "safari"
                    | "edge"
                    | "brave"
                    | "opera"
                    | "vivaldi"
            )
        })
}

fn browser_options(browser: &Value, selected: &str) -> Vec<(String, String)> {
    let mut choices = vec![(String::new(), "Automatic detection".into())];
    for candidate in list(&browser["available_browsers"]) {
        let id = first(candidate, &["browser_id", "id", "cdp_endpoint"]);
        if id.is_empty() || choices.iter().any(|(key, _)| key == id) {
            continue;
        }
        let name = first(
            candidate,
            &["browser_label", "label", "profile_label", "browser_family"],
        );
        choices.push((
            id.to_owned(),
            if name.is_empty() { id } else { name }.to_owned(),
        ));
    }
    if !choices.iter().any(|(key, _)| key == selected) {
        choices.push((selected.into(), selected.into()));
    }
    choices
}

fn repair(browser: &Value) -> bool {
    browser["can_repair"] == true
        || ["message", "support_reason", "last_error"]
            .iter()
            .any(|&key| {
                let message = txt(&browser[key]).to_ascii_lowercase();
                message.contains("python playwright is not installed")
                    || message.contains("browser support is incomplete")
            })
}

fn browser_hint(browser: &Value) -> &'static str {
    let candidates = list(&browser["available_browsers"]);
    let mut family = first(browser, &["browser_family", "browser_id"]);
    if family.is_empty() && candidates.len() == 1 {
        family = first(
            &candidates[0],
            &["family", "browser_family", "id", "browser_id"],
        );
    }
    if family
        .split(':')
        .next()
        .is_some_and(|kind| kind.eq_ignore_ascii_case("safari"))
    {
        "In Safari Settings, open Advanced and turn on “Show features for web developers”. Then open Developer, turn on “Allow remote automation” and choose Set up browser again."
    } else if !txt(&browser["cdp_endpoint"]).is_empty()
        || candidates
            .iter()
            .any(|v| !txt(&v["cdp_endpoint"]).is_empty())
    {
        ""
    } else if candidates.is_empty() {
        "Install a supported browser such as Chrome, Chromium, Edge, Brave, Opera or Vivaldi, then choose Set up browser again."
    } else {
        "Open chrome://inspect/#remote-debugging, edge://inspect/#remote-debugging or opera://inspect/#remote-debugging in the selected browser. Allow remote debugging for this browser instance, then choose Set up browser again."
    }
}

fn browser_detail(browser: &Value) -> &str {
    if repair(browser) {
        return "Open Advanced settings and choose Set up browser to repair browser support.";
    }
    let message = first(browser, &["message", "support_reason", "last_error"]);
    if !message.is_empty() {
        return message;
    }
    match status(&browser["status"]).as_str() {
        "ready" | "active" | "persistent" | "allow" => "Ready",
        "unsupported" => "Not available",
        "relaunch required" => "Browser restart needed",
        "interactive" => "Ask each time",
        "arming" => "Waiting for permission",
        "approval required" | "rearm required" => "Permission needed",
        "restart required" => "Restart needed",
        "error" => "Needs attention",
        _ => "Launcher will look for a supported browser when it connects.",
    }
}

fn compatibility(live: &Value) -> &'static str {
    match txt(&live["code"]) {
        "CLI_UPDATE_REQUIRED" => "Update A0 CLI",
        "CORE_UPDATE_REQUIRED" | "CONTRACT_MISMATCH" | "PLUGIN_MISSING" => {
            "Update Launcher or Agent Zero"
        }
        "AUTH_REQUIRED" => "Sign in to this Instance",
        _ if matches!(txt(&live["state"]), "connected" | "paused" | "needs_action") => "Ready",
        _ => "Checked when you connect",
    }
}

fn readiness(allowed: bool, capability: &Value, setup: Option<bool>) -> &'static str {
    if !allowed {
        return "Not allowed";
    }
    if let Some(supported) = setup {
        match status(&capability["setup"]["state"]).as_str() {
            "ready" => return "Allowed · Ready",
            "checking" => return "Allowed · Checking",
            "accessibility required"
            | "screen recording required"
            | "restart required"
            | "error" => return "Allowed · Setup needed",
            "" | "unknown" if supported => return "Allowed · Checking",
            _ => {}
        }
    }
    match status(&capability["status"]).as_str() {
        "ready" | "active" | "persistent" | "allow" => "Allowed · Ready",
        "arming" => "Allowed · Checking",
        _ => "Allowed · Setup needed",
    }
}

fn computer_is_mac(computer: &Value) -> bool {
    first(computer, &["backend_family", "backend_id"]).eq_ignore_ascii_case("macos")
}

fn setup_supported(gateway: &Value) -> bool {
    list(&gateway["features"])
        .iter()
        .any(|feature| feature == "computer_use_setup_v1")
}

fn computer_message(computer: &Value, supported: bool, checking: bool) -> &str {
    let mac = computer_is_mac(computer);
    if mac && !supported {
        return "Update A0 CLI to finish Computer Use setup.";
    }
    if checking || status(&computer["setup"]["state"]) == "checking" {
        return if mac {
            "Checking macOS permissions…"
        } else {
            "Checking Computer Use…"
        };
    }
    let setup = first(&computer["setup"], &["message"]);
    if setup.is_empty() {
        first(computer, &["message", "last_error"])
    } else {
        setup
    }
}

// Keep the reason for a permission request visible before the user opens
// Advanced. Only display capability diagnostics for the current choices.
pub(super) fn notice(model: &Model, live: &Value) -> String {
    let enabled = |field: &str| model.enabled && model.scopes[field] == true;
    let gateway = &live["gateway"];
    let browser = &gateway["status"]["browser"];
    let computer = &gateway["status"]["computer_use"];
    let message = txt(&live["message"]).trim();
    let hide_browser = !enabled("browser") && browser_message(message);
    let mut reasons = Vec::new();
    if !hide_browser && !message.is_empty() {
        reasons.push(if repair(&json!({"message":message})) {
            "Open Advanced settings and choose Set up browser to repair browser support."
        } else {
            message
        });
    }
    if enabled("browser")
        && (repair(browser)
            || !matches!(
                status(&browser["status"]).as_str(),
                "" | "ready" | "active" | "persistent" | "allow"
            ))
    {
        let reason = browser_detail(browser);
        if !reasons.contains(&reason) {
            reasons.push(reason)
        }
    }
    if enabled("computer_use")
        && granted(live, "computer_use")
        && status(&computer["setup"]["state"]) != "ready"
    {
        let reason = computer_message(
            computer,
            setup_supported(gateway),
            model.waiting == "setup_computer_use",
        );
        if !reason.is_empty() && !reasons.contains(&reason) {
            reasons.push(reason)
        }
    }
    if reasons.is_empty() && !hide_browser {
        match txt(&live["state"]) {
            "needs_action" => reasons.push("Check Advanced settings to finish Host access setup."),
            "error" => reasons.push("Host access could not connect. Retry to check again."),
            _ => {}
        }
    }
    reasons.join(" ")
}

fn diagnostic(title: &str, description: &str) -> El {
    let color = if description.ends_with("Ready") {
        GREEN
    } else if description.ends_with("needed") {
        AMBER
    } else {
        GRAY
    };
    row()
        .w_full()
        .center_y()
        .gap(12.)
        .child(label(title, 13., 550., WHITE))
        .child(spacer())
        .child(label(description, 13., 470., color).shrink().wrap())
}

pub(super) fn granted(live: &Value, scope: &str) -> bool {
    let config = &live["config"];
    config["configured"] == true
        && config["masterEnabled"] == true
        && config["scopes"][scope] == true
}

fn browser_controls(model: &Model, live: &Value) -> El {
    let browser = &live["gateway"]["status"]["browser"];
    let enabled = model.enabled && model.scopes["browser"] == true;
    let mut block = col()
        .w_full()
        .gap(9.)
        .child(diagnostic("Browser", readiness(enabled, browser, None)))
        .child(
            select(
                "host-browser",
                &model.browser,
                browser_options(browser, &model.browser),
                model.idle() && model.enabled,
                |s, selection| {
                    s.ui.access.browser = selection;
                    s.ui.access.browser_attempted = false;
                },
            )
            .label("Browser to use"),
        );
    if !enabled {
        return block;
    }
    let description = if model.waiting == "prepare_browser" && repair(browser) {
        "Installing browser support…"
    } else {
        browser_detail(browser)
    };
    block = block.child(note(description));
    if model.browser_attempted && !browser_hint(browser).is_empty() {
        block = block.child(note(browser_hint(browser)).selectable(true));
    }
    if browser["can_prepare"] == true || repair(browser) {
        let saved =
            granted(live, "browser") && txt(&live["config"]["browserSelection"]) == model.browser;
        block = block.child(button(
            "host-browser-prepare",
            "Set up browser",
            Style::Normal,
            model.idle() && saved,
            |s| gateway(s, "prepare_browser", false),
        ));
        if !saved {
            block = block.child(note("Save your browser settings before running setup."));
        }
    }
    block
}

fn computer_controls(model: &Model, live: &Value) -> El {
    let gateway_info = &live["gateway"];
    let computer = &gateway_info["status"]["computer_use"];
    let enabled = model.enabled && model.scopes["computer_use"] == true;
    let supported = setup_supported(gateway_info);
    let mac = computer_is_mac(computer);
    let setup = status(&computer["setup"]["state"]);
    let update = enabled && mac && !supported;
    let caption = if enabled && model.waiting == "setup_computer_use" {
        "Allowed · Checking"
    } else if update {
        "Allowed · Setup needed"
    } else {
        readiness(enabled, computer, Some(supported))
    };
    let mut block = col()
        .w_full()
        .gap(8.)
        .child(diagnostic("Computer Use", caption));
    if !enabled || model.target.tab_id.is_empty() {
        return block;
    }
    if !granted(live, "computer_use") {
        return block.child(note(
            "Save your permissions before setting up Computer Use.",
        ));
    }
    if supported && setup == "restart required" {
        block = block.child(button(
            "host-restart",
            "Restart Launcher",
            Style::Primary,
            model.idle(),
            |s| {
                ask(
                    s,
                    "Restart Launcher?",
                    "Launcher will close and reopen to finish Computer Use setup.",
                    "Restart Launcher",
                    false,
                    |s| gateway(s, "restart_computer_use", false),
                );
            },
        ));
    } else if supported && !matches!(setup.as_str(), "ready" | "checking") {
        let (title, prompt) = match setup.as_str() {
            "accessibility required" => ("Open Accessibility Settings", true),
            "screen recording required" => ("Allow Screen Recording", true),
            _ => ("Check Computer Use", false),
        };
        block = block.child(button(
            "host-computer-setup",
            title,
            Style::Normal,
            model.idle(),
            move |s| gateway(s, "setup_computer_use", prompt),
        ));
    } else if !supported
        && matches!(
            status(&computer["status"]).as_str(),
            "approval required" | "rearm required" | "restart required" | "error"
        )
    {
        block = block.child(button(
            "host-rearm",
            "Allow Computer Use",
            Style::Normal,
            model.idle(),
            |s| gateway(s, "rearm_computer_use", false),
        ));
    }
    block
}

pub(super) fn details(s: &State, live: &Value) -> El {
    let model = &s.ui.access;
    let mut block = col().w_full().gap(12.).child(disclosure(
        "host-advanced",
        "Advanced settings",
        "Browser and connection details".into(),
        model.details,
        |s| s.ui.access.details = !s.ui.access.details,
    ));
    if model.details {
        block = block.child(
            panel()
                .child(diagnostic("Connection", compatibility(live)))
                .child(browser_controls(model, live))
                .child(computer_controls(model, live)),
        );
    }
    block
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_options_deduplicate_and_keep_a_saved_offline_choice() {
        let browser = json!({"available_browsers":[{"browser_id":"safari","browser_label":"Safari"},{"id":"safari"},{"id":"edge"}]});
        let options = browser_options(&browser, "brave");
        assert_eq!(
            options
                .iter()
                .map(|(id, _)| id.as_str())
                .collect::<Vec<_>>(),
            ["", "safari", "edge", "brave"]
        );
        assert!(browser_hint(&json!({"browser_id":"safari:default"})).contains("Safari Settings"));
        assert!(repair(
            &json!({"support_reason":"Python Playwright is not installed"})
        ));
    }

    #[test]
    fn notices_follow_choices_and_permission_backend_without_revealing_disabled_browser_details() {
        let mut model = Model {
            enabled: true,
            scopes: json!({"browser":false,"computer_use":true}),
            ..Model::default()
        };
        let mut live = json!({"message":"Python Playwright is not installed","state":"needs_action",
            "config":{"configured":true,"masterEnabled":true,"scopes":{"browser":true,"computer_use":true}},
            "gateway":{"features":["computer_use_setup_v1"],"status":{
             "browser":{"can_repair":true},"computer_use":{"backend_family":"linux","setup":{"state":"checking"}}}}});
        assert_eq!(notice(&model, &live), "Checking Computer Use…");
        live["gateway"]["status"]["computer_use"]["backend_family"] = "macos".into();
        assert_eq!(notice(&model, &live), "Checking macOS permissions…");
        model.scopes["browser"] = true.into();
        let message = notice(&model, &live);
        assert!(message.contains("Set up browser") && !message.contains("Playwright"));
        model.enabled = false;
        assert!(notice(&model, &live).is_empty());
    }

    #[test]
    fn showing_readiness_requires_both_permission_and_setup() {
        let computer = json!({"status":"ready","setup":{"state":"accessibility_required"}});
        assert_eq!(
            readiness(true, &computer, Some(true)),
            "Allowed · Setup needed"
        );
        assert_eq!(readiness(false, &computer, Some(true)), "Not allowed");
        assert_eq!(
            readiness(true, &json!({}), Some(true)),
            "Allowed · Checking"
        );
    }
}
