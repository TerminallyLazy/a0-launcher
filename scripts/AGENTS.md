# AGENTS

## Purpose

`scripts/` owns small developer and build helper scripts.

Scripts should be deterministic, easy to run from Linux, and conservative about side effects.

## Ownership

This scope owns:

- `write-build-info.js`: writes `shell/build-info.json` so the shell knows which GitHub repository to use for launcher content and updates in a packaged build.
- `bootstrap-macos.sh` checks macOS prerequisites, reuses a build-time Node 24+ and npm only when the architecture matches the host and installs a missing pinned Rune CLI locally for packaging. Verify the downloaded toolchain before running npm. Keep it out of released apps. Keep download digests aligned with the CI version.
- `smoke.js` runs the real application against a synthetic loopback Instance. `smoke-view.js` drives only trusted test documents. Exercise the native rail and Instances toolbar, the HTML fallback handoff, section sizing, disabled actions and dialog isolation before opening tabs. The parent server must remain confined to 127.0.0.1 on an ephemeral port. Verify the Rune dashboard handshake, navigation, menu dismissal and modal guards. Check that Home restores the sidebar, active tabs get the full width, and detached views never receive the rail API. Check viewport sizes and the private reply path in both windows. Wait for the WebView to match the native content height with and without the toolbar. The dashboard acknowledgement can arrive before the resize. The signed-in page replaces its splash in place, as Agent Zero does. Check that the final document’s favicon reaches the tab. Verify a single synthetic login, same-origin cookie isolation and the complete sequence of page probes independently of the host exit code. After the tabs close, check the local and remote card identities, search, filtering across a live refresh, recovery from an empty result and the install walkthrough. `A0_LAUNCHER_SMOKE_CAPTURE=1` briefly holds these two fixture views for window capture. Never enable Docker, CLI installation or real profiles in this mode.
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
