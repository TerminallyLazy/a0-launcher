# Running Agent Zero Launcher

Run commands from the repository root. The smoke test opens real windows with synthetic data. A normal launch uses your saved settings and can install or update the official A0 CLI.

## Platform prerequisites

Install Rust with [rustup](https://rustup.rs/). Cargo can build, run and test the Launcher directly. Rustup reads [rust-toolchain.toml](../rust-toolchain.toml) in the checkout. Packaged apps run the UI and private service from a single Rust executable. They ship no Node.js runtime or npm modules. Local Instances need a [Docker-compatible runtime](runtime-troubleshooting.md). Remote Instances and the smoke test work without one.

- **macOS** supplies WKWebView. Install the Xcode Command Line Tools with `xcode-select --install` if needed.
- **Windows** requires the [WebView2 Runtime](https://developer.microsoft.com/en-us/microsoft-edge/webview2/). Build with Visual Studio C++ Build Tools, the Windows SDK and the native MSVC Rust toolchain.
- **Linux** needs GTK 3, WebKitGTK 4.1 and an X11 display. On a Wayland desktop enable XWayland. Install Zenity or KDialog for native confirmation dialogs. The app uses [Wry child webviews](https://docs.rs/wry/0.58.2/wry/#child-webviews) and selects X11 for both GTK and Rune.

### Ubuntu 24.04

Install the runtime libraries on the machine where the AppImage will run. The AppImage relies on the host for these libraries even when extracted.

```bash
sudo apt-get update
sudo apt-get install libwebkit2gtk-4.1-0 libgtk-3-0t64 libxkbcommon0 \
  libxkbcommon-x11-0 libwayland-client0 libxcb1 libvulkan1 mesa-vulkan-drivers zenity
```

For a Wayland desktop without XWayland, install `xwayland` and enable it in the desktop session. The [A0 CLI](https://github.com/agent0ai/a0-connector#install) uses Wayland portals for optional host Computer Use. Opening Launcher on X11 alone does not verify that feature. Saved passwords need an unlocked Secret Service provider on the session bus, such as GNOME Keyring.

Source builds and the virtual display test need these additional packages.

```bash
sudo apt-get install build-essential pkg-config git libgtk-3-dev libssl-dev \
  libwebkit2gtk-4.1-dev libxkbcommon-dev libwayland-dev \
  dbus-daemon xvfb xauth desktop-file-utils squashfs-tools
```

### Optional macOS shortcuts

Use `./scripts/bootstrap-macos.sh dev` for a direct Cargo launch. The optional `smoke` and `build` modes check for Node.js 24 and npm, then download and verify a compatible copy if needed. The `build` mode also installs the pinned Rune CLI for ad hoc packaging. Downloaded tools stay in `target/bootstrap/`.

## Test without using your profile

Run the native tests with `cargo test --locked`. To see a temporary dashboard with sample Instances, use [Node.js 24 with npm](https://nodejs.org/en/download) for the smoke test. It needs no npm dependencies.

```bash
npm run test:smoke
```

The test opens the dashboard in a temporary profile and starts a loopback server. It checks the credential re-entry notice and default permissions without saving changes. It moves **Rune fixture** into a separate window and back, checks that the page still responds, then signs a second Instance into the same server with synthetic credentials. The second page replaces its splash in place. Its new icon must reach the tab, and the first tab must remain signed out. The test then checks the dashboard with sample Instances. It checks search, filters and the local creation defaults before showing the installation walkthrough with simulated progress. Set `A0_LAUNCHER_SMOKE_CAPTURE=1` to hold each of these views for a screenshot. The windows close automatically. Look for `[smoke] Both Instances kept separate sessions with no Launcher API` and exit code zero.

Keep the test windows visible so Rune can lay out each page. On macOS, the test also checks which window owns the browser before and after reattachment. Run `RUNE_CPU_FIRST=only npm run test:smoke` to exercise the CPU renderer used on some Macs and virtual machines.

This test skips Docker, real credentials, CLI maintenance and release downloads. To test an unpacked build, pass its actual executable as the sole argument, for example `npm run test:smoke -- "/path/to/Agent Zero Launcher.app/Contents/MacOS/a0-launcher"`.

On Linux without a desktop, use the [CI virtual display settings](../.github/actions/smoke-desktop/action.yml).

```bash
GDK_BACKEND=x11 LIBGL_ALWAYS_SOFTWARE=1 WEBKIT_DISABLE_DMABUF_RENDERER=1 \
  dbus-run-session -- xvfb-run -a -s '-screen 0 1440x960x24' npm run test:smoke
```

## Run interactively

```bash
cargo run --locked --bin a0-launcher
```

This runs the locked Rust binary. Rune builds the interface from the compiled Rust code. To use the setup guide from another checkout in development, set `A0_LAUNCHER_LOCAL_REPO` to its repository root. It must contain `package.json` and `app/assets/setup-showcase/slides.json` with the six images. Development falls back to the current directory and then the source tree.

For a separate settings directory, set `A0_LAUNCHER_DATA_DIR` to an absolute path. This Bash command creates a temporary directory for the new profile.

```bash
profile="$(mktemp -d)" && A0_LAUNCHER_DATA_DIR="$profile" cargo run --locked --bin a0-launcher
```

This changes only the Launcher profile. It still uses the computer's Docker endpoints, A0 CLI and credential store. The directory remains after exit. Use the smoke test above for an isolated check.

## Keyboard shortcuts

| Shortcut | Action |
| --- | --- |
| Ctrl+1 through Ctrl+9, or Cmd+1 through Cmd+9 on macOS | Select an attached tab by position. Launcher is first. |
| Ctrl+Tab or Ctrl+Shift+Tab | Cycle forward or backward through attached tabs. |
| F5 | Reload the active Instance, including in a detached window. |
| Ctrl+F or Cmd+F | Find and replace in the project editor. Limit the search to a selection or match by case, whole word or regular expression. |
| Ctrl+L or Cmd+L | Go to a line in the Docker project editor. |
| Ctrl+/ or Cmd+/ | Toggle line comments in the editor. |
| Alt+Up or Alt+Down, or Option+Up or Option+Down on macOS | Move the current line or selection. |
| Ctrl+D or Cmd+D | Delete the current line or selected lines. Add Shift to duplicate them instead. |
| Ctrl+S or Cmd+S | Save the active project file. |

The project editor uses Rust regular expressions. Matches must include at least one character. You can refer to capture groups in replacements with `$1` or `${name}`. Look-around and backreferences inside search patterns are unsupported.

## Install the Rune CLI

Install the [Rune CLI](https://github.com/anomalyco/rune/blob/2788ea8382d6891764d1df7f7755a65fdccd9c4a/crates/rune-cli/README.md) for the development loop, checks and packaging. Use the same revision as [.rune-pin.json](../.rune-pin.json) and [Cargo.toml](../Cargo.toml). The setup below works from the repository root in Bash or PowerShell.

```bash
cargo install --locked --git https://github.com/anomalyco/rune --rev 2788ea8382d6891764d1df7f7755a65fdccd9c4a rune-cli
rune --version
rune pins check
rune check -- --locked
```

Check that `rune --version` includes `2788ea8382d6`. The pin check verifies the project and lockfile. It does not check which CLI your shell found.

Run `npm run dev` to rebuild and restart the app during development. Restart it after edits to the service or guide assets. Run `cargo test --locked` for Rust services, IPC and native controls without a display. Run `npm test` for packaging checks.

## Build a local package

Use Node.js 24 with npm to run the packaging scripts. Build on the target OS and CPU with a native Rust toolchain. Check `node -p "process.arch"`, `rustc -vV` and `rune --version`. Complete [Rune CLI setup](#install-the-rune-cli) before building.

```bash
npm run desktop:dir
npm run desktop:dist
```

Choose the first command for a runnable directory or the second for distribution files. Both write to `dist/desktop/<platform>/<arch>/`. The application’s resource directory contains the setup guide, app icon, repository and version metadata, and license. The Launcher screens and A0 Tag are compiled into the executable. They reject a bundled Node runtime or npm dependency tree. Running `rune bundle` alone skips that preparation.

| Distribution | Additional tools |
| --- | --- |
| Linux AppImage | Set `APPIMAGETOOL` and `APPIMAGE_RUNTIME_FILE` to the native appimagetool and type-2 runtime paths. The [packaging action](../.github/actions/package-desktop/action.yml) includes pinned downloads and checksums for both CPUs. |
| Windows setup EXE | Install NSIS 3.13. Set `MAKENSIS` to the compiler path if installed elsewhere. |
| macOS DMG and update ZIP | Local builds use ad hoc signatures by default. For Developer ID signing set `APPLE_SIGN_IDENTITY`. For notarization also set `APPLE_NOTARY_PROFILE` to a configured notarytool profile. An unnotarized ZIP cannot replace an installed app automatically. |

The platform scripts are `desktop:dist:linux`, `desktop:dist:win` and `desktop:dist:mac`. To inspect a plan for another target without compiling, run `npm run desktop:dist:linux -- --dry-run --arch x64`. Only a native run can validate that build.

### Verify a Mac build

For a local Developer ID build, run `security find-identity -v -p codesigning` and choose the **Developer ID Application** identity for your team. Set `APPLE_SIGN_IDENTITY` to its fingerprint when running `npm run desktop:dist:mac`. Keep the private key in Keychain. Leave notarization variables unset for signing alone.

To check an installed copy, adjust the path if needed and run

```bash
app="/Applications/Agent Zero Launcher.app"
codesign --verify --deep --strict --verbose=2 "$app"
codesign --display --verbose=4 "$app"
```

Check for `Identifier=ai.agent0.launcher`, a **Developer ID Application** authority, your own `TeamIdentifier`, the `runtime` flag and a secure `Timestamp`. An ad hoc signature can pass integrity verification. It has no Developer ID authority.

For [notarized distribution](https://developer.apple.com/documentation/security/notarizing-macos-software-before-distribution), also check `xcrun stapler validate "$app"` and `spctl --assess --type execute --verbose=4 "$app"`. These checks are separate from signing.

The [release workflow](../.github/workflows/build.yml) uses five GitHub Actions secrets for signed and notarized Mac builds. Configure all five before tagging a release.

| Secret | Value |
| --- | --- |
| `MACOS_CERT_P12` | Base64-encoded password-protected PKCS#12 file containing the Developer ID Application certificate and its private key |
| `MACOS_CERT_PASSPHRASE` | Password for that file |
| `APPLE_ID` | Apple Account for notarization |
| `APPLE_PASSWORD` | App-specific password for that account |
| `APPLE_TEAM_ID` | Team ID matching the certificate |

Keep credentials out of Git and build logs. With all five unset, the workflow produces ad hoc builds for manual installation. A partial configuration fails the build.

### Diagnose Linux startup

- **If no window appears**, check `echo "$DISPLAY"` in the graphical session. An empty value usually means there is no X11 or XWayland display available. For a build host, try the virtual display test above.
- **If libraries are missing**, run `pkg-config --modversion gtk+-3.0 webkit2gtk-4.1` and `rune doctor` on the build host. The [Rune Linux guide](https://github.com/anomalyco/rune/blob/2788ea8382d6891764d1df7f7755a65fdccd9c4a/crates/rune/README.md#linux-system-packages) explains which libraries load at runtime.
- **If the AppImage fails to mount**, check the CPU architecture and executable bit. See the [AppImage FUSE guide](https://docs.appimage.org/user-guide/troubleshooting/fuse.html) for Ubuntu's `libfuse2t64` package. To check a trusted local build without mounting it, run the following from the checkout in Bash with a display.

```bash
images=("$PWD/dist/desktop/linux/$(node -p 'process.arch')"/*.AppImage)
(
  set -eu
  test "${#images[@]}" -eq 1
  test -x "${images[0]}"
  scratch="$(mktemp -d)"
  trap 'rm -rf -- "$scratch"' EXIT
  (cd "$scratch" && "${images[0]}" --appimage-extract >/dev/null)
  ldd "$scratch/squashfs-root/usr/bin/a0-launcher"
  APPIMAGE_EXTRACT_AND_RUN=1 "${images[0]}" --version
  APPIMAGE_EXTRACT_AND_RUN=1 npm run test:smoke -- "${images[0]}"
)
```

Look for missing dependencies in `ldd` output. A successful extracted test covers the bundled app and its Rust service. Verify FUSE mounting and in-place updates separately.
