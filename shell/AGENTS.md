# Browser observation and application icons

## Ownership

- `instance_observer.js` is embedded in the isolated Agent Zero Instance browser. Send only bounded navigation, title, favicon and keyboard observations, and results of correlated host requests. Restore listeners after Agent Zero replaces its splash document. On macOS round only the expanded Agent Zero sidebar mask to a whole CSS pixel height. Preserve the original SVG, collapsed symbol and page zoom. A page must never obtain a Launcher API, generic IPC channel or system access.
- `assets/` holds application icons for the supported platforms. Keep the rust-finish Launcher mark consistent across PNG, ICNS and ICO. Preserve the navy tile and transparent outer corners. The dashboard wordmark and the Agent Zero page logo retain their original artwork. Packaging includes the PNG icon, generated `build-info.json` and minimal release metadata.
- A0 Tag UI, window state and input now live in `src/native/tag.rs`. The worker retains exact attachment paths, profile validation and microphone leases.

## Verification

Run `node --check shell/instance_observer.js`, `cargo test --locked` and `npm run test:smoke`. Confirm splash replacement, isolated sessions and tab reparenting.

## Child DOX Index

There are no child scopes.
