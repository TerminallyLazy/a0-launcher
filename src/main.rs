#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod content;
mod credentials;
mod dashboard;
mod desktop;
mod instance;
#[cfg(target_os = "linux")]
mod linux_microphone;
mod open_path;
mod paths;
mod permissions;
mod service;
mod updater;
mod view;
mod worker;

use anyhow::{Context, Result, bail};
use rune::{
    App, AppHandle, AppSpec, CloseResponse, NativeView, SharedWindowSpec, Tx, WindowHandle,
    WindowOptions,
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    path::PathBuf,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use worker::{Resources, Worker};
use wry::{WebContext, WebView, WebViewBuilder};

const APP_ID: &str = "ai.agent0.launcher";
const TITLE: &str = "Agent Zero Launcher";
// The packaging command can select a release independently of Cargo.toml.
const APP_VERSION: &str = match option_env!("A0_LAUNCHER_APP_VERSION") {
    Some(version) => version,
    None => env!("CARGO_PKG_VERSION"),
};
const MAIN: &str = "main";

// WebView2 needs a writable user data folder even for InPrivate profiles.
// The other engines create an ephemeral store per view.
fn browser_builder(context: &mut Option<WebContext>) -> WebViewBuilder<'_> {
    match context {
        Some(ctx) => WebViewBuilder::new_with_web_context(ctx),
        None => WebViewBuilder::new(),
    }
}

fn mount_browser(
    builder: WebViewBuilder<'_>,
    slot: &NativeView,
    terminated: impl Fn() + Clone + 'static,
) -> Result<WebView> {
    #[cfg(target_os = "macos")]
    let builder = {
        use wry::WebViewBuilderExtDarwin;
        builder.with_on_web_content_process_terminate_handler(terminated)
    };
    #[cfg(target_os = "macos")]
    let web = builder.build_as_child(slot)?;
    // Rune already supplies a dedicated child HWND. The normal WebView2
    // builder subclasses that HWND and resizes the controller on WM_SIZE.
    #[cfg(windows)]
    let web = builder.build(slot)?;
    #[cfg(target_os = "linux")]
    let web = {
        use rune::raw_window_handle::{
            HasWindowHandle, RawWindowHandle, WindowHandle, XlibWindowHandle,
        };
        let handle = slot.window_handle()?;
        let RawWindowHandle::Xcb(xcb) = handle.as_raw() else {
            bail!("Launcher needs an X11 or XWayland native slot");
        };
        // SAFETY: XCB and Xlib use the same server-side XID. Wry takes the
        // XID on GTK's connection to the same display, never an XCB pointer.
        // Keep the original borrow live through construction. Surface owns
        // the Rune slot until after the Wry child has been destroyed.
        let xid = XlibWindowHandle::new(xcb.window.get().into());
        let xlib = unsafe { WindowHandle::borrow_raw(RawWindowHandle::Xlib(xid)) };
        builder.build_as_child(&xlib)?
    };
    #[cfg(windows)]
    watch_webview_lifetime(&web, terminated)?;
    #[cfg(target_os = "linux")]
    {
        use gtk::prelude::WidgetExt;
        use webkit2gtk::WebViewExt;
        use wry::WebViewExtUnix;
        // The GTK widget can outlive the WebKit process that hosted the page.
        let widget = web.webview();
        let process = terminated.clone();
        widget.connect_web_process_terminated(move |_, _| process());
        widget.connect_destroy(move |_| terminated());
    }
    Ok(web)
}

#[cfg(windows)]
fn watch_webview_lifetime(view: &WebView, terminated: impl Fn() + Clone + 'static) -> Result<()> {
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
    let process = terminated.clone();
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
            process();
        }
        Ok(())
    }));
    // Wry destroys its child HWND on window.close(), independent of process exit.
    let closed = WindowCloseRequestedEventHandler::create(Box::new(move |_, _| {
        terminated();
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

/// The Rune slot owns its native parent. Drop the child before that parent.
#[derive(Default)]
struct Surface {
    web: Option<WebView>,
    slot: NativeView,
    #[cfg(target_os = "linux")]
    requested: Rc<std::cell::Cell<(u32, u32)>>,
    #[cfg(target_os = "linux")]
    applied: (u32, u32),
}

impl Surface {
    fn element(&self, el: rune::El) -> rune::El {
        let el = el.native_view(&self.slot);
        // Rune sizes the X11 container, but Wry needs an explicit allocation
        // for GTK inside the foreign window. Record the backing pixels so GTK
        // can apply its own scaling independently of Rune.
        #[cfg(target_os = "linux")]
        let el = {
            let requested = self.requested.clone();
            el.on_layout_tx(move |_: &mut State, [_, _, w, h], tx| {
                let pixels = |v: f32| (v * tx.scale()).round().max(1.) as u32;
                requested.set((pixels(w), pixels(h)));
                tx.live_only();
            })
        };
        el
    }

    #[cfg(target_os = "macos")]
    fn shares_window(&self, doc: &Document) -> bool {
        use wry::WebViewExtMacOS;
        // A slot can be in *a* window throughout the move. Compare the
        // actual WKWebView parents. Wry's ns_window() unwraps during transit.
        let owner = |web: &WebView| web.webview().window();
        matches!(
            (self.web.as_ref().and_then(owner), doc.surface.web.as_ref().and_then(owner)),
            (Some(child), Some(parent)) if std::ptr::eq(&*child, &*parent)
        )
    }

    #[cfg(target_os = "linux")]
    fn resize(&mut self) -> Result<()> {
        let size = self.requested.get();
        if size != (0, 0)
            && size != self.applied
            && let Some(web) = &self.web
        {
            web.set_bounds(wry::Rect {
                position: wry::dpi::PhysicalPosition::new(0, 0).into(),
                size: wry::dpi::PhysicalSize::new(size.0, size.1).into(),
            })?;
            self.applied = size;
        }
        Ok(())
    }
}

#[derive(Default)]
struct Document {
    surface: Surface,
    window: Option<WindowHandle>,
    #[cfg(target_os = "linux")]
    on_screen: bool,
    picker: Option<(u64, Value)>,
    opening: Option<(u64, Instant)>,
}

struct PendingInstance {
    request: u64,
    data: Value,
    deadline: Option<Instant>,
}

impl PendingInstance {
    // A completely covered or minimized window can't present the first frame
    // of a new native slot. Wait for reveal before charging the mount timeout.
    fn expired(&mut self, visible: bool, now: Instant) -> bool {
        if !visible {
            self.deadline = None;
            return false;
        }
        now >= *self
            .deadline
            .get_or_insert_with(|| now + Duration::from_secs(15))
    }
}

// During reattachment the detached window can still own the browser until
// the main window takes ownership. Drop it after the Surface, even on tab close.
struct ReturningWindow {
    request: u64,
    parent: WindowHandle,
    #[cfg(not(target_os = "macos"))]
    armed: bool,
}

impl Drop for ReturningWindow {
    fn drop(&mut self) {
        self.parent.close();
    }
}

struct Instance {
    surface: Surface,
    #[cfg(target_os = "linux")]
    microphone: linux_microphone::Microphone,
    origin: String,
    pending: Option<PendingInstance>,
    detached: bool,
    returning: Option<ReturningWindow>,
    visible: bool,
}

#[derive(Default)]
struct State {
    app: Option<AppHandle<State>>,
    worker: Option<Worker>,
    resources: Option<Resources>,
    root: Option<PathBuf>,
    documents: HashMap<String, Document>,
    instances: HashMap<String, Instance>,
    browser_context: Option<WebContext>,
    active: Option<(String, f32, f32)>,
    splash: view::Splash,
    dashboard: Option<dashboard::Snapshot>,
    shortcut: Option<rune::ShortcutId>,
    closing: bool,
    project_dirty: bool,
    applying_update: bool,
    smoke_pass: Option<Arc<AtomicBool>>,
    deadline: Option<Instant>,
}

impl State {
    fn start(&mut self, window: WindowHandle, smoke: bool) -> Result<()> {
        #[cfg(target_os = "macos")]
        desktop::style_main_window(&window);
        #[cfg(windows)]
        wry::webview_version().context(
            "Install or repair the Microsoft Edge WebView2 Runtime, then reopen Launcher.",
        )?;
        let resources = Resources::locate(smoke)?;
        let worker = Worker::launch(&resources, self.app.clone().unwrap())?;
        if cfg!(windows) {
            self.browser_context = Some(WebContext::new(Some(resources.data.join("WebView2"))));
        }
        self.resources = Some(resources);
        self.worker = Some(worker);
        self.documents.insert(
            MAIN.into(),
            Document {
                window: Some(window),
                ..Default::default()
            },
        );
        Ok(())
    }

    fn fail(&mut self, message: &str) {
        eprintln!("[launcher] {message}");
        self.splash.error = Some(message.to_string());
        self.root = None;
        // A fatal primary/transport failure must not leave hidden gateway
        // leases or a global shortcut active behind the error screen.
        if let Some(worker) = &self.worker {
            worker.pipe.send(json!({"type":"shutdown"}));
        }
        if self.shortcut.is_some() {
            let _ = desktop::shortcut(self, false);
        }
        self.instances.clear();
        self.documents.remove(MAIN);
        let windows: Vec<_> = self.documents.keys().cloned().collect();
        for key in windows {
            self.close_window(&key);
        }
    }

    fn pipe(&self) -> worker::Pipe {
        self.worker.as_ref().unwrap().pipe.clone()
    }

    fn invoke_startup(&self, action: &str) {
        self.pipe()
            .send(json!({"type":"invoke", "surface":"startup", "action":action, "id":1}));
    }

    fn apply_update(&mut self, id: u64, payload: Value) {
        let pipe = self.pipe();
        if self.applying_update
            || self.project_dirty
            || self.smoke_pass.is_some()
            || self.splash.update["state"] != "installing"
        {
            pipe.reply(Some(id), Err("Installation is not available.".into()));
            return;
        }
        // Set the quit guard on the UI thread *before* the background task
        // can start an atomic app swap. Preparation and downloads remain
        // cancellable. A failed handoff must leave Launcher usable.
        self.applying_update = true;
        let app = self.app.clone().unwrap();
        if rune::task::spawn("Install Launcher update", move || {
            let result = updater::handle("applyUpdate", &payload);
            app.update(move |state, _| {
                state.applying_update = false;
                pipe.reply(Some(id), result);
            });
        })
        .is_err()
        {
            self.applying_update = false;
            self.pipe()
                .reply(Some(id), Err("Could not start installation.".into()));
        }
    }

    fn receive(&mut self, message: Value, tx: &mut Tx) -> bool {
        if self.closing || self.splash.error.is_some() {
            return false;
        }
        let surface = message["surface"].as_str().unwrap_or_default();
        let payload = &message["payload"];
        let action = message["action"].as_str().unwrap_or_default();
        let id = message["id"].as_u64();
        match message["type"].as_str() {
            Some("event" | "reply") if surface != "startup" => {
                if let Some(web) = self
                    .documents
                    .get(surface)
                    .and_then(|d| d.surface.web.as_ref())
                {
                    // Serialize exactly one JSON argument, never interpolate script text
                    // from a response or from a user-provided tab name.
                    let _ = web.evaluate_script(&format!("window.__a0Receive?.({message})"));
                }
                false
            }
            Some("native") => {
                if action == "applyUpdate"
                    && let Some(id) = id
                {
                    self.apply_update(id, payload.clone());
                    return false;
                }
                if action == "dialog"
                    && let Some(id) = id
                {
                    let owner = payload["owner"].as_str().unwrap_or(MAIN);
                    // File dialogs use the window of the current Rune transaction.
                    // AppHandle updates start on the primary window, so defer a
                    // secondary picker to its owner's next frame.
                    if owner == MAIN {
                        desktop::choose(tx, self.pipe(), Some(id), payload);
                    } else if let Some(doc) = self.documents.get_mut(owner)
                        && doc.picker.is_none()
                    {
                        doc.picker = Some((id, payload.clone()));
                        return true;
                    } else {
                        self.pipe()
                            .reply(Some(id), Err("The owning window is unavailable.".into()));
                    }
                    return false;
                }
                if matches!(action, "instance.detach" | "tag.open")
                    && let Some(id) = id
                {
                    let key = payload["id"].as_str().unwrap_or_default();
                    if let Err(error) = self.open_window(key, id, payload, action == "tag.open", tx)
                    {
                        self.pipe().reply(Some(id), Err(error.to_string()));
                    }
                    return true;
                }
                if action == "instance.reattach"
                    && let Some(id) = id
                {
                    let key = payload["id"].as_str().unwrap_or_default();
                    if let Err(error) = self.reattach(key, id, tx) {
                        self.pipe().reply(Some(id), Err(error.to_string()));
                    }
                    return true;
                }
                if action == "instance.create"
                    && let Some(id) = id
                {
                    if let Err(e) = self.create_instance(id, payload) {
                        self.pipe().reply(Some(id), Err(e.to_string()));
                    } else if tx.window_visible() {
                        Self::mount_after_frame(tx);
                    }
                    return true;
                }
                let result = self.native(action, payload, tx);
                if let Err(e) = &result
                    && id.is_none()
                {
                    eprintln!("[launcher] {action}: {e}");
                }
                self.pipe().reply(id, result.map_err(|e| e.to_string()));
                true
            }
            _ => false,
        }
    }

    fn create_instance(&mut self, request: u64, data: &Value) -> Result<()> {
        let id = data["id"].as_str().context("Missing tab ID")?;
        if !valid_tab(id) || self.instances.contains_key(id) {
            bail!("Invalid or duplicate tab ID");
        }
        self.instances.insert(
            id.to_owned(),
            Instance {
                surface: Surface::default(),
                #[cfg(target_os = "linux")]
                microphone: linux_microphone::Microphone::default(),
                origin: data["url"]
                    .as_str()
                    .context("Missing Instance URL")?
                    .to_string(),
                pending: Some(PendingInstance {
                    request,
                    data: data.clone(),
                    deadline: None,
                }),
                detached: false,
                returning: None,
                visible: false,
            },
        );
        Ok(())
    }

    fn native(&mut self, action: &str, p: &Value, tx: &mut Tx) -> Result<Value> {
        let key = p["id"].as_str().unwrap_or_default();
        match action {
            "startup.status" => {
                self.splash.status = p["message"].as_str().unwrap_or_default().into()
            }
            "startup.update" => self.splash.update = p.clone(),
            "startup.error" => {
                self.fail(p["message"].as_str().unwrap_or("Launcher failed to start."))
            }
            "startup.open" => {
                let root = PathBuf::from(p["root"].as_str().context("Missing content path")?)
                    .canonicalize()?;
                if !root.join("index.html").is_file() {
                    bail!("Missing Launcher content");
                }
                self.root = Some(root);
                Self::mount_after_frame(tx);
            }
            "instance.command" => {
                let tab = self.instances.get(key).context("Instance closed")?;
                if p["action"] == "focus" {
                    // Layout and focus may arrive in the same redraw. Wry cannot
                    // focus a WKWebView while its slot has no parent window.
                    if !tab.detached {
                        tx.focus_when_shown(key, false);
                    }
                    return Ok(Value::Bool(true));
                }
                let web = tab.surface.web.as_ref().context("Instance is not ready")?;
                return instance::command(web, &tab.origin, p);
            }
            "instance.layout" => {
                let bounds = &p["bounds"];
                self.active = match (bounds["x"].as_f64(), bounds["y"].as_f64()) {
                    (Some(x), Some(y)) if valid_tab(key) && x >= 0.0 && y >= 0.0 => {
                        Some((key.to_owned(), x.round() as f32, y.round() as f32))
                    }
                    _ => None,
                };
            }
            "instance.visibility" => {
                self.instances
                    .get_mut(key)
                    .context("Instance closed")?
                    .visible = p["visible"] == true;
            }
            "instance.close" => {
                if let Some(tab) = self.instances.remove(key) {
                    let request = tab
                        .pending
                        .map(|open| open.request)
                        .or_else(|| tab.returning.as_ref().map(|old| old.request));
                    if request.is_some() {
                        self.pipe().reply(request, Err("Instance closed".into()));
                    }
                }
                self.close_window(key);
            }
            "window.focus" => self.focus(key),
            "tag.close" if key.starts_with("tag-") => self.close_window(key),
            "tag.resize" if key.starts_with("tag-") => {
                if let Some(handle) = self.documents.get(key).and_then(|d| d.window.as_ref()) {
                    handle.resize_instant((690., if p["expanded"] == true { 270. } else { 170. }));
                }
            }
            "tag.render" if key.starts_with("tag-") => {
                let method = match p["view"].as_str() {
                    Some("overlay") => "renderA0TagOverlay",
                    Some("composer") => "renderA0TagComposer",
                    Some("attachments") => "renderA0TagAttachments",
                    Some("microphone") => "renderA0TagMicrophone",
                    Some("microphoneStatus") => "renderA0TagMicrophoneStatus",
                    Some("closeMenu") => "closeA0TagAttachmentMenu",
                    _ => bail!("Invalid A0 Tag view"),
                };
                let web = self
                    .documents
                    .get(key)
                    .and_then(|doc| doc.surface.web.as_ref())
                    .context("A0 Tag closed")?;
                web.evaluate_script(&format!("window.{method}?.({})", p["data"]))?;
            }
            "tag.copy" => {
                if let Some(text) = p["text"].as_str().filter(|s| s.len() <= 64 * 1024) {
                    tx.copy(text.to_owned());
                }
            }
            "tag.shortcut" => return desktop::shortcut(self, p["enabled"] == true),
            "openExternal" => tx.open_url(p["url"].as_str().context("Missing URL")?)?,
            "project.dirty" => {
                self.project_dirty = p["dirty"].as_bool().context("Invalid project state")?
            }
            "confirmUpdate" => return Ok(Value::Bool(desktop::confirm_update(p))),
            "app.quit" => tx.request_quit(),
            "app.restart" => tx.request_relaunch(),
            #[cfg(target_os = "macos")]
            "smoke.ownsTab" if self.smoke_pass.is_some() => {
                let owner = p["surface"]
                    .as_str()
                    .and_then(|name| self.documents.get(name));
                let tab = self.instances.get(key);
                return Ok(Value::Bool(
                    matches!((tab, owner), (Some(tab), Some(doc)) if tab.surface.shares_window(doc)),
                ));
            }
            "smoke.viewport" if self.smoke_pass.is_some() => {
                let handle = self
                    .documents
                    .get(MAIN)
                    .and_then(|d| d.window.as_ref())
                    .context("Launcher window unavailable")?;
                let height = if let Some(p) = handle.placement() {
                    f64::from(p.content_size.1) / p.scale
                } else {
                    // Wayland does not expose absolute window placement.
                    let w = handle
                        .native_window()
                        .context("Launcher window not ready")?;
                    f64::from(w.inner_size().height) / w.scale_factor()
                };
                return Ok(json!({"height": height, "tools": dashboard::TOOLS_HEIGHT}));
            }
            "smoke.finish" if self.smoke_pass.is_some() => {
                let pass = p["ok"] == true;
                self.smoke_pass
                    .as_ref()
                    .unwrap()
                    .store(pass, Ordering::Release);
                eprintln!("[smoke] {}", if pass { "passed" } else { "failed" });
                tx.request_quit();
            }
            _ => bail!("Unsupported native action"),
        }
        Ok(Value::Bool(true))
    }

    fn open_window(&mut self, key: &str, id: u64, p: &Value, tag: bool, tx: &mut Tx) -> Result<()> {
        if self.documents.contains_key(key)
            || (if tag {
                !key.starts_with("tag-")
            } else {
                !valid_tab(key)
            })
        {
            bail!("Invalid window key");
        }
        if !tag {
            let tab = self.instances.get(key).context("Instance closed")?;
            if tab.detached || tab.returning.is_some() {
                bail!("Instance is not ready to detach");
            }
        }
        let title = if tag {
            "A0 Tag"
        } else {
            p["title"].as_str().unwrap_or("Agent Zero")
        };
        let interactive = p["interactive"] == true;
        let size = if tag {
            if p["composer"] == true {
                (690., 170.)
            } else if interactive {
                (390., 226.)
            } else {
                (390., 92.)
            }
        } else {
            (1280., 900.)
        };
        let mut spec = SharedWindowSpec::new(format!("{key}:{id}"), title, size, view::view)
            .poll(Self::poll)
            .on_close(Self::closed)
            .on_focus(Self::focus_changed)
            .centered();
        if tag {
            spec = spec
                .min_size(size)
                .resize_anchor(rune::ResizeAnchor::Bottom)
                .options(
                    WindowOptions::default()
                        .borderless(true)
                        .resizable(false)
                        .always_on_top(true)
                        .click_through(!interactive),
                );
            if p["composer"] != true {
                spec = spec.open_inactive();
            }
        } else {
            spec = spec
                .chrome(WINDOW_CHROME)
                .min_size((640., 480.))
                .on_close_request(|s, tx| {
                    // An OS close may already be queued when reattachment starts.
                    if s.instances
                        .values()
                        .filter_map(|tab| tab.returning.as_ref())
                        .any(|old| Some(old.parent.key()) == tx.window_key())
                    {
                        CloseResponse::Defer
                    } else {
                        CloseResponse::Close
                    }
                });
        }
        let window = tx.open_shared_window(spec);
        tx.wake_after(Duration::from_secs(15));
        self.documents.insert(
            key.into(),
            Document {
                window: Some(window),
                opening: Some((id, Instant::now() + Duration::from_secs(15))),
                ..Default::default()
            },
        );
        Ok(())
    }

    // Use a distinct Rune key for each detach. A late close notification
    // from a previous header must not release a newly detached tab.
    fn document_key<'a>(&self, window: &'a str) -> Option<&'a str> {
        let (key, _) = window.split_once(':')?;
        let handle = self.documents.get(key)?.window.as_ref()?;
        (handle.key() == window).then_some(key)
    }

    fn document_event(&mut self, window: &str, event: content::DocumentEvent) -> bool {
        if self.closing || self.splash.error.is_some() {
            return false;
        }
        // GTK also reports destruction on an intentional drop. Resolve the
        // exact Rune window after queuing, even if this tab detached again.
        let key = if window == MAIN {
            MAIN
        } else if let Some(key) = self.document_key(window) {
            key
        } else {
            return false;
        };
        let Some(doc) = self.documents.get_mut(key) else {
            return false;
        };
        if let content::DocumentEvent::Dashboard(snapshot) = event {
            if key != MAIN || self.dashboard.as_ref() == Some(&snapshot) {
                return false;
            }
            // Keep the HTML header and navigation available until the matching
            // native controls have a complete snapshot for this main document.
            if (self.dashboard.is_none()
                || (snapshot.tools_ready()
                    && !self
                        .dashboard
                        .as_ref()
                        .is_some_and(dashboard::Snapshot::tools_ready)))
                && let Some(web) = doc.surface.web.as_ref()
            {
                dashboard::acknowledge(web, snapshot.tools_ready());
            }
            self.dashboard = Some(snapshot);
            return true;
        }
        if matches!(event, content::DocumentEvent::Terminated) {
            if key == MAIN {
                self.fail("The Launcher interface stopped. Reopen Launcher to continue.");
            } else if let Some(window) = self.window_ended(key) {
                window.close();
            }
            return true;
        }
        if let Some((id, _)) = doc.opening.take() {
            if let Some(tab) = self.instances.get_mut(key) {
                // Keep the live view attached until its new header is ready.
                tab.detached = true;
                tab.visible = true;
            }
            self.pipe().reply(Some(id), Ok(Value::Bool(true)));
        }
        self.pipe().event("document.ready", json!({"surface":key}));
        true
    }

    fn remove_document(&mut self, key: &str) -> Option<Document> {
        let mut doc = self.documents.remove(key)?;
        if let Some((id, _)) = doc.opening {
            self.pipe()
                .reply(Some(id), Err("Could not open the new window.".into()));
        }
        if let Some((id, _)) = doc.picker.take() {
            self.pipe()
                .reply(Some(id), Ok(json!({"canceled":true,"filePaths":[]})));
        }
        Some(doc)
    }

    fn close_window(&mut self, key: &str) {
        if key != MAIN
            && let Some(doc) = self.remove_document(key)
            && let Some(win) = doc.window
        {
            win.close();
        }
    }

    fn window_ended(&mut self, key: &str) -> Option<WindowHandle> {
        let doc = self.remove_document(key)?;
        // A failed open rejects its request. Only an already established
        // header owns an Instance, which must drop before its native parent.
        if doc.opening.is_none() && !self.closing {
            self.pipe()
                .event("window.closed", Value::String(key.into()));
            self.instances.remove(key);
        }
        doc.window
    }

    fn closed(s: &mut Self, tx: &mut Tx) {
        if let Some(key) = tx.window_key().and_then(|k| s.document_key(k)) {
            s.window_ended(key);
        }
    }

    fn focus_changed(s: &mut Self, focused: bool, tx: &mut Tx) {
        if !focused
            && let Some(key) = tx
                .window_key()
                .and_then(|k| s.document_key(k))
                .filter(|k| k.starts_with("tag-"))
        {
            s.pipe().event("tag.blur", Value::String(key.into()));
        }
    }

    fn focus(&self, key: &str) {
        if let Some(doc) = self.documents.get(key) {
            if let Some(window) = &doc.window {
                window.open();
            }
            if doc.surface.slot.in_window()
                && let Some(web) = &doc.surface.web
            {
                let _ = web.focus();
            }
        }
    }

    fn reattach(&mut self, key: &str, request: u64, tx: &mut Tx) -> Result<()> {
        if !self.instances.get(key).context("Instance closed")?.detached {
            bail!("Instance already attached");
        }
        let parent = self
            .remove_document(key)
            .and_then(|doc| doc.window)
            .context("Missing detached window")?;
        parent.hide();
        let tab = self.instances.get_mut(key).unwrap();
        tab.detached = false;
        tab.returning = Some(ReturningWindow {
            request,
            parent,
            #[cfg(not(target_os = "macos"))]
            armed: false,
        });
        self.focus(MAIN);
        tx.request_poll();
        Ok(())
    }

    #[cfg(not(target_os = "macos"))]
    fn present_returning(&mut self, tx: &mut Tx) {
        if tx.window_key() != Some(MAIN) || !tx.window_visible() {
            return;
        }
        for (key, tab) in &mut self.instances {
            let Some(old) = tab.returning.as_mut().filter(|old| !old.armed) else {
                continue;
            };
            old.armed = true;
            let id = key.clone();
            let request = old.request;
            tx.after_presented(move |s: &mut Self, outcome, tx| {
                let Some(tab) = s.instances.get_mut(&id) else {
                    return;
                };
                let Some(old) = tab.returning.as_mut().filter(|old| old.request == request) else {
                    return;
                };
                if matches!(outcome, rune::PresentedOutcome::Presented(_)) {
                    tab.returning = None;
                    s.pipe().reply(Some(request), Ok(Value::Bool(true)));
                } else {
                    // Rune also discards callbacks queued inside the discard
                    // callback. Retry from the next visible main-window poll.
                    old.armed = false;
                    tx.wake_after(Duration::from_millis(16));
                }
            });
        }
    }

    fn mount_after_frame(tx: &mut Tx) {
        // Rune's macOS CPU painter does not deliver after_presented callbacks.
        // Poll the native slot on the next turn, just as on window reveal.
        #[cfg(target_os = "macos")]
        tx.wake_after(Duration::from_millis(16));
        #[cfg(not(target_os = "macos"))]
        tx.after_presented(|s: &mut Self, _, tx| {
            if !s.closing
                && let Err(error) = s.mount(tx)
            {
                s.fail(&format!("Cannot open the Launcher interface. {error}"));
            }
        });
    }

    fn mount(&mut self, tx: &mut Tx) -> Result<bool> {
        let Some(root) = &self.root else {
            return Ok(false);
        };
        let resources = self.resources.as_ref().unwrap();
        let pipe = self.pipe();
        let mut pending = false;
        let mut changed = false;
        let mut failed = Vec::new();
        for (key, doc) in &mut self.documents {
            if let Some((_, deadline)) = doc.opening {
                if Instant::now() >= deadline {
                    failed.push(key.clone());
                    continue;
                }
                tx.wake_after(deadline.saturating_duration_since(Instant::now()));
            }
            if doc.surface.web.is_some() {
                continue;
            }
            if !doc.surface.slot.in_window() {
                pending |= tx.window_visible();
                continue;
            }
            let assets = if key.starts_with("tag-") {
                &resources.root
            } else {
                root
            };
            let app = self.app.clone().unwrap();
            let window = doc
                .window
                .as_ref()
                .context("Missing Launcher window")?
                .key()
                .to_owned();
            let created = content::create(
                browser_builder(&mut self.browser_context),
                &doc.surface.slot,
                key,
                assets,
                pipe.clone(),
                resources.smoke,
                move |event| {
                    let window = window.clone();
                    app.update_if(move |state, _| state.document_event(&window, event));
                },
            );
            match created {
                Ok(web) => doc.surface.web = Some(web),
                Err(error) if key == MAIN => return Err(error),
                Err(_) => failed.push(key.clone()),
            }
            changed = true;
        }
        for (key, tab) in &mut self.instances {
            // The macOS CPU painter moves the browser without a Metal
            // presentation callback. Check AppKit's actual parent on the UI thread.
            #[cfg(target_os = "macos")]
            if tab.returning.is_some() && tx.window_key() == Some(MAIN) {
                if self
                    .documents
                    .get(MAIN)
                    .is_some_and(|doc| tab.surface.shares_window(doc))
                {
                    let request = tab.returning.take().unwrap().request;
                    pipe.reply(Some(request), Ok(Value::Bool(true)));
                    changed = true;
                } else {
                    pending |= tx.window_visible();
                }
            }
            let Some(open) = tab.pending.as_mut() else {
                continue;
            };
            if !tab.surface.slot.in_window() {
                if tx.window_key() == Some(MAIN) {
                    if open.expired(tx.window_visible(), Instant::now()) {
                        pipe.reply(
                            Some(open.request),
                            Err("Could not mount the Instance view.".into()),
                        );
                        tab.pending = None;
                        changed = true;
                    } else {
                        pending |= tx.window_visible();
                    }
                }
                continue;
            }
            let PendingInstance {
                request: id, data, ..
            } = tab.pending.take().unwrap();
            let events = pipe.clone();
            let send = Rc::new(move |event| events.event("instance.event", event));
            let result = instance::create(
                browser_builder(&mut self.browser_context),
                &tab.surface.slot,
                key,
                &tab.origin,
                &data,
                send,
                #[cfg(target_os = "linux")]
                (!resources.smoke).then_some(&tab.microphone),
            );
            match result {
                Ok(web) => {
                    tab.surface.web = Some(web);
                    tab.surface.slot.set_occupied(true);
                    pipe.reply(Some(id), Ok(Value::Bool(true)));
                }
                Err(e) => pipe.reply(Some(id), Err(e.to_string())),
            }
            changed = true;
        }
        #[cfg(target_os = "linux")]
        {
            for doc in self.documents.values_mut() {
                doc.surface.resize()?;
            }
            for tab in self.instances.values_mut() {
                tab.surface.resize()?;
            }
        }
        for key in failed {
            self.close_window(&key);
            changed = true;
        }
        if pending {
            tx.wake_after(Duration::from_millis(16));
        }
        Ok(changed)
    }

    fn poll(s: &mut Self, _: f64, tx: &mut Tx) -> bool {
        #[cfg(target_os = "linux")]
        {
            // Refresh consent eligibility before GTK dispatches a permission
            // request or a response for a window that has just been hidden.
            if let Some(doc) = s.documents.values_mut().find(|doc| {
                doc.window
                    .as_ref()
                    .is_some_and(|window| Some(window.key()) == tx.window_key())
            }) {
                doc.on_screen = tx.window_visible();
            }
            for (id, tab) in &s.instances {
                let (owner, shown) = if tab.detached {
                    (id.as_str(), tab.visible)
                } else {
                    (MAIN, s.active.as_ref().is_some_and(|(key, _, _)| key == id))
                };
                tab.microphone
                    .visible(shown && s.documents.get(owner).is_some_and(|doc| doc.on_screen));
            }
            for _ in 0..64 {
                if !gtk::events_pending() {
                    break;
                }
                gtk::main_iteration_do(false);
            }
            tx.wake_after(Duration::from_millis(16));
        }
        if s.closing {
            return false;
        }
        if let Some((id, options)) = tx
            .window_key()
            .and_then(|key| s.document_key(key))
            .and_then(|key| s.documents.get_mut(key))
            .and_then(|doc| doc.picker.take())
        {
            desktop::choose(tx, s.pipe(), Some(id), &options);
        }
        if let Some(deadline) = s.deadline {
            if Instant::now() >= deadline || s.splash.error.is_some() {
                eprintln!("[smoke] timed out or startup failed");
                tx.request_quit();
                return false;
            }
            tx.wake_after(Duration::from_millis(100));
        }
        #[cfg(not(target_os = "macos"))]
        s.present_returning(tx);
        match s.mount(tx) {
            Ok(changed) => changed,
            Err(error) => {
                s.fail(&format!("Cannot open the Launcher interface. {error}"));
                true
            }
        }
    }
}

fn valid_tab(id: &str) -> bool {
    id.strip_prefix("instance-tab-")
        .and_then(|s| s.parse::<u64>().ok())
        .is_some_and(|n| n > 0)
}

// Keep AppKit's draggable title bar and traffic lights outside the webviews.
// Rune otherwise extends content under the controls on macOS.
const WINDOW_CHROME: rune::Chrome = rune::Chrome {
    full_size_content: false,
    ..rune::Chrome::DEFAULT
};

fn main() {
    if std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "--launcher-service")
    {
        // Require the host's private start frame before using any devices,
        // probing Docker or scheduling CLI maintenance.
        if service::run_service().is_err() {
            eprintln!("Could not initialize the Launcher service.");
            std::process::exit(1);
        }
        return;
    }
    // Rune probes the replacement AppImage without a display. Reading the
    // version must never start the worker, load a profile or maintain the CLI.
    #[cfg(unix)]
    if std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "--version")
    {
        println!("{} {APP_VERSION} (stable)", env!("CARGO_PKG_NAME"));
        return;
    }
    #[cfg(target_os = "linux")]
    desktop::init_linux();
    #[cfg(target_os = "macos")]
    rune::prewarm_gpu();
    // The default fast exit skips destructors and never returns from run().
    // Drop the scratch profile and propagate test failures after shutdown.
    rune::orderly_exit();
    rune::set_app_id(APP_ID);
    let smoke = std::env::args_os().any(|a| a == "--smoke-test");
    let passed = Arc::new(AtomicBool::new(false));
    let status = passed.clone();
    let spec = AppSpec {
        min_size: Some((800.0, 600.0)),
        poll: Some(State::poll),
        setup: Some(view::setup),
        ..AppSpec::new(TITLE, (1280.0, 800.0), State::default, view::view)
    };
    let app = App::new(spec).chrome(WINDOW_CHROME);
    // Only the dashboard material may show through. Trusted forms and
    // Instance pages keep their own opaque, isolated native surfaces.
    #[cfg(target_os = "macos")]
    let app = app
        .window_options(rune::WindowOptions::default().transparent(true))
        .color_scheme(rune::ColorScheme::Dark);
    let handle = app.handle();
    let ready = handle.clone();
    app.init(move || State {
        app: Some(handle),
        smoke_pass: smoke.then_some(status),
        deadline: smoke.then(|| Instant::now() + Duration::from_secs(45)),
        ..Default::default()
    })
    .on_ready(move |window| {
        let window = window.clone();
        ready.update(move |s, _| {
            if s.worker.is_none()
                && let Err(error) = s.start(window, smoke)
            {
                s.fail(&error.to_string());
            }
        });
    })
    .on_close_request(|_, tx| {
        tx.request_quit();
        CloseResponse::Defer
    })
    .on_quit_request_with_reason(|s, reason, tx| {
        if reason == rune::QuitReason::SessionEnd {
            return rune::QuitResponse::Quit;
        }
        if s.applying_update {
            tx.cancel_quit();
            return rune::QuitResponse::Defer;
        }
        if s.project_dirty && s.splash.error.is_none() && !desktop::confirm_discard() {
            s.pipe()
                .send(json!({"type":"event", "action":"app.quitCancelled"}));
            tx.cancel_quit();
            return rune::QuitResponse::Defer;
        }
        rune::QuitResponse::Quit
    })
    .on_quit_cleanup(worker::QUIT_GRACE, |s, token, _| {
        s.closing = true;
        // Tear down WebView children while their native parents still exist.
        s.instances.clear();
        s.documents.clear();
        s.browser_context = None;
        if let Some(worker) = &s.worker {
            worker.shutdown(token);
        }
    })
    .run();
    if smoke && !passed.load(Ordering::Acquire) {
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use content::DocumentEvent;

    #[test]
    fn covered_windows_do_not_time_out_new_slots_before_reveal() {
        let mut open = PendingInstance {
            request: 1,
            data: Value::Null,
            deadline: None,
        };
        let now = Instant::now();
        assert!(!open.expired(true, now));
        assert!(!open.expired(false, now + Duration::from_secs(10)));
        assert!(!open.expired(true, now + Duration::from_secs(60)));
        assert!(open.expired(true, now + Duration::from_secs(75)));
    }

    #[test]
    fn retired_header_cannot_move_or_close_a_later_detach() {
        let mut state = State::default();
        let tab = "instance-tab-1";
        state
            .create_instance(1, &json!({"id":tab, "url":"https://example.test"}))
            .unwrap();
        state.documents.insert(
            tab.into(),
            Document {
                window: Some(WindowHandle::new("instance-tab-1:3")),
                opening: Some((3, Instant::now())),
                ..Default::default()
            },
        );

        let retired = "instance-tab-1:2";
        assert!(!state.document_event(retired, DocumentEvent::Ready));
        assert!(!state.document_event(retired, DocumentEvent::Terminated));
        assert_eq!(state.document_key("instance-tab-1:3"), Some(tab));
        assert!(!state.instances[tab].detached);
        assert_eq!(state.documents[tab].opening.unwrap().0, 3);
    }

    #[test]
    fn primary_process_exit_drops_views_and_ignores_late_events() {
        let mut state = State::default();
        state.documents.insert(MAIN.into(), Document::default());
        state.documents.insert("tag-1".into(), Document::default());
        state
            .create_instance(
                1,
                &json!({"id":"instance-tab-1", "url":"https://example.test"}),
            )
            .unwrap();

        assert!(state.document_event(MAIN, DocumentEvent::Terminated));
        assert!(state.splash.error.is_some());
        assert!(state.documents.is_empty() && state.instances.is_empty());
        assert!(!state.document_event(MAIN, DocumentEvent::Ready));
    }
}
