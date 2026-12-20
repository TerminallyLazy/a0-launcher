# Agent Zero Launcher FAQ

## Do I need Docker?

Only to run a local Instance. To connect to a running Agent Zero server, add its URL as a remote Instance and choose **Open UI**. You can also browse Versions while the local runtime is unavailable. See [Runtime troubleshooting](runtime-troubleshooting.md) for local setup.

Agent Zero Core runs the agent, tools and scheduler. Each Instance serves its own WebUI, including chat and speech. Launcher manages the Instances and opens their pages in tabs or detached windows.

## Where are my settings and workspaces?

The Rune build looks for the previous Launcher's profile in the same configuration directory.

| Platform | Default profile |
| --- | --- |
| Linux | `$XDG_CONFIG_HOME/a0-launcher` or `~/.config/a0-launcher` |
| macOS | `~/Library/Application Support/a0-launcher` |
| Windows | `%APPDATA%\a0-launcher` |

An older profile named `Agent Zero Launcher` can also be reused. If both folders contain `docker_manager/state.json`, the `a0-launcher` profile wins. Launcher uses the selected directory in place. Close the old app before opening the same profile in the new one. For a separate profile, see [Running the UI](running-ui.md#run-interactively).

Local workspaces usually live under `~/agent-zero` or in named Docker volumes. Use **Backup** and **Restore** for the data mounted at `/a0/usr`. A profile copy alone does not include these workspaces or the operating system's saved passwords.

## Why is automatic sign-in paused?

The new build cannot read passwords encrypted by Electron. It leaves those encrypted values in place by default, including when you rename an Instance. To restore automatic sign-in, open the Instance menu, choose **Re-enter credentials**, enter the username and password, and select **Save**. For a remote Instance you can also use **Configure → Re-enter**.

Saving replaces the old record for that Instance. New passwords use [Rune's system credential store](https://github.com/anomalyco/rune/blob/2788ea8382d6891764d1df7f7755a65fdccd9c4a/crates/rune-shell/src/credentials.rs) through macOS Keychain, Windows Credential Manager or Linux Secret Service. If saving fails, unlock the system store and try again.

You can still sign in by hand. Launcher no longer intercepts manual login submissions or offers to save them afterward. Choose **Save credentials** in the Instance menu if you want automatic sign-in. Use HTTPS for remote servers. Launcher only sends saved credentials over HTTPS or to loopback addresses. Changing the scheme, hostname or port pauses automatic sign-in and Host access. Save credentials again for the new address. Review the folder and permissions before re-enabling Host access. The health certificate exception also needs fresh approval. Changing only the path on the same server preserves these choices.

## Why is a remote Instance online when Open UI fails?

The health check and the embedded page make separate connections. Under **Configure → Health check certificate**, you can explicitly allow a self-signed or private certificate for that Instance's credential-free health check. Only an unknown issuer is allowed. The certificate must still match the address and be within its validity dates.

**Open UI** uses the platform webview's certificate checks. Automatic sign-in and the Host access gateway also keep their own TLS checks. The health setting changes none of those checks. Use a certificate and complete chain trusted by the clients that connect to the server.

## What gets installed on startup?

During normal startup Launcher checks the official A0 CLI, installs it if missing or incompatible, and updates it when a newer release is available. The Instance menu changes from **Install A0 CLI** to **Open A0 CLI**. The separate Rune CLI is a development tool. Packaged apps do not need it.

Installing the A0 CLI grants no Host access. Review the folder and permissions for each Instance before opening its UI. Only an enabled Instance with an open tab or detached window can use the outbound gateway. Closing it or choosing **Disconnect** ends the connection. New remote Instances require an explicit switch-on and folder choice. A0 Tag is off by default and uses the selected open Instance's existing connection.

The Launcher gateway first appeared in [A0 CLI 2.5](https://github.com/agent0ai/a0-connector/releases/tag/v2.5). Computer Use setup requires the separate capability introduced in [2.6](https://github.com/agent0ai/a0-connector/releases/tag/v2.6). Launcher checks what the installed CLI supports. On macOS you may need to grant Accessibility and Screen Recording access for the new executable. Use **Set up browser** to repair Browser support if requested.

## How does microphone access work?

A0 Tag uses the selected Instance's speech feature. The Instance handles the recording and transcription. Launcher receives the resulting text. On macOS, allow microphone access for the Launcher in **System Settings → Privacy & Security → Microphone** if prompted.

On Linux, first select the Instance tab or show its detached page. Use HTTPS or a loopback address such as `localhost`. WebKitGTK asks through a Launcher dialog for microphone access only. Choose **Deny** unless you trust the site and any content it embeds. **Allow for this tab** can let that content use the microphone even while you view another tab. **Close the tab or detached window to end access.** Hiding the page dismisses a pending prompt. The Linux dialog does not authorize camera or screen capture.

## Where do updates come from?

Packaged Launcher builds check the latest stable GitHub release for the repository recorded at build time. For this fork that is `TerminallyLazy/a0-launcher`. There is no Rune release from this branch. If the fork has no compatible release, the app can use its bundled dashboard.

- **Dashboard content** can refresh from a verified `content.json` only if the release tag matches the installed version. Launcher keeps a cache under `rune-content/` in the profile, keyed by repository and tag. If the network is unavailable it tries the cache, then the bundled files.
- **Executable updates** are offered separately. Choose **Continue** to open the current version, or **Download** to fetch an update. Review the source repository and confirm before installation. Launcher checks the file size and GitHub SHA-256 digest. A matching digest alone does not identify a signing publisher.
- **Agent Zero Versions** use `agent0ai/agent-zero` on GitHub and Docker Hub by default. The A0 CLI follows its own release channel.

For a fork build, `npm run desktop:dist` records the first valid source from `A0_LAUNCHER_GITHUB_REPO`, `GITHUB_REPOSITORY`, Git's `origin` and the default fork. Check the build log before distributing. A normal packaged launch ignores runtime overrides for the Launcher repository and local dashboard. Development runs load local content and skip Launcher release checks. To test other backend sources, set `A0_BACKEND_GITHUB_REPO` or `A0_BACKEND_IMAGE_REPO` before launch.

On macOS, a replaceable Developer ID build requires an update from the same signing team that passes Gatekeeper. If a package fails verification the installed app stays in place. Ad hoc builds open a verified disk image for manual installation. On Linux, writable AppImages check that the replacement runs and reports the correct version before swapping. An extracted installation shows the new AppImage for you to move. On Windows, the installer must match the native CPU.

## Can I keep working while an update downloads?

Yes. Choose **Continue** to open the dashboard. The sidebar shows download progress and offers the verified update when it is ready. Save any Docker project edits in **Advanced** before installing. If you quit with unsaved project changes, Launcher asks whether you want to discard them. If the system cannot open an installer, you can try the handoff again. Launcher rechecks the download and asks for confirmation again.

## How does the desktop integration work?

[Rune's migration guide](https://github.com/anomalyco/rune/blob/2788ea8382d6891764d1df7f7755a65fdccd9c4a/ELECTRON.md) describes its desktop APIs. Launcher combines native controls, the existing web interface and a private Rust service.

- [Rune](../src/) owns the event loop, startup screen, windows, shortcuts, dialogs, dashboard navigation, aggregate health, refresh, updates, and local and remote Instance actions. On macOS, Reduce Transparency and Increase Contrast select an opaque sidebar. [Wry](https://docs.rs/wry/0.58.2/wry/) embeds the dashboard and Instance pages in separate platform webviews.
- [The dashboard](../app/) reuses [A0 UI Core](../app/a0ui/) styles, local fonts, Alpine stores, modals, the `<x-component>` loader and Ace editor. The native [asset handler](../src/content.rs) serves trusted files via `a0app://content/`. On Windows, WebView2 represents this as `http://a0app.content/`. No local HTTP server is needed to serve the dashboard.
- [The Rust service](../src/service/mod.rs) runs as a second process from the same executable and communicates over private pipes. It handles Instances, releases, storage volumes, the [Docker Engine](../src/service/engine.rs), [registries](../src/service/registry.rs) and A0 CLI operations. Node.js is only used to develop, package and test the app.
- The main dashboard and detached header use `window.dockerManagerAPI` through a [limited bridge](../shell/preload.js). The detached header can act only on its own Instance for tab-specific actions. Agent Zero pages get no Launcher API or Node access.

If a component frame renders without its content, check the policy in [app/index.html](../app/index.html). Alpine uses `unsafe-eval` for expressions and the component loader uses `blob:` for modules. For setup and validation see [Running the UI](running-ui.md). For the pinned tooling see the [Rune CLI guide](https://github.com/anomalyco/rune/blob/2788ea8382d6891764d1df7f7755a65fdccd9c4a/crates/rune-cli/README.md) and [CLI source](https://github.com/anomalyco/rune/tree/2788ea8382d6891764d1df7f7755a65fdccd9c4a/crates/rune-cli/src).
