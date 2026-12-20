# AGENTS

## Purpose

`scripts/` owns small developer and build helper scripts.

Scripts should be deterministic, easy to run from Linux, and conservative about side effects.

## Ownership

This scope owns:

- `write-build-info.js`: writes `shell/build-info.json` so the shell knows which GitHub repository to use for launcher content and updates in a packaged build.
- `bootstrap-macos.sh dev` runs Cargo directly. The smoke and build modes may fetch Node.js 24 and npm for the host architecture. Only packaging needs the pinned Rune CLI. Use Node built-ins without an npm dependency install. Verify the downloaded toolchain before running npm. Keep it out of released apps. Keep download digests aligned with the CI version.
- `smoke.js` owns the unauthenticated and signed-in synthetic Instances on an ephemeral loopback port. The host driver in `src/native/smoke.rs` uses the real Rune dashboard, worker transport and tab windows. Check the native engine and a single Launcher version suffix in page requests, browser session probes and `navigator.userAgent`. Keep exactly one test login, the splash-replacement favicon, expanded and collapsed wordmark sizing, window authorization, session-probe order and API isolation checks. On failure, report only synthetic login, page and session counts. Never enable real profiles, Docker, CLI maintenance or release downloads here. `A0_LAUNCHER_SMOKE_CAPTURE=1` briefly holds the six-card dashboard and the installation guide so the host can capture both windows.
- `smoke-docker.js` is a separate hosted Linux x64 integration check for an opt-in verification run on the fork. Use the runner’s build-time Node to prepare a local synthetic fixture, then exercise the release-profile Rust service in the ignored hosted_engine test. The AppImage UI smoke runs separately. Verify the runner and repository before any daemon access, clean up only owned resources, and never start CLI maintenance.

## Local Contracts

- `write-build-info.js` must not block local development if it cannot write build metadata; it should warn and let runtime fallbacks work.
- Use the shared `resolvePublisher` for the metadata writer and packager. Resolve environment, Git remote, then the package default. Fail packaging when the embedded source differs from the selected publisher.
- Keep generated `shell/build-info.json` small and non-secret.
- Shell scripts should use portable POSIX/Bash patterns where practical and should not assume Windows paths.
- Do not make helper scripts mutate Git history, tags, or remotes unless the script is explicitly for release automation and documented as such.

## Work Guidance

- Prefer Node standard-library helpers for JSON and path handling.
- Keep script output concise and useful in CI logs.
- When adding a new script, add or update the corresponding package script in `package.json` only if it is a supported developer workflow.

## Verification

After script changes, run:

```bash
node --check scripts/write-build-info.js
npm run test:smoke
git diff --check
```

For shell script edits, also run `bash -n` on the edited file.

## Child DOX Index

No child `AGENTS.md` files exist in this scope.
