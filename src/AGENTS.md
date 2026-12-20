# Rune desktop host

## Ownership

- `main.rs` owns Rune app state, lifecycle, shared windows, native slots, focus and cleanup. `view.rs` lays out the native startup screen, update actions and webview slots.
- `content.rs` serves static Launcher and A0 Tag assets and binds the restricted Launcher API to the intended document. `instance.rs` handles the separate Instance browsing surface.
- `worker.rs` locates packaged assets, launches the private Node service and owns bounded JSON-lines input, output and shutdown.
- `desktop.rs` owns native pickers, update confirmation, global shortcuts and Linux GTK initialization.
- `paths.rs`, `credentials.rs` and `permissions.rs` own profile resolution, OS credential operations and macOS consent. `updater.rs` checks staged files and delegates installation to Rune or the platform installer.

## Contracts

Use the Rune revision in `.rune-pin.json` for both the framework and CLI. Preserve the matching Rust toolchain, lockfile and release version. Read the pinned Rune and Wry source before changing window integration.

Keep all webviews on the UI thread. Create a browser only after its Rune slot is in a window. Drop it before its native parent. On macOS attach WKWebView to the slot. On Windows use the dedicated child HWND as the WebView2 parent so controller bounds follow WM_SIZE. On Linux run GTK on X11 or XWayland and use the same XID on the GTK display. Never reinterpret an XCB pointer as an Xlib display. Apply the slot size to GTK on mount and resize, including when moving an Instance. Keep the Linux X11 overrides local to the host and restore desktop session preferences for its worker.

Give every Instance its own isolated browser session. Restrict navigation, redirects, cookies and page operations to the authorized origin. A webview may report only bounded browser observations or the correlated result of a known host request. Do not install the Launcher bridge or the content protocol on an Instance. Do not weaken TLS or silently grant camera and microphone access.

Bind trusted calls to the exact Launcher document, window and private token. Rebuild the envelope in Rust. The worker checks named intents again. A0 Tag accepts its dedicated navigation intents only. A web page cannot select a native operation, project root, executable or credential ID. Keep passwords and raw data out of diagnostics.

Hold the original Instance while the detached header opens. Move the existing slot only after readiness. Return failed opens to the original window, cancel outstanding pickers on close and avoid stale header events after reattachment. Close the owning lease on tab or detached-window destruction, including a browser or renderer process exit. Home selection, hiding for a modal, reload and reparenting preserve it.

Use Rune orderly exit so temporary content is dropped and smoke results reach the caller. Confirm user-initiated quit with unsaved Docker project edits, allow OS session end and prevent reload of a live trusted document. Drop browser children before their parents in quit cleanup.

Run blocking OS services outside the UI thread. On exit, give the worker time to stop gateway children before terminating it. A malformed or oversized worker frame must close the service channel. Use a temporary profile and the bundled interface in smoke mode.

## Verification

```bash
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
npm run test:smoke
```

Exercise packaging on a native runner when changing resource layout or OS integration. Keep synthetic checks distinct from signed upgrade, OS consent and live Docker acceptance.

## Child DOX Index

There are no child `AGENTS.md` files in this scope.
