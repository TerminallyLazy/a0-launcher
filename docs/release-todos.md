# Release checks

This checklist covers [v1.12](https://github.com/TerminallyLazy/a0-launcher/releases/tag/v1.12) of `TerminallyLazy/a0-launcher`. The public macOS builds are ad hoc signed. The local Developer ID check below used a separate build. The [historical Windows results](#historical-windows-verification-on-2026-10-13) apply to the earlier Electron build.

## Native desktop verification

The [hosted run at `7f0c1d3`](https://github.com/TerminallyLazy/a0-launcher/actions/runs/50662059273) passed all ten jobs on 2026-12-20. The [verification workflow](https://github.com/TerminallyLazy/a0-launcher/actions/workflows/verify.yml) checks three development builds. Its six opt-in jobs also exercised the packaged interface and the native credential store with two disposable accounts on each platform and CPU.

| Platform | Packaged checks on x64 and ARM64 |
| --- | --- |
| macOS | Verified the disk image, launched the app from the ZIP and checked the updater's handling of ad hoc builds. |
| Windows | Installed, launched, reinstalled and removed an isolated copy. |
| Linux | Exercised AppImage replacement and rollback. The x64 job also ran the Rust service against a disposable Docker container. |

The hosted window tests use synthetic login pages to check session isolation, detaching and reattaching. The README images use sample data. Fresh captures of the signed Mac build confirmed the opaque title bar and original wordmark.

### Local Apple Silicon checks

A local Developer ID build at `1379d4f` used [Agent Zero 2.16](https://github.com/agent0ai/agent-zero/commit/2b0b3a416d80638379dc575798a4174ab4d3e1d9) in a disposable Linux VM with no host mounts. The app, update ZIP contents and disk image passed signature checks. Rune refused a different signing team and an unnotarized update from the same team. A successful notarized update remains unverified.

- **WebUI** — Manual login and chat used the real backend and a local model. A reply arrived in a detached window and survived reattachment and reload. Reopening a closed tab required login again.
- **Workspace** — The packaged service created an Instance from the official ARM64 image. Stopping it preserved its settings. Removing it cleared the matching Host access entry and kept the named volume. Recreating it recovered a marker file. Backup and Restore used simulated file pickers and a separate destination volume. All 55 restored files matched the archive by SHA-256.
- **v1.12 candidate** — At `d697034`, a second restore matched all 57 files. A selective clone copied seven of 18 fixture files to a new volume with Host access disabled. The profile test used the Electron state writer with placeholder encrypted values and verified that the records survived edits and restart.
- **Sign-in and Host access** — Local and saved remote entries pointed to the same loopback server. With a temporary in-memory credential store and simulated window callbacks, each signed in and reconnected an A0 CLI 2.17 gateway. All five host permissions stayed off. Direct CLI requests exercised the A0 Tag response format separately. Live control of a user's desktop remains unverified.

## Source and artifacts

- Review [branch verification](../.github/workflows/verify.yml) separately from [release builds](../.github/workflows/build.yml). Pushes to `main` and `codex/migrate-to-rune` run desktop checks without publishing. To exercise all six packaged builds on the fork’s `codex/migrate-to-rune` branch, include `[verify-bundles]` as a standalone token in the head commit message. This uses the [same packaging action](../.github/actions/package-desktop/action.yml) with ad hoc macOS signatures and no upload or release credentials. A `v*` tag push or explicit release dispatch builds an existing tag on the fork's `main` history.
- Inspect the packaged tests separately. The Mac jobs open the app extracted from the update ZIP and verify the DMG. Both Windows package jobs reinstall the Launcher with an isolated test identity. The Linux package jobs check extract-and-run, the version banner, rollback after a simulated relaunch failure and a successful swap in a temporary folder. The Linux x64 job also checks Docker on a hosted runner. Inspect each result before claiming coverage.
- Confirm the tag, checkout commit, package version, Rune CLI revision and [project pin](../.rune-pin.json). Keep zero-patch public versions short. For example, `v1.12` uses `1.12` in public names and `1.12.0` in platform metadata.
- Verify the six native build receipts, architecture, licenses, checksums and sizes. Check that the bundle contains a single Launcher executable and no Node runtime, Node modules or reference service. The opt-in hosted checks use disposable credentials. On Linux they start a private Secret Service session. Run the [desktop smoke test](running-ui.md#test-without-using-your-profile) against each packaged executable. Keep the receipts with the build evidence.
- Confirm the eight platform files below, four compatibility indexes and one `content.json` from the same tag. The public release should have 13 required assets. Squirrel, NuGet, Windows x86, DEB and RPM remain outside this release path.

| Platform | Public files for each of `x64` and `arm64` |
| --- | --- |
| Windows | `a0-launcher-<version>-windows-<arch>.exe` |
| macOS | `a0-launcher-<version>-macos-<arch>.dmg` and `a0-launcher-<version>-macos-<arch>-update.zip` |
| Linux | `a0-launcher-<version>-linux-<arch>.AppImage` |

Check the URLs, sizes and SHA-512 values in `metadata-latest-windows.yml`, `metadata-latest-mac.yml`, `metadata-latest-linux.yml` and `metadata-latest-linux-arm64.yml` for older clients. Rune builds use the GitHub asset SHA-256 digests. After publication, set `RELEASE_TAG` to the published tag and read back the fork's assets.

```bash
gh release view "${RELEASE_TAG:?Set RELEASE_TAG first}" --repo TerminallyLazy/a0-launcher \
  --json tagName,assets --jq '{tagName, assets: [.assets[] | {name, size, digest}]}'
```

## Content and updates

Use disposable OS accounts and test releases in a controlled repository. A separate Launcher profile alone still shares system services.

- Confirm the build metadata selects the intended fork. Development uses local guide assets. Packaged startup ignores local overrides. Verify that the release guide contains only the six PNGs and manifest for the installed tag. Confirm that a legacy HTML bundle falls back to bundled images and that the installed resource directory contains no executable scripts or Node runtime. Test same-tag refresh, offline cache reuse and bundled fallback, including with old `dev-local` metadata present.
- Verify **Continue**, **Download**, cancellation and the native confirmation dialog. Check that missing or incorrect digests block installation. Confirm an accepted update stops active gateways, attempts CLI maintenance and still proceeds on a CLI update failure.
- On macOS, record ad hoc signing, Developer ID validation and notarization separately. Verify a replaceable signed app accepts a matching-team update ZIP and rejects a mismatched signature. Test manual DMG installation for an ad hoc build. The packaged rehearsal rejects ad hoc, unnotarized and mismatched-team ZIPs. A notarized matching-team candidate must replace a temporary installation. Only a complete Developer ID and notarization configuration can publish signed Mac builds. A release without signing credentials uses the manual installation path.
- On Linux, test GTK and WebKitGTK under X11 and XWayland. Run the mounted AppImage as well as extracted `AppRun`. Verify replacement and restart for a writable, eligible AppImage and manual handoff for an extracted build.
- On Windows, test the interactive NSIS installer on each native CPU with WebView2. Confirm version fields, direct launch, shortcuts, shutdown of the installed app and service, and installer handoff from an update.
- Reinstall, upgrade through an actual legacy uninstaller and uninstall under a disposable Windows profile. Verify upgrades preserve both profile names. Ordinary uninstall removes `%APPDATA%\a0-launcher` and the product-named folder only when the latter contains `docker_manager/state.json`. Test interrupted installation and conflicting profiles. Keep both copies if restoration from `a0-launcher-installer-backup` or `Agent Zero Launcher-installer-backup` fails.

## Instances, credentials and CLI

- Verify local and remote first-run paths, Version discovery, image download progress, retained Instances, Storage volumes, refresh and workspace retention. Use disposable fixtures for deletion checks.
- Open a local and a remote Instance. Reopen to focus the existing tab, reload, reorder, detach, reattach and close. Check the page stays live while moving and that closing its window ends Host access without stopping the Instance.
- Confirm legacy encrypted records survive unrelated edits. Test **Re-enter credentials**, **Configure → Re-enter**, removal, unavailable system storage and a changed remote origin. Confirm manual login never prompts to capture a password.
- Exercise trusted HTTPS, an opted-in unknown issuer for health only, wrong-host and expired certificates. Confirm the webview and authenticated connections still enforce certificate trust.
- On Linux, try a microphone-only request from a visible trusted page. Check denial, timeout, dismissal on hiding, and closure of the private tab after approval. Verify camera and mixed requests are refused. Confirm native voice prompts separately on macOS and Windows.
- Verify normal startup CLI maintenance and the transition from **Install A0 CLI** to **Open A0 CLI**. Check working-folder selection and cancellation for local and saved remote targets. Test gateway disconnect, A0 Tag and platform permissions with authorized fixtures.

## Windows runtime matrix

Use separate Launcher state and a real independent Ubuntu WSL2 Engine. Stopping Docker Desktop leaves it installed. If the test harness masks Desktop installation discovery, record that limitation and retain real WSL setup, Docker API calls, native messaging and rendering.

| Host state | Expected result |
| --- | --- |
| Docker Desktop running with two named-pipe aliases | Show one runtime for the shared daemon ID. |
| Desktop installed but stopped with only Docker's private WSL distro | Offer Start Docker Desktop. Keep the private distro out of independent setup. |
| Desktop absent and WSL unavailable | Offer local Setup with approval and restart guidance. Keep remote Instances available. |
| Desktop absent and WSL2 has no ordinary distro | Install Ubuntu, prepare its independent Engine and remember the endpoint. |
| Desktop absent and an ordinary WSL2 distro has no Engine | Install the Engine there. Distinguish a Desktop-integrated client from an independent Engine. |
| Independent WSL Engine running with Desktop stopped | Reuse WSL and offer Desktop as a separate stopped choice. |
| Desktop and independent WSL Engine both reachable | Group aliases by daemon ID and offer two distinct runtimes. |
| Preferred runtime unavailable | Use a reachable fallback and return to the saved preference when it recovers. |
| No reachable runtime | Keep Versions and remote setup usable. Gate only local execution. |

Check WSL host-directory mounts, container start, restart and stop, Launcher restart, bridge cleanup and first-run completion. Completed users should see Runtime Setup recovery if a runtime later stops.

## Historical Windows verification on 2026-10-13

These observations predate the Rune migration. Repeat the checks above on the native build before claiming equivalent Windows coverage.

Host: Windows 10 x64 build 19045, WSL 2.2.4. Docker Desktop was retained. All Launcher test profiles and host-folder fixtures were separate from the user's saved settings.

| Check | Observed result |
| --- | --- |
| Installed, stopped Desktop with only its private WSL distro | Correct Start Docker Desktop action; private distro excluded from independent Engine setup. |
| No-Desktop setup path | Passed with only Desktop installation discovery masked. A real Ubuntu 24.04 WSL2 distro was imported and Docker Engine installed; this was not a physical Desktop uninstall. |
| Catalog without a reachable runtime | 44 Versions remained available alongside local/remote first-run choices. |
| WSL container lifecycle and host storage | Advanced nginx fixture passed start, restart, stop, and start again. A Windows host folder containing spaces mounted at `/a0/usr`; a file was read successfully from the container. |
| Two independent Engines | Desktop and Ubuntu exposed different daemon IDs. Desktop's two named-pipe aliases shared one ID. |
| First-run runtime picker with `DOCKER_HOST` pointing to WSL | Passed after fixing inherited Dockerode transport defaults. The UI showed exactly two choices for two Engines; Desktop aliases stayed grouped. |
| Preference fallback and recovery | Stopping Ubuntu's Engine selected Desktop without changing the saved WSL preference; restoring Ubuntu returned to that preference. |
| Cold WSL reuse without Windows Docker CLI | Passed after terminating Ubuntu and stopping Desktop. The detection process's PATH contained only Windows system tools; the real WSL Engine started and retained its daemon ID. |
| Full Agent Zero under WSL | The normal image installer downloaded and extracted `ready`. Instance creation with a host workspace containing spaces passed; `/api/health` reported `R v2.13`, and the attached Instance page rendered its chat screen with Desktop stopped. |
| Cleanup | Test containers were deleted through Launcher intents while their workspaces were retained. Test Electron processes and WSL keepalive helpers ended. Desktop and the new Ubuntu distro were left stopped; Desktop data and normal Launcher settings were retained. |
| Automated suite | 426 passed, zero failed, one macOS Unix-socket test skipped on Windows. Syntax and whitespace checks passed. |
| Legacy installer data protection | Native NSIS fixture passed destructive legacy uninstall, extraction failure, interrupted-install recovery, and a new-profile conflict. Settings and nested binary credential data survived; conflict handling retained both profiles. The fixture used an isolated directory and registry key. |
| Windows packaging | x64 and ARM64 NSIS builds passed. Embedded archives, executable architectures, shipped runtime fixes, and both staged updater SHA-512 hashes/file sizes were verified. |

Native Windows ARM64 execution and a disposable-profile install/update/uninstall cycle remain release checks. Building ARM64 on this x64 host does not verify its runtime. Docker Desktop remained installed throughout: absence was simulated only at installation discovery, alongside real independent WSL setup, execution, and cold-start tests.

The development-launch `EPIPE` dialogs came from Electron inheriting a test command's closed output pipe. Subsequent test launches redirected stdout/stderr to files and completed without those dialogs.
