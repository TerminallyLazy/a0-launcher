# <img src="shell/assets/icon.png" width="32" height="32" alt="" /> Agent Zero Launcher

Run [Agent Zero](https://github.com/agent0ai/agent-zero) locally with Docker or connect to a remote server. Switch between Instances in tabs or open them in separate windows.

<p align="center">
  <img src="docs/res/launcher-dashboard.png" alt="Rune dashboard with four local and two remote sample Instances, their status and controls" width="100%" />
</p>

## Migration status

**Launcher now runs on Rust and Rune.** Rune draws the dashboard, tabs, settings and project editor. The same executable runs the Rust backend. Only Agent Zero’s WebUI uses an isolated system webview. The app bundles no Electron, Chromium or Node.js runtime.

We [verified all 13 release files](docs/release-todos.md#public-downloads) and tested [six desktop packages](docs/release-todos.md#native-desktop-verification) on macOS, Windows and Linux. [Live Mac testing](docs/release-todos.md#local-apple-silicon-checks) covered sign-in, chat, backup and restore.

## Download [v1.12](https://github.com/TerminallyLazy/a0-launcher/releases/tag/v1.12)

| Platform | Intel / AMD | ARM64 |
| --- | --- | --- |
| macOS | [Intel · DMG](https://github.com/TerminallyLazy/a0-launcher/releases/download/v1.12/a0-launcher-1.12-macos-x64.dmg) | [Apple silicon · DMG](https://github.com/TerminallyLazy/a0-launcher/releases/download/v1.12/a0-launcher-1.12-macos-arm64.dmg) |
| Windows | [x64 · EXE](https://github.com/TerminallyLazy/a0-launcher/releases/download/v1.12/a0-launcher-1.12-windows-x64.exe) | [ARM64 · EXE](https://github.com/TerminallyLazy/a0-launcher/releases/download/v1.12/a0-launcher-1.12-windows-arm64.exe) |
| Linux | [x64 · AppImage](https://github.com/TerminallyLazy/a0-launcher/releases/download/v1.12/a0-launcher-1.12-linux-x64.AppImage) | [ARM64 · AppImage](https://github.com/TerminallyLazy/a0-launcher/releases/download/v1.12/a0-launcher-1.12-linux-arm64.AppImage) |

The public macOS builds are [ad hoc signed and unnotarized](docs/running-ui.md#verify-a-mac-build). On Windows, the installer is unsigned and Launcher requires [WebView2](docs/running-ui.md#platform-prerequisites). Linux users need [GTK and WebKitGTK](docs/running-ui.md#platform-prerequisites).

**Switching from Electron?** Quit the old app and open this build manually. Launcher reuses your profile and workspaces. To restore automatic sign-in, [re-enter saved credentials](docs/faq-integration.md#why-is-automatic-sign-in-paused) once per Instance.

## Benchmarks

Rune v1.12 installers are **75–85% smaller** than [Electron v1.11](https://github.com/agent0ai/a0-launcher/releases/tag/v1.11). On an M4 Pro, median dashboard startup fell from **1,281 ms to 251 ms** over 10 warm, offline launches per build. [Method and data](docs/release-todos.md#size-and-startup-measurements)

<picture>
  <source media="(max-width: 640px)" srcset="docs/res/launcher-benchmarks-mobile.png">
  <img src="docs/res/launcher-benchmarks.png" alt="Electron v1.11 and Rune v1.12. Median dashboard startup took 80% less time across ten warm offline launches per version. The linked results list installer sizes for each OS and CPU." width="100%" />
</picture>

## Run from source

Install [Rust and the platform prerequisites](docs/running-ui.md#platform-prerequisites). From the repository root, run

```bash
cargo run --locked --bin a0-launcher
```

This opens your normal profile and can install or update the [A0 CLI](docs/faq-integration.md#what-gets-installed-on-startup). Cargo builds and runs Launcher without Node.js, npm or the Rune CLI.

The [isolated preview](docs/running-ui.md#test-without-using-your-profile) and [installer scripts](docs/running-ui.md#build-a-local-package) use [Node.js tooling](docs/faq-integration.md#why-are-there-javascript-files).

## Working with Instances

- Choose **Add remote Instance** to connect by URL without Docker. Select **Open UI** to open it.
- For a **local Instance**, choose a [Docker runtime](docs/runtime-troubleshooting.md), download a Version and select **Create local Instance**.
- Review **Host access** before saving. It starts off for remote Instances. Local defaults allow file reads, writes, commands and Computer Use. Closing the tab or detached window ends Host access and leaves the Instance running.

<details>
<summary>See the installation walkthrough</summary>

<p align="center">
  <img src="docs/res/launcher-installation.png" alt="Agent Zero installation walkthrough in the Rune app showing the download and background controls" width="100%" />
</p>

</details>

Screenshots show the macOS app with sample Instances. Download progress is simulated.

[Keyboard shortcuts](docs/running-ui.md#keyboard-shortcuts) · [FAQ](docs/faq-integration.md) · [Build guide](docs/running-ui.md) · [MIT license](LICENSE)
