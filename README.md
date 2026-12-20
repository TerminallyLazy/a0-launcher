# Agent Zero Launcher

<p align="center">
  <img src="docs/res/launcher-dashboard.png" alt="Rune dashboard with four local and two remote sample Instances, their status and controls" width="100%" />
</p>

Run Agent Zero locally or connect to an existing server. Choose **Add remote Instance** to open a URL without installing Docker. For a local Instance, download a Version, choose **Create local Instance**, then select **Open UI**.

**Rune draws the entire Launcher in Rust**, from the first-run window to the dashboard, project editor, tabs and A0 Tag. The app bundles no Electron, Chromium or Node.js runtime. Each open Agent Zero Instance uses its own isolated system webview. On macOS the sidebar supports native glass and the title bar stays opaque.

The fork is based on v1.11. There is no published Rune release yet. [Run it from source](#try-the-desktop-app-from-source) or [build a local package](docs/running-ui.md#build-a-local-package). The screenshots show the macOS build with sample Instances and simulated installation progress.

## Try the desktop app from source

Use [Node.js 24](https://nodejs.org/en/download) with npm and [rustup](https://rustup.rs/). The repository selects Rust via [rust-toolchain.toml](rust-toolchain.toml). Install the [platform prerequisites](docs/running-ui.md#platform-prerequisites) first, especially GTK 3 and WebKitGTK 4.1 on Linux.

Start with the isolated smoke test from the repository root. On macOS with rustup and the Xcode Command Line Tools, [the bootstrap script](docs/running-ui.md#macos-shortcut) can handle Node setup and testing in one step with `./scripts/bootstrap-macos.sh smoke`. For manual setup on any platform, use these commands.

```bash
npm ci --omit=optional --ignore-scripts
npm run test:smoke
```

This builds the native app, opens two synthetic Instances in a temporary profile, detaches and reattaches a tab, checks session isolation, then quits. It skips Docker, your saved credentials, Launcher updates and A0 CLI maintenance. It needs a display. See [Running the UI](docs/running-ui.md) for Linux virtual display instructions and packaged tests.

**Normal startup uses your existing Launcher profile and checks the official A0 CLI in the background.** It can install a missing or incompatible CLI or update an older one. For a normal launch, use `./scripts/bootstrap-macos.sh dev` on macOS or the following command from the repository root.

```bash
npm start
```

## Working with Instances

Choose **All**, **Local** or **Remote** to narrow the list. Search by name, address, version or status. Try `local running` to see every running container. If nothing matches, **Clear filters** restores the full list.

- **Local Instances** use a Docker-compatible runtime such as Docker Desktop, Docker Engine, Colima or rootless Docker. Browse Versions even when the runtime is stopped. See [Runtime troubleshooting](docs/runtime-troubleshooting.md) for setup and repair.
- **Workspaces** usually live under `~/agent-zero` and mount at `/a0/usr`. You can also use named Docker volumes. If you set a folder to mount directly, Launcher asks you to confirm it each time you create an Instance. When removing an Instance, choose **Keep folder** or **Keep volume** to retain its data. **Delete folder** and **Delete volume** remove the selected storage.
- **Clone** uses the current image, new ports and a fresh workspace. By default it copies logins, API keys and model settings. Clear the corresponding categories to exclude them. Custom Docker variables and mounts outside `/a0/usr` can still be shared.
- **Host access** lets an Instance use selected files, commands, Browser or Computer Use through the A0 CLI. Review the folder and permissions before saving. Fresh local defaults enable file reads, writes, commands and Computer Use. Browser is opt-in. New remote Instances start with Host access off.
- **Open UI** focuses an existing tab or opens a new one. Drag tabs to reorder them or drag outside the strip to detach. Closing the tab or detached window ends its Host access connection and leaves the Instance running. Returning to Launcher keeps the connection open.
- **Colour and icon** changes the emblem on cards and tabs. Choose **Favicon**, a built-in symbol, or **Choose image…** to save a local copy. Pick a colour or enter a hex value. Use the shield in an open tab to review that Instance’s Host access.

<details>
<summary>See the installation walkthrough</summary>

<p align="center">
  <img src="docs/res/launcher-installation.png" alt="Agent Zero installation walkthrough in the Rune app showing the download and background controls" width="100%" />
</p>

</details>

## Keyboard shortcuts

| Shortcut | Action |
| --- | --- |
| Ctrl+1 through Ctrl+9, or Cmd+1 through Cmd+9 on macOS | Select an attached tab by position. Launcher is first. |
| Ctrl+Tab or Ctrl+Shift+Tab | Cycle forward or backward through attached tabs. |
| F5 | Reload the active Instance, including in a detached window. |
| Ctrl+F or Cmd+F | Find and replace by case, whole word or regular expression, in the file or a selection. |
| Ctrl+L or Cmd+L | Go to a line in the Docker project editor. |
| Ctrl+/ or Cmd+/ | Toggle line comments in the editor. |
| Alt+Up or Alt+Down, or Option+Up or Option+Down on macOS | Move the current line or selection. |
| Ctrl+D or Cmd+D | Delete the current line or selected lines. Add Shift to duplicate them instead. |
| Ctrl+S or Cmd+S | Save the active project file. |

The project editor uses Rust regular expressions. Matches must include at least one character. You can refer to capture groups in replacements with `$1` or `${name}`. Look-around and backreferences inside search patterns are unsupported.

## Switching from the Electron version

The [Rune interface](src/native/) handles text entry, file pickers, settings, storage management and installation progress in native windows. The [Rust service](src/service/) runs as a second process from the same executable. It handles Docker, the A0 CLI, updates and Host access over private pipes.

[Wry](https://docs.rs/wry/0.58.2/wry/) displays Agent Zero’s WebUI using WKWebView on macOS, WebView2 on Windows and WebKitGTK on Linux. Moving a tab between windows keeps its browser and signed-in session alive. Closing the tab ends its private session. Unless you save credentials, you may need to sign in again when reopening it. Instance pages have no Launcher API. Node.js 24 is used for development tools, packaging and tests.

- **Existing profiles** are reused in place. Quit the old Launcher before opening the same profile in Rune.
- **Saved passwords** from the old version stay encrypted and untouched by default. To restore automatic sign-in, open the Instance menu and choose **Re-enter credentials**. Remote Instances also offer **Configure → Re-enter**. On the login page of an attached HTTPS or loopback Instance, use the key in the tab bar to open the same form. Manual sign-in no longer triggers a save prompt.
- **Changing a remote address** to a different scheme, host or port pauses automatic sign-in and Host access. Review permissions and save credentials for the new address.
- **Remote HTTPS** uses the system webview's certificate checks. The optional unknown-issuer exception applies only to the selected Instance's health check. A healthy status alone cannot establish that sign-in will work.
- **Linux voice input** needs a visible Instance over HTTPS or loopback. [Microphone consent](docs/faq-integration.md#how-does-microphone-access-work) can cover the entire tab, including embedded content, until it closes.
- **Launcher updates** come from the repository selected when packaging, normally this fork. The installation guide can refresh its six illustrations and text from a verified same-version bundle. Changes to the dashboard require an app update. Development runs skip Launcher release checks. Agent Zero Versions and A0 CLI updates have separate sources.

See the [integration FAQ](docs/faq-integration.md) for profile locations, credential storage, permissions and how updates work.

## Develop and package

Install the [Rune CLI](https://github.com/anomalyco/rune/blob/2788ea8382d6891764d1df7f7755a65fdccd9c4a/crates/rune-cli/README.md) for the development loop, checks and packaging. Use the same revision as [.rune-pin.json](.rune-pin.json) and [Cargo.toml](Cargo.toml). The setup below works from the repository root in Bash or PowerShell.

```bash
cargo install --locked --git https://github.com/anomalyco/rune --rev 2788ea8382d6891764d1df7f7755a65fdccd9c4a rune-cli
rune --version
rune pins check
npm run check
```

Check that `rune --version` includes `2788ea8382d6`. The pin check verifies the project and lockfile. It does not check which CLI your shell found.

| Command | Purpose |
| --- | --- |
| `npm run dev` | Run the Rune development loop with normal startup behavior. |
| `npm test` | Test the build tools and historical JavaScript fixtures. |
| `npm run test:reference` | Run the earlier JavaScript service tests for comparison. |
| `npm run test:native` | Test Rust services, IPC and native Rune controls, including pointer and keyboard input. |
| `npm run desktop:dir` | Build an unpacked app with the Rust service. |
| `npm run desktop:dist` | Build an installer or disk image for the host OS and CPU. |

Use native x64 or arm64 tools and Node.js 24 with npm. Output goes to `dist/desktop/<platform>/<arch>/`. See [build instructions](docs/running-ui.md#build-a-local-package) for AppImage, NSIS and macOS signing requirements. [Release checks](docs/release-todos.md) cover the six targets and published filenames.

## Source guide

- [src/](src/) contains the window host and isolated Instance browser integration. [src/native/](src/native/) contains the Launcher screens and controls.
- [app/assets/](app/assets/) holds the original Agent Zero wordmark and the six-slide installation guide.
- [src/service/](src/service/) contains Docker Manager, the [Engine client](src/service/engine.rs), profiles, Host access, A0 Tag, and update handling.
- [shell/](shell/) contains application icons and the bounded observer that restores shortcuts and tab icons after a WebUI reload.
- [tests/](tests/) checks the private process and keeps earlier JavaScript behavior available for migration comparisons.
- [scripts/](scripts/), [packaging/](packaging/) and [workflows](.github/workflows/) cover local checks, build metadata and releases.

Coding agents should read [AGENTS.md](AGENTS.md) and the guidance in each affected directory.

## License

[MIT](LICENSE)
