//! Only trusted Launcher documents use this protocol. No HTTP server is
//! started and no Instance webview has an a0app handler.
use crate::worker::Pipe;
use anyhow::Result;
use rune::NativeView;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
};
use wry::{
    WebView, WebViewBuilder,
    http::{Request, Response},
};

const SCHEME: &str = "a0app";
const HEADER: &str = "/components/docker-manager/instance-tabs/detached.html";
const OVERLAY: &str = "/shell/a0_tag_overlay.html";

fn asset_path(root: &Path, encoded: &str) -> Option<PathBuf> {
    let decoded = percent_encoding::percent_decode_str(encoded)
        .decode_utf8()
        .ok()?;
    let relative = decoded.strip_prefix('/')?;
    if relative.contains(['\\', ':', '\0'])
        || relative.split('/').any(|p| matches!(p, "." | ".." | ""))
    {
        return None;
    }
    let target = root.join(relative).canonicalize().ok()?;
    (target.starts_with(root) && target.is_file()).then_some(target)
}

fn assets(root: &Path, req: Request<Vec<u8>>, overlay: bool) -> Response<Vec<u8>> {
    let uri = req.uri();
    let reject = || Response::builder().status(404).body(Vec::new()).unwrap();
    if uri.scheme_str() != Some(SCHEME)
        || uri.authority().map(|h| h.as_str()) != Some("content")
        || !matches!(req.method().as_str(), "GET" | "HEAD")
    {
        return reject();
    }
    let Some(path) = asset_path(root, uri.path()) else {
        return reject();
    };
    if overlay
        && !path.starts_with(root.join("app"))
        && !matches!(
            path.strip_prefix(root)
                .ok()
                .and_then(|p| p.to_str())
                .map(|p| p.replace('\\', "/"))
                .as_deref(),
            Some(
                "shell/a0_tag_overlay.html"
                    | "shell/a0_tag_overlay.js"
                    | "shell/a0_tag_overlay.css"
            )
        )
    {
        return reject();
    }
    let Ok(bytes) = fs::read(&path) else {
        return reject();
    };
    let mime = mime_guess::from_path(&path).first_or_octet_stream();
    // WKWebView custom schemes use opaque origins for ES module requests.
    // This protocol lives only on this trusted view, serving static assets.
    Response::builder()
        .header("Content-Type", mime.as_ref())
        .header("Content-Length", bytes.len())
        .header("Access-Control-Allow-Origin", "*")
        .header("Content-Security-Policy", "object-src 'none'; frame-src 'none'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'")
        .header("X-Content-Type-Options", "nosniff")
        .header("Cache-Control", "no-store")
        .body(if req.method() == "HEAD" { Vec::new() } else { bytes }).unwrap()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Invocation {
    token: String,
    id: u64,
    action: String,
    #[serde(default)]
    payload: Value,
}

fn dispatch(
    req: Request<String>,
    url: &str,
    surface: &str,
    token: &str,
    pipe: &Pipe,
    notify: &impl Fn(DocumentEvent),
) {
    if req.uri() != url || req.body().len() > 8 * 1024 * 1024 {
        return;
    }
    let Ok(call) = serde_json::from_str::<Invocation>(req.body()) else {
        return;
    };
    if call.token != token || call.id == 0 || call.action.len() > 96 {
        return;
    }
    // The dashboard is presentation state, never a backend invocation. Drop
    // malformed or secondary-window messages without passing them to the worker.
    if call.action == "dashboard.present" {
        if surface == crate::MAIN
            && req.body().len() <= 1024
            && let Ok(snapshot) = serde_json::from_value(call.payload)
        {
            notify(DocumentEvent::Dashboard(snapshot));
        }
        return;
    }
    // Rebuild the envelope. A page cannot supply the sender, message type,
    // result of a native request, or credentials for a different window.
    pipe.send(json!({"type":"invoke", "surface":surface, "id":call.id, "action":call.action, "payload":call.payload}));
}

pub enum DocumentEvent {
    Dashboard(crate::dashboard::Snapshot),
    Ready,
    Terminated,
}

pub fn create(
    builder: WebViewBuilder<'_>,
    slot: &NativeView,
    surface: &str,
    root: &Path,
    pipe: Pipe,
    smoke: bool,
    notify: impl Fn(DocumentEvent) + Clone + 'static,
) -> Result<WebView> {
    let root = root.canonicalize()?;
    let overlay = surface.starts_with("tag-");
    let path = if overlay {
        OVERLAY.to_owned()
    } else if surface == "main" {
        "/index.html".to_owned()
    } else {
        format!("{HEADER}?tabId={surface}")
    };
    let document = if cfg!(windows) {
        format!("http://a0app.content{path}")
    } else {
        format!("a0app://content{path}")
    };
    let expected = document.clone();
    // System webviews may otherwise reload a privileged document on F5 or
    // Ctrl+R, losing unsaved work and invalidating its project sessions.
    let loaded = std::rc::Rc::new(std::cell::Cell::new(false));
    let finished = loaded.clone();
    let sender = surface.to_owned();
    let nav = pipe.clone();
    let external = pipe.clone();
    let mut builder = builder
        .with_incognito(true)
        .with_focused(!overlay)
        .with_background_color((19, 19, 19, 255))
        .with_permission_handler(|_| wry::PermissionResponse::Deny)
        .with_download_started_handler(|_, _| false)
        .with_asynchronous_custom_protocol(SCHEME.into(), move |_, req, responder| {
            let root = root.clone();
            let _ = rune::task::spawn("Load Launcher asset", move || {
                responder.respond(assets(&root, req, overlay));
            });
        })
        .with_navigation_handler(move |to| {
            if to.split('#').next() == Some(expected.as_str()) {
                return !loaded.get();
            }
            if overlay
                && to.len() <= 64 * 1024
                && (to.starts_with("a0-tag-compose://") || to.starts_with("a0-tag-overlay://"))
            {
                nav.event("tag.intent", json!({"surface":sender, "url":to}));
            }
            false
        })
        .with_new_window_req_handler(move |link, _| {
            if !overlay && !smoke {
                external.event("launcher.link", Value::String(link));
            }
            wry::NewWindowResponse::Deny
        });
    let page = document.clone();
    let ready = notify.clone();
    builder = builder.with_on_page_load_handler(move |event, url| {
        if matches!(event, wry::PageLoadEvent::Finished)
            && url.split('#').next() == Some(page.as_str())
            && !finished.replace(true)
        {
            ready(DocumentEvent::Ready);
        }
    });
    if !overlay {
        let mut bytes = [0; 16];
        getrandom::fill(&mut bytes).map_err(|_| anyhow::anyhow!("Random source unavailable"))?;
        let token = format!("{:032x}", u128::from_le_bytes(bytes));
        let config = json!({
            "token":token, "url":document, "smoke":smoke,
            "platform":match std::env::consts::OS {"macos"=>"darwin","windows"=>"win32",v=>v},
            "arch":match std::env::consts::ARCH {"aarch64"=>"arm64","x86_64"=>"x64",v=>v},
        });
        let surface = surface.to_owned();
        let document = document.clone();
        let bootstrap = format!("{}({config});", include_str!("../shell/preload.js"));
        if smoke {
            builder = builder.with_initialization_script(include_str!("../scripts/smoke-view.js"));
        }
        let dashboard = notify.clone();
        builder = builder
            .with_initialization_script(&bootstrap)
            .with_ipc_handler(move |req| {
                dispatch(req, &document, &surface, &token, &pipe, &dashboard)
            });
    }
    let view = crate::mount_browser(builder, slot, move || notify(DocumentEvent::Terminated))?;
    // Register process monitors before navigating. WebView2's load_url
    // expects the mapped virtual URL, which is also our exact IPC origin.
    view.load_url(&document)?;
    slot.set_occupied(true);
    Ok(view)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protocol_only_serves_files_in_the_expected_tree() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("app");
        fs::create_dir(&root).unwrap();
        let root = root.canonicalize().unwrap();
        fs::write(root.join("index.html"), "fixture").unwrap();
        let secret = tmp.path().join("outside.txt");
        fs::write(&secret, "not public").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&secret, root.join("escape")).unwrap();
        let read = |url| assets(&root, Request::get(url).body(vec![]).unwrap(), false);
        assert_eq!(read("a0app://content/index.html?q=1").body(), b"fixture");
        for url in [
            "a0app://other/index.html",
            "a0app://content/%2e%2e/outside.txt",
            "a0app://content/..%5coutside.txt",
            "a0app://content/escape",
            "a0app://content/%2Fetc/passwd",
            "a0app://content/C%3A/test",
            "https://content/index.html",
        ] {
            assert_eq!(read(url).status(), 404, "{url}");
        }
    }

    #[test]
    fn renderer_cannot_spoof_a_native_reply_or_window_identity() {
        for frame in [
            r#"{"id":1,"token":"fixture","action":"example","surface":"main"}"#,
            r#"{"id":1,"token":"fixture","action":"example","type":"result"}"#,
        ] {
            assert!(serde_json::from_str::<Invocation>(frame).is_err());
        }
    }
}
