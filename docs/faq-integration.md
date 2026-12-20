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

Removing an Instance clears its Host access settings. If A0 Tag used that Instance, choose a new one in Settings to turn A0 Tag back on. Stopping an Instance keeps both choices.

For a local Instance, choose **Keep folder** or **Keep volume** to retain its data. **Delete folder** and **Delete volume** also remove the selected storage. If you mount a folder directly, Launcher asks for confirmation on each creation.

## What does Clone copy?

**Clone** reuses the original image and allocates new ports and a fresh workspace. By default it copies logins, API keys and model settings. Clear those categories to exclude them. Custom Docker variables and mounts outside `/a0/usr` can still be shared.

## Why is automatic sign-in paused?

The new build cannot read passwords encrypted by Electron. It leaves those encrypted values in place by default, including when you rename an Instance. To restore automatic sign-in, open the Instance menu, choose **Re-enter credentials**, enter the username and password, and select **Save**. For a remote Instance you can also use **Configure → Re-enter**.

Saving replaces the old record for that Instance. New passwords use [Rune's system credential store](https://github.com/anomalyco/rune/blob/2788ea8382d6891764d1df7f7755a65fdccd9c4a/crates/rune-shell/src/credentials.rs) through macOS Keychain, Windows Credential Manager or Linux Secret Service. If saving fails, unlock the system store and try again.

You can still sign in by hand. Launcher no longer intercepts manual login submissions or offers to save them afterward. For automatic sign-in, choose **Save credentials** in the Instance menu or select the key in the attached tab bar on the `/login` page. The key offers **Save and sign in** for that tab. If the page changes while the form is open, reopen it on the current login page. Saving from the Instance menu leaves open pages alone. Check the server address in the native form before entering your password. Use HTTPS for remote servers. Launcher only sends saved credentials over HTTPS or to loopback addresses. Changing the scheme, hostname or port pauses automatic sign-in and Host access. Save credentials again for the new address. Review the folder and permissions before re-enabling Host access. The health certificate exception also needs fresh approval. Changing only the path on the same server preserves these choices.

## Why is a remote Instance online when Open UI fails?

The health check and the embedded page make separate connections. Under **Configure → Health check certificate**, you can explicitly allow a self-signed or private certificate for that Instance's credential-free health check. Only an unknown issuer is allowed. The certificate must still match the address and be within its validity dates.

**Open UI** uses the platform webview's certificate checks. Automatic sign-in and the Host access gateway also keep their own TLS checks. The health setting changes none of those checks. Use a certificate and complete chain trusted by the clients that connect to the server.

## What gets installed on startup?

During normal startup Launcher checks the official A0 CLI, installs it if missing or incompatible, and updates it when a newer release is available. The Instance menu changes from **Install A0 CLI** to **Open A0 CLI**. The separate Rune CLI is a development tool. Packaged apps do not need it.

Installing the A0 CLI grants no Host access. Review the folder and permissions for each Instance before opening its UI. Only an enabled Instance with an open tab or detached window can use the outbound gateway. Closing it or choosing **Disconnect** ends the connection. New remote Instances require an explicit switch-on and folder choice. A0 Tag is off by default. It requires **Computer Use** on the selected open Instance’s Host access connection.

The Launcher gateway first appeared in [A0 CLI 2.5](https://github.com/agent0ai/a0-connector/releases/tag/v2.5). Computer Use setup requires the separate capability introduced in [2.6](https://github.com/agent0ai/a0-connector/releases/tag/v2.6). Launcher checks what the installed CLI supports. On macOS you may need to grant Accessibility and Screen Recording access for the new executable. Use **Set up browser** to repair Browser support if requested.

## How does microphone access work?

A0 Tag uses the selected Instance's speech feature. The Instance handles the recording and transcription. Launcher receives the resulting text. On macOS, allow microphone access for the Launcher in **System Settings → Privacy & Security → Microphone** if prompted.

On Linux, first select the Instance tab or show its detached page. Use HTTPS or a loopback address such as `localhost`. WebKitGTK asks through a Launcher dialog for microphone access only. Choose **Deny** unless you trust the site and any content it embeds. **Allow for this tab** can let that content use the microphone even while you view another tab. **Close the tab or detached window to end access.** Hiding the page dismisses a pending prompt. The Linux dialog does not authorize camera or screen capture.

## Where do updates come from?

Packaged Launcher builds check the latest stable GitHub release for the repository recorded at build time. For this fork that is `TerminallyLazy/a0-launcher`. There is no Rune release from this branch. If the latest release is missing or incompatible, Launcher uses the bundled guide. Choose **Check for updates** in the sidebar to check again. **Retry update check** appears if the check fails.

- **Installation guide** updates contain a plain-text slide manifest and six PNG images. Launcher verifies the publisher, tag, size and digest of `content.json`. For the same installed version it tries the cached copy under `rune-content/`, then the bundled files if the network is unavailable. Older HTML dashboards cannot replace native controls.
- **Executable updates** are offered separately. Choose **Continue** to open the current version, or **Download** to fetch an update. Review the source repository and confirm before installation. Launcher checks the file size and GitHub SHA-256 digest. A matching digest alone does not identify a signing publisher.
- **Agent Zero Versions** use `agent0ai/agent-zero` on GitHub and Docker Hub by default. The A0 CLI follows its own release channel.

For a fork build, `npm run desktop:dist` records the first valid source from `A0_LAUNCHER_GITHUB_REPO`, `GITHUB_REPOSITORY`, Git's `origin` and the default fork. Check the build log before distributing. A normal packaged launch ignores runtime overrides for the Launcher repository and local guide. Development runs load local illustrations and skip Launcher release checks. To test other backend sources, set `A0_BACKEND_GITHUB_REPO` or `A0_BACKEND_IMAGE_REPO` before launch.

On macOS, a replaceable Developer ID build requires an update from the same signing team that passes Gatekeeper. If a package fails verification the installed app stays in place. Ad hoc builds open a verified disk image for manual installation. On Linux, writable AppImages check that the replacement runs and reports the correct version before swapping. An extracted installation shows the new AppImage for you to move. On Windows, the installer must match the native CPU.

## Can I keep working while an update downloads?

Yes. Choose **Continue** to open the dashboard. The sidebar shows download progress and offers the verified update when it is ready. Save any Docker project edits in **Advanced** before installing. If you quit with unsaved project changes, Launcher asks whether you want to discard them. If the system cannot open an installer, you can try the handoff again. Launcher rechecks the download and asks for confirmation again.

## Can I reinstall a specific version?

In a packaged build, choose **Advanced → Diagnostics → Launcher updates → Details**. Enter a release version or leave the field blank for the current version, then choose **Download release…**. The app verifies the matching asset from its configured publisher. Installation needs separate confirmation. Save any open project files before proceeding.

## Why are there JavaScript files?

The operating system’s webview runs small scripts for [page events](../shell/instance_observer.js), [voice input](../src/service/overlay/voice.rs) and [Agent Zero’s update dialog](../src/service/tabs/self_update.js). Rust embeds those scripts in the executable. The packaged `package.json` records the app name, version and license.

The [packaging scripts](../packaging/scripts/) and [desktop smoke test](../scripts/smoke.js) use Node.js 24 and its built-in modules. Cargo can run the app and native tests on its own. The [previous JavaScript service and its tests](https://github.com/TerminallyLazy/a0-launcher/tree/archive/javascript-reference/tests/reference) are archived with their original dependencies.

## How does the desktop integration work?

- [Rune](../src/native/) draws every Launcher screen, including the editor, progress guide, detached tab headers, and A0 Tag. On macOS, Reduce Transparency and Increase Contrast select a solid sidebar.
- [The Rust service](../src/service/mod.rs) runs as a separate process from the same executable. It handles profiles, Docker, releases, storage, registries and A0 CLI operations over private pipes. The service runs without Node.js.
- [Wry](../src/instance.rs) hosts the individual Agent Zero pages using the operating system’s webview. Each Instance has a separate browser session. Detached headers can act only on their own Instance for tab-specific actions. Web pages get no Launcher API or Node access.

See [Running the UI](running-ui.md) for setup and verification, and the [Rune CLI guide](https://github.com/anomalyco/rune/blob/2788ea8382d6891764d1df7f7755a65fdccd9c4a/crates/rune-cli/README.md) for the pinned development tools.
