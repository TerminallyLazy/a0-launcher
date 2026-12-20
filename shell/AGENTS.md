# Launcher page bridge and assets

## Ownership

- `preload.js` exposes named methods to the exact trusted main and detached Launcher documents. Add methods alongside their explicit Rust handlers in `src/service/dispatch.rs`. Never expose raw IPC, subprocesses, paths, keys or credentials.
- Only the main Launcher may send `dashboard.present`. Bound this snapshot to 1 KiB. It contains section state, aggregate counts, update state, modal and toolbar availability flags plus an optional enumerated Create reason. Suppress tab shortcuts while any blocking Launcher dialog is open. Preserve independent acknowledgements for sidebar and toolbar so older content retains its own controls.
- `instance_observer.js` collects bounded navigation, title, favicon and shortcut information for isolated Instance views. Never publish Launcher APIs to these views. Keep script requests private, fixed and correlated to the original tab.
- `a0_tag_overlay.*` renders bounded status, composer and result data. Keep text as text and accept only the dedicated overlay intents. The Rust service owns attachment paths, microphone lease checks and invocation state.
- `assets/` contains the app icons. Packaging includes only the required assets and generated `build-info.json`. No JavaScript service or runtime belongs here.

## Verification

Run `node --test shell/preload_remote_instance.test.js` and `npm run test:smoke`. Check native control handoff, modal blocking, tab navigation, reparenting, and same-origin session separation.

## Child DOX Index

There are no child DOX files here. See [Service contracts](../src/service/AGENTS.md) and [Native surfaces](../src/AGENTS.md).
