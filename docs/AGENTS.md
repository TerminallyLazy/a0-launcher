# AGENTS

## Purpose

`docs/` owns supplemental user-facing documentation for running, integrating, and troubleshooting the launcher.

These docs explain the product and workflows. Durable implementation contracts belong in `AGENTS.md` files.

## Ownership

This scope owns:

- `running-ui.md` covers platform prerequisites, local development, the isolated smoke test, packaging, Mac signature verification and Linux diagnostics. Keep Rune CLI installation and keyboard shortcuts here so the README can stay focused on migration status and first launch.
- `res/launcher-benchmarks.png` and `res/launcher-benchmarks-mobile.png` show the same release measurements. Keep the numerical tables and test conditions in `release-todos.md`, verify both layouts, and use the actual app icons for the compared versions.
- `res/launcher-dashboard.png` is the full dashboard below the README title.
- `res/launcher-installation.png` shows the walkthrough under Working with Instances.
- `faq-integration.md` covers the Rune migration, profiles, passwords, trust, how Instance removal affects Host access and A0 Tag, updates and the relationship to Agent Zero.
- `runtime-troubleshooting.md`: user-facing runtime detection and repair notes for Docker-compatible endpoints, Docker contexts, and setup fallback paths.
- `release-todos.md`: current artifact, Windows runtime matrix, installer/updater, Instance-surface, and CLI release checks, with dated verification results. Separate live backend checks from simulated window, file picker and credential responses. Keep observed verification limits explicit, especially simulated host absence and ARM64 packaging versus native execution.

## Local Contracts

- Keep public/user-facing language clear and task-oriented.
- Do not let docs drift into a second implementation contract. If a detail is needed for agents changing code, put it in the closest owning `AGENTS.md` and link or summarize publicly here only when useful.
- Keep commands Linux-friendly by default.
- Update docs when setup, release, local run, or troubleshooting workflows change.
- Match the six README download links to the public installer names and distinguish hosted signing from local Developer ID verification. Keep fork-only, no-upload package checks separate from tag-based release checks. Document synthetic login, splash replacement and browser-session isolation as fixture checks. Include the macOS CPU renderer check when describing native window tests.
- Keep README setup aligned with the Rune revision in `.rune-pin.json`, root npm scripts and CI. Verify the CLI version separately from project pins. Distinguish the Rune host, Wry webviews, same-executable Rust service and build-time Node tooling. Keep the archived JavaScript comparison suite out of active setup and verification.
- Compare published installer sizes for matching operating systems, CPUs and formats. For startup timings, record the versions, machine, profile state, measurement endpoint, sample count and any test-only launch settings in `release-todos.md`.
- Lead the README with the Cargo-only startup command. Link the optional isolated preview separately. Explain that an absolute profile override changes Launcher state only. Normal launches can maintain the system A0 CLI and use real Docker endpoints.
- Document credential re-entry and the health-only certificate option against the current UI. Distinguish a missing compatible update from a failed check. Separate fork release checks from backend and CLI sources. Keep historical Windows evidence clearly dated and scoped to its original build.
- Document the Linux microphone prompt as permission for an entire tab. Distinguish the visible page requirement for starting voice input from the lifetime of an existing grant. Describe signed macOS updates and manual handoff separately.
- Keep product terms aligned with the app: `Instances`, `Storage volumes`, and `Open UI`.

- Explain the native Launcher and the isolated Agent Zero webviews separately. Only the installation guide assets can change through a same-version bundle. Explain the optional Node.js packaging and smoke tools separately from the Cargo build and WebUI helpers.

## Work Guidance

- Prefer short sections with concrete commands and expected outcomes.
- Avoid duplicating long code or architecture descriptions that belong in root or scoped AGENTS docs.
- Refresh both screenshots from the packaged Launcher window. Use the smoke fixture for public examples, label simulated data and download progress, and exclude private information. Preserve the complete window, verify the opaque title bar and two-line Agent Zero Launcher wordmark, and optimize both PNGs losslessly.

## Verification

For docs-only changes, check relative links and command names against the checkout and run

```bash
git diff --check
```

## Child DOX Index

No child `AGENTS.md` files exist in this scope.
