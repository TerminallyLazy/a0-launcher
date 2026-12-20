# Rune desktop host

## Ownership

- `main.rs` owns Rune app state, lifecycle, shared windows, native slots, focus and cleanup. `view.rs` composes the startup screen, dashboard, tab strip, Instance browser slot and native overlays.
- `native/` owns Launcher controls and their state transitions. `instance.rs` creates one isolated Wry browser per Agent Zero Instance. `instance/windows.rs` configures the WebView2 user agent. `showcase.rs` validates the data-only installation guide.
- `dashboard.rs` draws navigation, aggregate health, refresh, update, resources and the Instances toolbar. Reuse the upstream `app/assets/a0-fullDark.svg` from Rune’s image cache. Keep its 4:1 proportions at compact and full widths. Limit native Mac glass to the rail, with a solid fallback for Reduce Transparency and Increase Contrast. Return all space to live Instances.
- `worker.rs` locates packaged assets, launches the same executable in private Rust service mode and owns bounded JSON-lines input, output and shutdown. The native quit timeout must exceed the Rust service rollback window, including Docker’s ten-second stop and WSL teardown.
- `desktop.rs` owns native pickers, update confirmation, global shortcuts and Linux GTK initialization. `linux_microphone.rs` gates WebKitGTK audio requests. `open_path.rs` checks the operating system accepted a folder or installer handoff.
- `paths.rs`, `credentials.rs` and `permissions.rs` own profile resolution, OS credential operations and macOS consent. `updater.rs` checks staged files and delegates installation to Rune or the platform installer.

## Contracts

Use the Rune revision in `.rune-pin.json` for both the framework and CLI. Preserve the matching Rust toolchain, lockfile and release version. Read the pinned Rune and Wry source before changing window integration.

On Windows, check for WebView2 before starting the profile service. Keep all webviews on the UI thread. Create a browser only after its Rune slot is in a window. Drop it before its native parent. On macOS attach WKWebView to the slot. Keep standard AppKit title bars on both the main and detached windows so window controls and drag gestures stay outside the tab strip. The main window needs a transparent Rune surface for native sidebar glass. Restore an opaque AppKit title bar and dark window backing at startup, then verify the top edge of both GPU and CPU window captures. A0 Tag keeps its borderless window. On Windows use the dedicated child HWND as the WebView2 parent so controller bounds follow WM_SIZE. On Linux run GTK on X11 or XWayland and use the same XID on the GTK display. Never reinterpret an XCB pointer as an Xlib display. Apply the slot size to GTK on mount and resize, including when moving an Instance. Keep the Linux X11 overrides local to the host and restore desktop session preferences for its worker, external file manager and update relaunch. Strip AppImage-specific variables only when running from the corresponding AppDir.

Rune suspends presentation when a window is fully covered or minimized. Bound the wait for a new slot only while the main window is visible. Keep an inert slot mounted for the active tab until its first page has loaded. Report the smoke phase, visibility and pending mounts on timeout. Keep a hidden detached parent through reattachment. The pinned Mac CPU painter does not deliver after-presented callbacks. On macOS poll for slot attachment and match the live WKWebView’s actual parent window number to Rune’s main window before releasing the old parent. Windows and Linux wait for the main window to present the returning slot. Retry discarded frames from a later visible poll. Before each smoke session probe, verify that the requested Rune window owns the live WKWebView on macOS, the WebView2 slot HWND on Windows or the X11 clip and container on Linux. Keep the Linux X11 ancestry queries exclusive to smoke mode.

Give every Instance its own isolated browser session. Preserve the platform browser identity and append the Launcher name and public version exactly once before navigating. A custom Mac webview configuration must set a fresh nonpersistent data store per tab because Wry reuses the supplied store. Restrict navigation, redirects, cookies and page operations to the authorized origin. A webview may report only bounded browser observations or the correlated result of a known host request. Do not install a Launcher bridge or content protocol on an Instance. Do not weaken TLS or silently grant camera and microphone access. Keep shortcut hints limited to a bounded position count and recheck the target in the worker.

WebKitGTK supplies no requesting frame origin with its media permission request. Offer an audio-only prompt on a visible same-origin HTTPS or loopback Instance. Identify the site and explain that the permission can cover the whole tab, including embedded content, until the tab closes. Deny camera, display and mixed captures. Dismiss pending prompts on navigation, tab or window hiding, timeout and destruction. Refresh eligibility before dispatching GTK events. Leave microphone prompts disabled in smoke mode.

Bind native actions to their owner and request ID. Recheck access in the worker. A0 Tag accepts only its dedicated validated intents. An Instance page cannot select a native operation, project root, executable or credential ID. Keep passwords and raw data out of diagnostics. The opt-in credential test uses unique service and account names and requires a disposable hosted runner. Never point it at user credentials.

Watch Instance webview processes. Resolve window events against the full Rune window key to ignore stale callbacks after reattachment. A worker exit must release shortcuts and leave an actionable error. A failed pending header must leave its Instance attached.

Hold the original Instance while the detached header opens. Move the existing slot only after readiness. Return failed opens to the original window, cancel outstanding pickers on close and avoid stale header events after reattachment. Close the owning lease on tab or detached-window destruction, including a browser or renderer process exit. Home selection, hiding for a modal, reload and reparenting preserve it.

Use Rune orderly exit so temporary content is dropped and smoke results reach the caller. Confirm user-initiated quit with unsaved Docker project edits, allow OS session end and prevent reload of a live trusted document. Drop browser children before their parents in quit cleanup.

Require absolute Unicode paths for the profile, worker resources, temporary storage and executable. Reject unrepresentable chooser results before JSON encoding. Pass selected installer and folder paths directly to the OS and check acceptance before reporting success.

Guard the final update transaction against ordinary quit, return to an interactive state on handoff failure and notify the worker if a project prompt cancels quit. Determine NSIS architecture from the native machine. Validate the exact staged path, including at most one private Linux retry directory, plus release size and digest. Rehearse Mac ZIP staging only with temporary installation copies. Require notarization and a matching team before replacement. Probe an AppImage with Rune before swapping. Honor extract-and-run mode on restart and restore the old file when launching fails.

Run blocking OS services outside the UI thread. On exit, give the worker time to stop gateway children before terminating it. A malformed or oversized worker frame must close the service channel. Use a temporary profile and the bundled interface in smoke mode.

A release check with no eligible build keeps the check control available and never presents a download.

## Verification

```bash
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
npm run test:smoke
```

Exercise packaging on a native runner when changing resource layout or OS integration. Keep synthetic checks distinct from signed upgrade, OS consent and live Docker acceptance. The Linux package job explicitly runs the ignored `updater::platform::packaged_appimage_upgrade` test on disposable copies of the freshly built artifact.

## Child DOX Index

- [native/AGENTS.md](native/AGENTS.md) covers Rune controls, state and native workflows.
- [service/AGENTS.md](service/AGENTS.md) covers the Rust service and Docker integration.
