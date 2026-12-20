//! A retained, unprivileged Agent Zero browser in a Rune native-view slot.
//! This view never mounts the Launcher protocol, assets or action dispatcher.

use std::rc::Rc;

use anyhow::{Result, bail, ensure};
use serde_json::{Value, json};
use url::Url;
use wry::{
    NewWindowResponse, PageLoadEvent, PermissionResponse, WebView, WebViewBuilder, cookie::Cookie,
};

const OBSERVER: &str = include_str!("../shell/instance_observer.js");
type Emit = Rc<dyn Fn(Value)>;

fn http_url(value: &str) -> Option<Url> {
    if value.len() > 16384 || value.chars().any(char::is_control) {
        return None;
    }
    let url = Url::parse(value).ok()?;
    (matches!(url.scheme(), "http" | "https")
        && url.has_host()
        && url.username().is_empty()
        && url.password().is_none()
        && url.port() != Some(0))
    .then_some(url)
}

fn same_origin(instance: &Url, value: &str) -> bool {
    http_url(value).is_some_and(|url| url.origin() == instance.origin())
}

// Never allow a popup to create an unmanaged browser. A link to the same
// origin reuses this tab. Only ordinary HTTP(S) links can leave the app.
fn navigation(instance: &Url, value: &str, popup: bool, emit: &Emit) -> bool {
    let Some(url) = http_url(value) else {
        return false;
    };
    let local = instance.origin() == url.origin();
    if local && !popup {
        return true;
    }
    let action = if local { "navigate" } else { "external" };
    emit(json!({"type": action, "url": url.as_str()}));
    false
}

fn token(value: &Value) -> Option<&str> {
    value
        .as_str()
        .filter(|key| key.len() == 32 && key.bytes().all(|b| b.is_ascii_hexdigit()))
}

// Wry's IPC callback receives untrusted input. Only copy fields of known
// one-way observations. A page-task response needs an outstanding one-use
// request id in the private worker before it can settle a Promise.
fn observation(instance: &Url, sender: &str, key: &str, raw: &str) -> Option<Value> {
    if raw.len() > 96 * 1024 || !same_origin(instance, sender) {
        return None;
    }
    let body: Value = serde_json::from_str(raw).ok()?;
    let kind = body["type"].as_str()?;
    if kind == "result" && raw.len() <= 32 * 1024 {
        return Some(json!({
            "type": "result", "url": sender, "requestId": token(&body["requestId"])?,
            "failed": body["failed"].as_bool().unwrap_or(false), "value": body["value"]
        }));
    }
    if body["eventKey"].as_str()? != key {
        return None;
    }
    match kind {
        "ready" => Some(json!({"type": "loaded", "url": sender})),
        "favicon" => {
            let icon = body["favicon"].as_str()?.starts_with("data:image/");
            icon.then(|| json!({"type": "favicon", "url": sender, "favicon": body["favicon"]}))
        }
        "shortcut" => {
            let key = body["key"].as_str()?;
            let code = body["code"].as_str()?;
            if key.len() > 8 || code.len() > 24 {
                return None;
            }
            Some(json!({"type": "shortcut", "url": sender, "input": {
                "type": "keyDown", "key": key, "code": code, "control": body["control"].as_bool()?,
                "meta": body["meta"].as_bool()?, "shift": body["shift"].as_bool()?, "alt": false
            }}))
        }
        _ => None,
    }
}

// Only accept host-scoped cookies from a successful, non-followed /login
// response. Never let a server set cookies for a parent or unrelated domain.
fn login_cookie(instance: &Url, value: &str) -> Option<Cookie<'static>> {
    let host = instance.host_str()?;
    let local = matches!(host, "localhost" | "127.0.0.1" | "[::1]");
    if !(local || instance.scheme() == "https")
        || value.len() > 8192
        || !value.is_ascii()
        || value.bytes().any(|b| b.is_ascii_control())
    {
        return None;
    }
    let mut cookie = Cookie::parse(value.to_owned()).ok()?;
    if !cookie
        .name()
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
        || cookie.value().is_empty()
        || cookie
            .domain()
            .is_some_and(|domain| !host.eq_ignore_ascii_case(domain))
        || cookie.path().is_some_and(|path| !path.starts_with('/'))
    {
        return None;
    }
    cookie.set_domain(host.to_owned());
    if cookie.path().is_none() {
        cookie.set_path("/");
    }
    if instance.scheme() == "https" {
        cookie.set_secure(true);
    }
    Some(cookie)
}

fn load(view: &WebView, url: &Url, payload: &Value) -> Result<()> {
    if let Some(cookies) = payload["cookies"].as_array() {
        for header in cookies.iter().take(16).filter_map(Value::as_str) {
            if let Some(cookie) = login_cookie(url, header) {
                // Leave the regular sign-in page available on a cookie-store error.
                let _ = view.set_cookie(&cookie);
            }
        }
    }
    view.load_url(url.as_str())?;
    Ok(())
}

pub fn create(
    builder: WebViewBuilder<'_>,
    slot: &rune::NativeView,
    id: &str,
    url: &str,
    payload: &Value,
    emit: Emit,
) -> Result<WebView> {
    ensure!(slot.in_window(), "The Instance view is not mounted.");
    let Some(instance) = http_url(url) else {
        bail!("Invalid Instance URL.")
    };
    let Some(key) = token(&payload["eventKey"]) else {
        bail!("Missing Instance key.")
    };
    let observer = format!(
        "({OBSERVER})({}, {}, {});",
        json!(instance.origin().ascii_serialization()),
        json!(key),
        cfg!(target_os = "macos")
    );
    let version = payload["version"]
        .as_str()
        .filter(|v| {
            v.len() <= 64
                && v.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b".-".contains(&b))
        })
        .unwrap_or(env!("CARGO_PKG_VERSION"));
    let tab_id = id.to_owned();
    let send: Emit = Rc::new(move |mut event| {
        event["id"] = json!(tab_id);
        emit(event);
    });
    let (nav_origin, nav) = (instance.clone(), send.clone());
    let (popup_origin, popup) = (instance.clone(), send.clone());
    let (page_origin, page) = (instance.clone(), send.clone());
    let (source, ipc, key) = (instance.clone(), send.clone(), key.to_owned());
    let title = send.clone();
    let builder = builder
        .with_incognito(true)
        .with_devtools(false)
        .with_focused(false)
        .with_hotkeys_zoom(false)
        .with_background_color((19, 19, 19, 255))
        .with_user_agent(format!("Mozilla/5.0 A0-Launcher/{version}"))
        // WKWebView's Wry delegate would otherwise grant camera/mic requests.
        .with_permission_handler(|_| PermissionResponse::Default)
        .with_navigation_handler(move |url| navigation(&nav_origin, &url, false, &nav))
        .with_new_window_req_handler(move |url, _| {
            navigation(&popup_origin, &url, true, &popup);
            NewWindowResponse::Deny
        })
        .with_document_title_changed_handler(move |text| {
            title(json!({"type": "title", "title": text.chars().take(160).collect::<String>()}));
        })
        .with_on_page_load_handler(move |event, url| {
            if url.is_empty() || url == "about:blank" {
                return;
            }
            if !same_origin(&page_origin, &url) {
                // Some engines report a redirected commit after the navigation
                // decision. A different origin cannot retain this tab's lease.
                page(json!({"type": "destroyed"}));
            } else if matches!(event, PageLoadEvent::Started) {
                page(json!({"type": "loading", "url": url}));
            }
            // Require a live document's ready signal. WebView2 reports Finished
            // even for failed provisional loads, including invalid certificates.
        })
        .with_ipc_handler(move |request| {
            if let Some(event) =
                observation(&source, &request.uri().to_string(), &key, request.body())
            {
                ipc(event);
            }
        })
        .with_initialization_script(observer);
    #[cfg(target_os = "macos")]
    let builder = {
        use wry::WebViewBuilderExtDarwin;
        builder.with_on_web_content_process_terminate_handler(move || {
            send(json!({"type": "destroyed"}))
        })
    };
    #[cfg(windows)]
    let builder = {
        use wry::WebViewBuilderExtWindows;
        builder.with_profile_name(id)
    };
    let view = crate::mount_browser(builder, slot)?;
    #[cfg(windows)]
    watch_webview_lifetime(&view, send)?;
    #[cfg(target_os = "linux")]
    {
        use gtk::prelude::WidgetExt;
        use webkit2gtk::WebViewExt;
        use wry::WebViewExtUnix;
        // The GTK widget can outlive the WebKit process that hosted the page.
        let web = view.webview();
        let process = send.clone();
        web.connect_web_process_terminated(move |_, _| process(json!({"type":"destroyed"})));
        web.connect_destroy(move |_| send(json!({"type":"destroyed"})));
    }
    load(&view, &instance, payload)?;
    Ok(view)
}

#[cfg(windows)]
fn watch_webview_lifetime(view: &WebView, send: Emit) -> Result<()> {
    use webview2_com::{
        Microsoft::Web::WebView2::Win32::{
            COREWEBVIEW2_PROCESS_FAILED_KIND,
            COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED,
            COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED,
        },
        ProcessFailedEventHandler, WindowCloseRequestedEventHandler,
    };
    use wry::WebViewExtWindows;

    let web = view.webview();
    let process = send.clone();
    let failed = ProcessFailedEventHandler::create(Box::new(move |_, args| {
        // Keep a live main document through GPU, subframe and temporary
        // responsiveness failures. An unreadable failure cannot prove liveness.
        let ended = args.is_none_or(|args| {
            let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND::default();
            // SAFETY: WebView2 supplied these arguments on its UI thread.
            unsafe { args.ProcessFailedKind(&mut kind) }.is_err()
                || matches!(
                    kind,
                    COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED
                        | COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED
                )
        });
        if ended {
            process(json!({"type":"destroyed"}));
        }
        Ok(())
    }));
    // Wry destroys its child HWND on window.close(), independent of process exit.
    let closed = WindowCloseRequestedEventHandler::create(Box::new(move |_, _| {
        send(json!({"type":"destroyed"}));
        Ok(())
    }));
    // SAFETY: The UI thread owns this live WebView2. It retains both handlers
    // until close. Neither callback retains the view or destroys it inline.
    unsafe {
        let mut token = 0;
        web.add_ProcessFailed(&failed, &mut token)?;
        web.add_WindowCloseRequested(&closed, &mut token)?;
    }
    Ok(())
}

pub fn command(view: &WebView, origin_url: &str, payload: &Value) -> Result<Value> {
    let Some(instance) = http_url(origin_url) else {
        bail!("Invalid Instance URL.")
    };
    match payload["action"].as_str() {
        Some("navigate") => {
            let Some(url) = payload["url"].as_str().and_then(http_url) else {
                bail!("Invalid URL.")
            };
            ensure!(instance.origin() == url.origin(), "Invalid navigation.");
            load(view, &url, payload)?;
        }
        Some("zoom") => {
            let level = payload["level"]
                .as_f64()
                .unwrap_or_default()
                .clamp(-6.0, 6.0);
            view.zoom(1.2_f64.powf(level))?;
        }
        Some("reload") => {
            let url = view.url()?;
            let url = if same_origin(&instance, &url) {
                &url
            } else {
                origin_url
            };
            let mut headers = wry::http::HeaderMap::new();
            headers.insert("Cache-Control", "no-cache, no-store".parse()?);
            headers.insert("Pragma", "no-cache".parse()?);
            view.load_url_with_headers(url, headers)?;
        }
        Some("page-task") => {
            ensure!(
                same_origin(&instance, &view.url()?),
                "The Instance page changed."
            );
            let Some(id) = token(&payload["requestId"]) else {
                bail!("Invalid request id.")
            };
            let Some(script) = payload["script"].as_str().filter(|s| s.len() <= 16 * 1024) else {
                bail!("Invalid Instance task.")
            };
            // Only shell-owned section/microphone helpers reach this path.
            // Check the origin again at execution time in case navigation raced.
            let origin = json!(instance.origin().ascii_serialization());
            view.evaluate_script(&format!(
                r#"(async () => {{
              if (window !== top || location.origin !== {origin}) return;
              const reply = (value, failed) => window.ipc.postMessage(
                JSON.stringify({{type:"result", requestId:"{id}", value, failed}}));
              try {{ reply(await ({script}), false); }} catch {{ reply(null, true); }}
            }})()"#
            ))?;
        }
        _ => bail!("Unknown Instance action."),
    }
    Ok(Value::Null)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[test]
    fn navigation_reuses_the_same_origin_and_never_creates_an_unmanaged_window() {
        let instance = http_url("https://a.example.test:8443/a0").unwrap();
        let output = Rc::new(RefCell::new(Vec::new()));
        let collected = output.clone();
        let emit: Emit = Rc::new(move |value| collected.borrow_mut().push(value));
        let next = "https://a.example.test:8443/a0#profile";
        assert!(navigation(&instance, next, false, &emit));
        for blocked in [
            "a0app://content/index.html",
            "file:///private",
            "javascript:alert(1)",
            "https://user:secret@a.example.test:8443",
            "data:text/html,hello",
        ] {
            assert!(!navigation(&instance, blocked, false, &emit));
        }
        assert!(output.borrow().is_empty());
        assert!(!navigation(&instance, next, true, &emit));
        let outside = "https://a.example.test/a0";
        assert!(!navigation(&instance, outside, false, &emit));
        assert_eq!(
            output.borrow().as_slice(),
            &[
                json!({"type":"navigate","url":next}),
                json!({"type":"external","url":outside}),
            ]
        );
    }

    #[test]
    fn browser_observations_cannot_select_a_tab_or_invoke_launcher_methods() {
        let url = "https://instance.example.test/ui";
        let instance = http_url(url).unwrap();
        let message = r#"{"type":"ready","id":"other","eventKey":"fixture","url":"file:///other"}"#;
        assert_eq!(
            observation(&instance, url, "fixture", message),
            Some(json!({"type":"loaded","url":url}))
        );
        assert!(observation(&instance, "https://other.example.test", "fixture", message).is_none());
        assert!(observation(&instance, url, "different", message).is_none());
        for message in [
            r#"{"type":"invoke","eventKey":"fixture","action":"openPath"}"#,
            r#"{"type":"external","eventKey":"fixture","url":"https://example.test"}"#,
            r#"{"type":"result","requestId":"invalid"}"#,
            r#"{"type":"favicon","eventKey":"fixture","favicon":"https://example.test/icon"}"#,
        ] {
            assert!(observation(&instance, url, "fixture", message).is_none());
        }
    }

    #[test]
    fn response_cookies_stay_scoped_to_the_authenticated_instance_host() {
        let remote = http_url("https://a.example.test").unwrap();
        let cookie = login_cookie(&remote, "session=fixture; HttpOnly").unwrap();
        assert_eq!(cookie.domain(), Some("a.example.test"));
        assert_eq!(cookie.path(), Some("/"));
        assert_eq!(cookie.http_only(), Some(true));
        assert_eq!(cookie.secure(), Some(true));
        for invalid in [
            "sid=value; Domain=example.test",
            "sid=value; Domain=other.test",
            "a b=value",
            "sid=hello\r\nSet-Cookie: forged=1",
            "sid=value; Path=relative",
        ] {
            assert!(login_cookie(&remote, invalid).is_none());
        }
        assert!(login_cookie(&http_url("http://a.example.test").unwrap(), "sid=value").is_none());
        assert!(login_cookie(&http_url("http://127.0.0.1:1234").unwrap(), "sid=value").is_some());
    }
}
