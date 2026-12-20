# Release checks

This is a checklist for the Rune migration in `TerminallyLazy/a0-launcher`. No Rune release has been published from this branch. The [historical Windows results](#historical-windows-verification-on-2026-10-13) apply to the earlier Electron build.

## Native desktop verification

The [first fully native desktop check](https://github.com/TerminallyLazy/a0-launcher/actions/runs/50653285365) passed on Linux x64, Windows x64 and macOS ARM64 at `a8929d9` on 2026-12-20. The synthetic browser checks verified which window owned the Instance after detaching and reattaching it. The six packaged checks were outside that run.

The [fully native package run](https://github.com/TerminallyLazy/a0-launcher/actions/runs/50654249117) at `60f4b9f` passed all ten jobs on 2026-12-20. The six package jobs ran the native interface on both x64 and ARM64 across macOS, Windows and Linux. The Mac jobs verified the disk images and launched the extracted ZIP. The Windows jobs installed, reinstalled, ran and removed isolated test installations. The Linux jobs exercised AppImage rollback and replacement. The Linux x64 runner also started, inspected, renamed, restarted and removed a disposable local container with the release-profile Rust service.

On Apple Silicon the packaged native Launcher also displayed [Agent Zero’s WebUI](https://github.com/agent0ai/agent-zero/tree/a6e41ca5330af21371f15fc62798f09f0393eedb/webui) served over loopback. The login form and chat composer rendered in separate sessions at the same origin. Login and API responses were simulated. This check did not connect to a live Agent Zero backend.

Exercise the 800 × 600 layout, the native onboarding and connection forms, and the project editor with a disposable test file. Drag a live tab, cancel with Escape and check keyboard selection. Confirm reload, detached access controls, reattachment and the installation guide. Check both Mac renderers for the original wordmark and an opaque title bar.

A local Apple Silicon check also used a [real Agent Zero backend](https://github.com/agent0ai/agent-zero/commit/2b0b3a416d80638379dc575798a4174ab4d3e1d9) in a disposable Linux VM with no host mounts. The packaged service pulled the official ARM64 image, created an Instance and retained its workspace through removal and recreation. Local and saved-remote sign-in reached the same loopback server. A0 CLI 2.17 connected, disconnected and reconnected with all Host access scopes disabled. Native callback and credential storage responses were simulated for this service check. A separate CLI request using the Launcher’s A0 Tag response format completed with a local Ollama model.

## Rust service verification

The [verification workflow](https://github.com/TerminallyLazy/a0-launcher/actions/workflows/verify.yml) runs the native Rust tests, separate JavaScript reference tests and real window checks. Match the commit and branch to the build under review. The six packaged jobs are opt-in. Confirm that each ran before claiming package coverage.

The [first full Rust package run](https://github.com/TerminallyLazy/a0-launcher/actions/runs/50641708576) passed all ten jobs at `ab1e172` on 2026-12-20. It covered x64 and ARM64 packages on macOS, Windows and Linux. The desktop checks used synthetic Instances. The Linux x64 runner separately tested the release-profile Rust service against a disposable Docker fixture. This run predates the wordmark and Instance filter changes.

## Earlier Rune verification on 2026-12-20

These historical runs used the earlier Node service. They cover the initial Rune shell.

[The first complete fork run](https://github.com/TerminallyLazy/a0-launcher/actions/runs/50617369310) at `4f7e26d` passed ten jobs. It ran three native development builds and six packaged tests on x64 and ARM64 across macOS, Windows and Linux. Each GUI test used a synthetic login and verified isolated same-origin tabs through detach and reattachment. The Windows x64 job exercised NSIS recovery and reinstall with disposable profiles. That run used the extracted AppImage and Windows directory build. It did not install a signed update or access a real user profile.

[The expanded fork run](https://github.com/TerminallyLazy/a0-launcher/actions/runs/50624649313) at `1e5ba79` passed all ten jobs. It also ran the Mac CPU renderer, launched reinstalled copies on both Windows CPUs and exercised AppImage replacement and rollback on both Linux CPUs. The packaged Linux x64 worker used a local test image on the hosted Docker engine to verify inventory, a read-only workspace, logs and container lifecycle.

The subsequent splash fix was checked on Apple Silicon with [Agent Zero’s actual WebUI](https://github.com/agent0ai/agent-zero/tree/a6e41ca5330af21371f15fc62798f09f0393eedb/webui) and its plugin assets served on loopback. The Mac app rendered the login form and chat composer. With the composer focused, Cmd+1 selected Launcher and Cmd+3 returned to the same signed-in tab. The Self Update dialog opened after a simulated three-second startup delay. Login, API and socket responses were synthetic. The fixture did not start an Agent Zero backend or install an update. The automated [desktop fixture](../scripts/smoke.js) exercises [the splash document replacement](https://github.com/agent0ai/agent-zero/blob/a6e41ca5330af21371f15fc62798f09f0393eedb/webui/splash.html#L54-L72) with local test HTML.

## Source and artifacts

- Review [branch verification](../.github/workflows/verify.yml) separately from [release builds](../.github/workflows/build.yml). Pushes to `main` and `codex/migrate-to-rune` run desktop checks without publishing. To exercise all six packaged builds on the fork’s `codex/migrate-to-rune` branch, include `[verify-bundles]` as a standalone token in the head commit message. This uses the [same packaging action](../.github/actions/package-desktop/action.yml) with ad hoc macOS signatures and no upload or release credentials. A `v*` tag push or explicit release dispatch builds an existing tag on the fork's `main` history.
- Inspect the packaged tests separately. The Mac jobs open the app extracted from the update ZIP and verify the DMG. Both Windows package jobs reinstall the Launcher with an isolated test identity. The Linux package jobs check extract-and-run, the version banner, rollback after a simulated relaunch failure and a successful swap in a temporary folder. The Linux x64 job also checks Docker on a hosted runner. Inspect each result before claiming coverage.
- Confirm the tag, checkout commit, package version, Rune CLI revision and [project pin](../.rune-pin.json). Keep zero-patch public versions short. For example, `v1.11` uses `1.11` in public names and `1.11.0` in platform metadata.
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
