# Rune desktop host

## Ownership

- `main.rs` owns Rune app state, lifecycle, shared windows, native slots, focus and cleanup. `view.rs` lays out the native startup screen, update actions and webview slots.
- `content.rs` serves static Launcher and A0 Tag assets and binds the restricted Launcher API to the intended document. `instance.rs` handles the separate Instance browsing surface.
- `dashboard.rs` draws native navigation, aggregate health, refresh, update, resources and the Instances toolbar. Load the shared `app/assets/a0-fullDark.svg` once via Rune’s `ImageCache::svg` in `view.rs`. Preserve its 4:1 proportions at compact and full widths. Keep the app icon for startup. Enable the Mac glass material only for the rail. Keep the standard macOS title bar and window backing opaque, including when Rune requests a transparent surface for the rail. Respect Reduce Transparency and Increase Contrast with an opaque fallback. Keep forms and Instance views opaque. Accept only a token-checked main-document snapshot up to 1 KiB. Dispatch fixed UI actions into that document, recheck modal and update state there and keep disabled controls inert. The native rail yields its width while an Instance is active. The toolbar appears only after the main document confirms its dialog handlers are bound. It releases its height on every other section or live Instance.
- `worker.rs` locates packaged assets, launches the same executable in private Rust service mode and owns bounded JSON-lines input, output and shutdown. The native quit timeout must exceed the Rust service rollback window, including Docker’s ten-second stop and WSL teardown.
- `desktop.rs` owns native pickers, update confirmation, global shortcuts and Linux GTK initialization. `linux_microphone.rs` gates WebKitGTK audio requests. `open_path.rs` checks the operating system accepted a folder or installer handoff.
- `paths.rs`, `credentials.rs` and `permissions.rs` own profile resolution, OS credential operations and macOS consent. `updater.rs` checks staged files and delegates installation to Rune or the platform installer.

## Contracts

Use the Rune revision in `.rune-pin.json` for both the framework and CLI. Preserve the matching Rust toolchain, lockfile and release version. Read the pinned Rune and Wry source before changing window integration.

On Windows, check for WebView2 before starting the profile service. Keep all webviews on the UI thread. Create a browser only after its Rune slot is in a window. Drop it before its native parent. On macOS attach WKWebView to the slot. Keep standard AppKit title bars on both the main and detached windows so window controls and drag gestures stay outside the tab strip. The main window needs a transparent Rune surface for native sidebar glass. Restore an opaque AppKit title bar and dark window backing at startup, then verify the top edge of both GPU and CPU window captures. A0 Tag keeps its borderless window. On Windows use the dedicated child HWND as the WebView2 parent so controller bounds follow WM_SIZE. On Linux run GTK on X11 or XWayland and use the same XID on the GTK display. Never reinterpret an XCB pointer as an Xlib display. Apply the slot size to GTK on mount and resize, including when moving an Instance. Keep the Linux X11 overrides local to the host and restore desktop session preferences for its worker, external file manager and update relaunch. Strip AppImage-specific variables only when running from the corresponding AppDir.

Rune suspends presentation when a window is fully covered or minimized. Bound the wait for a new slot only while the main window is visible. Keep a hidden detached parent through reattachment. The pinned Mac CPU painter does not deliver after-presented callbacks. On macOS poll for slot attachment and require the live Instance and Launcher webviews to share the same non-null AppKit window before releasing the old parent. Windows and Linux wait for the main window to present the returning slot. Retry discarded frames from a later visible poll.

Give every Instance its own isolated browser session. Restrict navigation, redirects, cookies and page operations to the authorized origin. A webview may report only bounded browser observations or the correlated result of a known host request. Do not install the Launcher bridge or the content protocol on an Instance. Do not weaken TLS or silently grant camera and microphone access. Keep shortcut hints limited to a bounded position count and recheck the target in the worker.

WebKitGTK supplies no requesting frame origin with its media permission request. Offer an audio-only prompt on a visible same-origin HTTPS or loopback Instance. Identify the site and explain that the permission can cover the whole tab, including embedded content, until the tab closes. Deny camera, display and mixed captures. Dismiss pending prompts on navigation, tab or window hiding, timeout and destruction. Refresh eligibility before dispatching GTK events. Leave microphone prompts disabled in smoke mode.

Bind trusted calls to the exact Launcher document, window and private token. Rebuild the envelope in Rust. The worker checks named intents again. A0 Tag accepts its dedicated navigation intents only. A web page cannot select a native operation, project root, executable or credential ID. Keep passwords and raw data out of diagnostics.

Watch both trusted and Instance webview processes. Resolve document events against the full Rune window key to ignore stale callbacks after reattachment. Termination of the main dashboard must stop the worker, release shortcuts and leave an actionable error. An established detached header or A0 Tag window ends through the same path as a native close. A failed pending header must leave its Instance attached.

Hold the original Instance while the detached header opens. Move the existing slot only after readiness. Return failed opens to the original window, cancel outstanding pickers on close and avoid stale header events after reattachment. Close the owning lease on tab or detached-window destruction, including a browser or renderer process exit. Home selection, hiding for a modal, reload and reparenting preserve it.

Use Rune orderly exit so temporary content is dropped and smoke results reach the caller. Confirm user-initiated quit with unsaved Docker project edits, allow OS session end and prevent reload of a live trusted document. Drop browser children before their parents in quit cleanup.

Require absolute Unicode paths for the profile, worker resources, temporary storage and executable. Reject unrepresentable chooser results before JSON encoding. Pass selected installer and folder paths directly to the OS and check acceptance before reporting success.

Guard the final update transaction against ordinary quit, return to an interactive state on handoff failure and notify the worker if a project prompt cancels quit. Determine NSIS architecture from the native machine. Validate the exact staged path, including at most one private Linux retry directory, plus release size and digest. Probe an AppImage with Rune before swapping. Honor extract-and-run mode on restart and restore the old file when launching fails.

Run blocking OS services outside the UI thread. On exit, give the worker time to stop gateway children before terminating it. A malformed or oversized worker frame must close the service channel. Use a temporary profile and the bundled interface in smoke mode.

## Verification

```bash
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
npm run test:smoke
```

Exercise packaging on a native runner when changing resource layout or OS integration. Keep synthetic checks distinct from signed upgrade, OS consent and live Docker acceptance. The Linux package job explicitly runs the ignored `updater::platform::packaged_appimage_upgrade` test on disposable copies of the freshly built artifact.

## Child DOX Index

- [service/AGENTS.md](service/AGENTS.md) owns the Rust service and Docker integration.
