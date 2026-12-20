# AGENTS

## Purpose

The packaging scripts build a Rune desktop launcher with a Rust service.
They produce local artifacts only. GitHub Release upload belongs to the tagged
workflow in .github/workflows/build.yml.

## Ownership

- scripts/desktop-builder.js validates the native toolchain, compiles the locked
  Cargo target, invokes Rune, then runs the platform installer tools.
- scripts/tooling.js runs build tools and locates NSIS.
- scripts/desktop-resources.js stages and verifies the minimal data bundle.
- scripts/showcase.js validates and packages the same-version guide for both local builds and GitHub Actions.
- scripts/bundle-receipt.js verifies Rune receipts and generates update metadata.
- scripts/macos-release.js checks the disk image and ZIP before release upload. Verify matching app identity, version, code directory and signatures. For Developer ID builds also require the expected team, Gatekeeper acceptance and stapled tickets.
- scripts/host-package.js and the platform entry points own the local CLI.
- scripts/release-version.js normalizes release tags.
- scripts/release-metadata*.js and scripts/release-assets-stage.js merge the
  platform metadata and prepare the exact canonical release manifest.
- release-asset-filters.yaml selects the public installer files.
- platforms/macos/entitlements.plist lists hardened runtime access for Developer ID builds.
- platforms/windows/ owns the NSIS installer, shutdown and recovery helpers,
  and the legacy uninstaller fixture. Keep the disposable installer filename
  product-specific so NSIS rejects compatibility shim risks under /WX.

## Local contracts

Read identity and release metadata from the root package.json. Use the root
Cargo.lock, rust-toolchain.toml and .rune-pin.json. Node 24 runs the build scripts. Build on the matching host OS and
CPU. The supported architectures are x64 and arm64. A dry run can inspect
another architecture without starting a build.

    npm run desktop:dir
    npm run desktop:dist
    npm run desktop:dist:linux -- --dry-run --arch x64

Keep output in dist/desktop/<platform>/<arch>/. The launcher
resource directory contains LICENSE, minimal package identity, build metadata,
the icon, the guide manifest and six PNGs. The desktop
executable also runs the private Rust service. Reject any Node executable,
modules, service scripts, development tools or links. The resource directory’s
parent is Contents/Resources on macOS, usr/share/a0-launcher on Linux and
the executable directory on Windows. Keep src/worker.rs synchronized. Verify
resources twice, in staging and in the assembled bundle, without starting
Docker, the A0 CLI or a real user profile. Require exactly the allowlisted data files.
Reject UI scripts, HTML and extra assets. Resolve the publisher
through scripts/write-build-info.js when planning the build. Reject missing
or stale repository metadata at both verification stages.

Keep public versions short when the patch is zero. For example, v1.11 produces
1.11 in the packaged package.json and filenames, and 1.11.0 in native platform
metadata and update indexes. A0_LAUNCHER_APP_VERSION and A0_LAUNCHER_RELEASE_TAG
come from the tagged source. Leave the checkout unchanged.

On macOS, let Rune sign the assembled app. Local builds use
ad hoc signatures by default. Use APPLE_SIGN_IDENTITY for Developer ID and
APPLE_NOTARY_PROFILE or Rune's notary key environment variables for notarization.
SKIP_SIGNING=1 selects the ad hoc path. Keep secrets out of TOML, logs and
receipts. A failed requested signature or notarization must stop the build.
Pass only audio input and camera entitlements to Developer ID signing. Preserve
the camera and microphone usage descriptions and system permission prompts.

On Linux, provide appimagetool and a compatible type-2 runtime. CI pins both
checksums and supplies APPIMAGETOOL and APPIMAGE_RUNTIME_FILE. Rune includes
the executable and resources in the AppImage. The host supplies glibc, GTK3,
WebKitGTK 4.1, an X11 or XWayland display and graphics libraries. Release builds
target Ubuntu 24.04. A typical Ubuntu 24.04 desktop can install dependencies
with the following command.

    sudo apt install libwebkit2gtk-4.1-0 libgtk-3-0t64 libxkbcommon0 \
      libxkbcommon-x11-0 libwayland-client0 libxcb1 libvulkan1 mesa-vulkan-drivers

Check dynamic linking with ldd on the extracted usr/bin/a0-launcher. Keep the
X11 smoke test because ldd cannot check libraries loaded at runtime. A smoke
test with APPIMAGE_EXTRACT_AND_RUN=1 exercises the runtime without requiring FUSE mounting. Verify the staged version before swapping and keep rollback tests on temporary copies.

On Windows, build.rs embeds shell/assets/icon.ico and the platform version
directly in a0-launcher.exe with winresource. Use NSIS 3.13 and the existing
per-user GUID. MAKENSIS can override the compiler location.
Only stop processes whose full executable path belongs to the installation.
Include any old private Node worker only for upgrade shutdown.
Close them before preserving settings. Legacy uninstallers can remove both
%APPDATA%\a0-launcher and %APPDATA%\Agent Zero Launcher, even on upgrades.
Before running the previous uninstaller, rename each existing directory to
its own same-volume sibling with the suffix -installer-backup. Restore each
before launch, after failure or on the next attempt after an interruption.
Remove only the known legacy installer log placeholder in a0-launcher.
On conflict, preserve the new directory and its backup, restore the other
profile if possible and stop installation. Ordinary uninstall removes
a0-launcher and any Agent Zero Launcher profile identified by
docker_manager/state.json. Keep both profile names unique to each installer
test and never target normal user data.

## Release files

    a0-launcher-<release-version>-macos-<arch>.dmg
    a0-launcher-<release-version>-macos-<arch>-update.zip
    a0-launcher-<release-version>-windows-<arch>.exe
    a0-launcher-<release-version>-linux-<arch>.AppImage

Keep the four legacy SHA-512 indexes so existing clients can discover the new
packages. The native updater reads verified GitHub asset digests.

    metadata-latest-windows.yml
    metadata-latest-mac.yml
    metadata-latest-linux.yml
    metadata-latest-linux-arm64.yml

Check all six build receipts, versions, payload sizes and checksums before
staging a release. Keep stale source names separate from upload files.

## Verification

    for file in packaging/scripts/*.js; do node --check "$file"; done
    node --test packaging/scripts/*.test.js
    node packaging/scripts/linux-package.js --dry-run --arch x64
    git diff --check

Exercise the native directory build when changing resources. The dedicated
hosted Windows CI step runs both the destructive legacy-uninstaller simulation
and setup, reinstall and uninstall. Pass only fresh fixture GUIDs for identity.
When A0_INSTALLER_BUNDLE selects this checkout's native Windows package output,
stage an isolated copy, then smoke the installed Rust service after reinstall.
Keep the release installer and the original bundle unchanged.
fixture-identity.nsh derives the two test profile names at compile time.
Isolate TEMP and TMP for setup, reinstall and uninstall. Give the copied
uninstaller a final unquoted _?= installation path. Check its exit status,
removal of the entire installation and both profiles and backups, and
survival of an unrelated temporary file through reinstall and uninstall.
Use bounded retries for transient Windows file locks only when removing the
fixture's scratch tree. Never remove the installation to satisfy the checks.

## Child DOX Index

No child AGENTS.md files exist in this scope.
