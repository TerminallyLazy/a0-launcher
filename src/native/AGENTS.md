# Native Launcher screens

## Ownership

Rune builds the Launcher tree directly from `State`. `mod.rs` coordinates sanitized snapshots, the private worker pipe and section navigation. `kit.rs` owns the shared text, input, selection and accessible control helpers. `layers.rs` owns confirmations, choices, progress and modal focus. No Launcher page or A0 Tag window needs a browser.

- `inventory/` draws local and remote cards and owns their management forms. Preserve the user’s search and scope during inventory refreshes. Display loading and empty states separately. Keep card identity stable across updates. Preserve name, icon, custom colour, runtime identity, endpoint, status and start or open actions. Keep each storage action distinct and explain exactly which files it affects before confirmation.
- Keep the dashboard controls inactive until a usable state or inventory snapshot supplies onboarding and Host access defaults. Offer a retry if both requests fail. A background refresh must leave the last usable snapshot interactive.
- `runtime/` handles the first-run local or remote choice, daemon selection and recovery. Persist local intent. Allow Back while initial setup is idle. Wait for Windows to cancel a pending restart continuation before returning to Welcome. Pass the displayed runtime target with the setup request. Return to Welcome when the first remote form is canceled. A completed user only sees setup on request. Do not start or install another daemon without explicit selection.
- `versions/` handles catalog grouping, install, run, creation and recovery. A successful pull may activate exactly one submitted draft. Match its operation ID, type and tag. Respect the saved storage mode. Display the exact saved folder and require confirmation for each direct mount. Keep separate workspaces by default, preserve port mappings and model defaults, and offer to update mutable channels. Never submit a draft on a completed unrelated operation.
- `progress.rs` tracks the live operation and its cancel token, download and extraction phases, time estimates, background controls and the setup guide. Keep controls reachable at 800 × 600. Login and retry after rate limits are explicit actions. The worker owns rollback and cancellation.
- `settings/` owns settings, A0 Tag preferences, project editing, quick runs, runtime diagnostics and volume safeguards. Track dirty buffers through save and external changes. Keep line edits and replacements undoable. Scope Unicode search to the current file or an explicit selection. Invalidate a frozen range on unrelated edits and file switches. Keep line numbers, indentation, case, word and regex controls available. Constrain replacement and save to the worker’s file size limit. Installer handoff must recheck dirty state and prevent further edits. Show versioned reinstall controls only where the worker and build support them.
- `tabs.rs` owns the attached strip and detached headers. Keep one browser per Instance and wait for host ownership before finishing a transfer. Keep drag targets stationary and preserve input capture until release. Hide the browser during drag and modal presentation. Cancel on capture loss or an attached-order change. Reorder only attached IDs. Restore bounds on completion and cancellation. Place the name toggle directly after the tabs or their overflow controls. In a detached window it follows the title or collapsed badge. Keep Host access, reload and keyboard selection accessible at the minimum window sizes.
- `access/` owns per-tab Host access. Read, write and code execution form a dependency chain. Browser and Computer Use are independent permissions. A remote Instance requires a separate explicit opt-in. A folder default or name-only edit cannot grant permissions. Preserve the user’s browser and profile. Show targeted OS setup only when the worker requests it for that open tab.
- `tag/` renders the native palette, profiles, attachments, microphone status and result. Keep the header draggable. Send bounded intents only for a live owning surface. Attachment paths and gateway state stay with the worker. Show model output as plain text.
- `sync.rs` applies sanitized metadata deltas without starting Docker or fetching registries. Guard against late stale replies. Prefer live local state with cached catalog data on launch. Check catalog freshness against launch time and request one background refresh when stale. Explicit refresh remains forced. Never copy private login fields, tokens or raw gateway credentials into the dashboard.

## Input and isolation

An input retains its editor while mounted. Lock inventory forms, Host access and local Instance creation against edits and dismissal while saving. Wait for the final reply, including remote credentials, grants and model defaults. Leave download cancellation and recovery available. On failure let the user correct the draft or cancel. Drop temporary credentials and secret editor state when dismissing a form. A login paused after migration or an origin change stays blank until an explicit replacement. Preserve password whitespace. Scope the certificate exception to credential-free health checks. Opening and automatic sign-in use normal trust checks. Bind Save and sign in to the original attached login tab and its navigation generation. Keep ordinary menu Save independent of tab navigation.

Keep window ownership and request IDs on the native and service sides. Never send a detached action as a main window request. Recheck operation, Instance and project identity before accepting late responses. Keep destructive confirmations bound to the intended target. Do not let a covered page receive keys, pointer events or native media requests.

Show Check for updates when the release feed has no stable build. Reserve Retry update check for failures.

## Verification

Run `cargo test --locked` for native and service checks. The headless UI cases in `tests/native/` exercise Rune frames and accessibility information. Run `npm run test:smoke` for window ownership, loading, private IPC, separate browser sessions and installation walkthrough rendering. Review real captures for layout changes and verify the compact 800 × 600 window. Keep live Docker, OS prompts and actual credential-store tests separate from synthetic results.

## Child DOX Index

There are no child scopes.
