# AGENTS

## Purpose

`scripts/` owns small developer and build helper scripts.

Scripts should be deterministic, easy to run from Linux, and conservative about side effects.

## Ownership

This scope owns:

- `write-build-info.js`: writes `shell/build-info.json` so the shell knows which GitHub repository to use for launcher content and updates in a packaged build.
- `bootstrap-macos.sh` checks macOS prerequisites, reuses a portable Node 24 distribution only when its architecture matches the host and installs a missing pinned Rune CLI locally for packaging. Verify the downloaded runtime with the same checks before running npm. Keep download digests aligned with the CI version.
- `smoke.js` runs the real application against a synthetic loopback Instance. `smoke-view.js` drives only trusted test documents. The parent server must remain confined to 127.0.0.1 on an ephemeral port. Verify the Rune dashboard handshake, navigation, menu dismissal and modal guards. Check that Home restores the sidebar, active tabs get the full width, and detached views never receive the rail API. Check viewport sizes and the private reply path in both windows. The signed-in page replaces its splash in place, as Agent Zero does. Check that the final document’s favicon reaches the tab. Verify a single synthetic login, same-origin cookie isolation and the complete sequence of page probes independently of the host exit code. Never enable Docker, CLI installation or real profiles in this mode.
- `smoke-docker.js` is a separate hosted Linux x64 integration check for an opt-in verification run on the fork. Use the packaged interpreter and Docker code against a local synthetic fixture. Verify the runner and repository before any daemon access, clean up only owned resources, and never start CLI maintenance.

## Local Contracts

- `write-build-info.js` must not block local development if it cannot write build metadata; it should warn and let runtime fallbacks work.
- Repository resolution order for build info is environment first, then Git remote, then canonical default.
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
