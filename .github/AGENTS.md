# AGENTS

## Purpose

This directory owns native application verification, tagged executable builds
and release content.

## Ownership

- actions/setup-desktop/action.yml installs Node 24, platform prerequisites and
  the Rune CLI from the same revision as the root Cargo project. Write fork metadata with Node built-ins. No npm dependency install is required.
- actions/package-desktop/action.yml installs checksum-pinned AppImage tools
  on Linux, builds each platform's full distribution and runs the packaged
  smoke test. Keep credentials, signing setup and uploads in the release workflow.
- actions/smoke-desktop/action.yml runs npm run test:smoke against a debug
  binary or a packaged launcher. On Windows it also verifies executable
  version fields. On macOS verify the DMG, extract the ZIP and check the
  app signature. Run the Mac debug test with the default renderer and again
  with RUNE_CPU_FIRST=only. On Linux check the packaged version without a display,
  then run the AppImage in extract-and-run mode under Xvfb.
- workflows/verify.yml builds and tests the launcher on native Linux, Windows
  and macOS runners. Main and migration branch pushes and pull requests receive a
  read-only token and no signing secrets. Run both NSIS fixtures in a dedicated
  hosted Windows step with disposable identities. Retain the separate smoke
  test of the debug binary. Cargo runs the service and native tests. The npm test command checks packaging only.
- An exact standalone `[verify-bundles]` token in the head commit message on
  pushes to `TerminallyLazy/a0-launcher` branch `codex/migrate-to-rune` also
  runs all six release targets in verify.yml. Match build.yml's matrix. Use the
  checkout's package version, ad hoc macOS signatures and unsigned Windows and
  Linux packages. Verify the installed Rust service under disposable Windows identities
  on both CPUs. Exercise AppImage replacement and rollback using only temporary
  copies. Limit the opt-in Docker fixture to a hosted Linux x64 fork job.
  Run the Rust release-profile integration test separately from AppImage UI
  smoke. Only the test executable contains the Docker fixture.
  Exercise two disposable accounts through the native credential store on all six
  verification runners. Use an isolated D-Bus session and ephemeral keyring on Linux.
  Run the Mac ZIP staging test after packaging. Its baseline must be a temporary copy.
  Never upload files, create tags or publish from verification.
- workflows/build.yml owns the six-platform release matrix and final upload.
- workflows/bundle-content.yml produces content.json as a reusable workflow,
  a standalone release task or a manual artifact.

## Local contracts

Only a v* tag push or explicit release dispatch starts executable publishing.
Resolve the tag to an existing commit on main. Check out that exact commit in
all jobs, confirm it again before publishing and always target the current
GitHub repository. A branch push must never publish a release.

Keep a short public version such as v1.11 with semver 1.11.0 for platform
metadata. Set A0_LAUNCHER_APP_VERSION and A0_LAUNCHER_RELEASE_TAG without
changing the checkout. Build fresh macOS DMG and updater ZIP, Windows NSIS EXE
and Linux AppImage files for x64 and arm64. Keep the four legacy update indexes.
Retain the Rune bundle receipts in CI. Verify artifact transfers, versions and
hashes before publishing the canonical names from packaging/AGENTS.md.

Keep build jobs read-only. Mac releases use the manual ad hoc path only when all five signing inputs are absent. Otherwise require a full identity and notary configuration. Verify the extracted ZIP and mounted DMG before upload. Restrict signing secrets to the macOS keychain setup
step. Supply platform tools with pinned versions and verified digests. Keep
shell commands free of interpolated user input and generated secrets.

The content job uses packaging/scripts/showcase.js from the same commit.
Include only the six allowlisted PNGs and slides.json under assets/setup-showcase.
Use structured UTF-8 and base64 entries, the matching release_tag and file_count.
Reject symlinks and honor the limits in src/service/releases/content.rs and
src/showcase.rs. Validate each release tag against the canonical public version
of its checked-out package and confirm the commit belongs to main. Pass the
result to the release job for one upload with the desktop artifacts. GitHub suppresses
automatic release events created with the workflow token. Keep the explicit
reusable workflow call. A standalone manual dispatch with a tag refreshes
content on that release. Before a standalone upload, recheck the tag's commit,
its ancestry on main and the archive's release_tag. An empty tag only uploads
a workflow artifact.

When version or release contracts change, update the root and affected
packaging documentation. Verify actual release artifacts after moving tags.

## Verification

    actionlint .github/workflows/*.yml
    node --test packaging/scripts/*.test.js
    git diff --check

Inspect changes to the composite actions as well. Distinguish local validation
from completed GitHub Actions runs, signed builds and installer acceptance.

## Child DOX Index

No child AGENTS.md files exist in this scope.
