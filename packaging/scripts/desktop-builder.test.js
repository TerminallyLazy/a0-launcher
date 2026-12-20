"use strict";

const assert = require("node:assert/strict");
const { execFileSync } = require("node:child_process");
const crypto = require("node:crypto");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { test } = require("node:test");
const { resolvePlan, bundleArgs } = require("./desktop-builder");
const { verifyReleaseInputs, writeMetadata } = require("./bundle-receipt");
const { readUpdateMetadata } = require("./release-metadata");

test("plans preserve the public version while packaging only native artifacts", () => {
  const plan = resolvePlan("macos", ["--arch=arm64", "--app-version", "v1.11"], {});
  assert.equal(plan.version, "1.11.0");
  assert.equal(plan.releaseVersion, "1.11");
  const args = bundleArgs(plan, "/path/to/app", "/path/to/resources");
  assert.equal(args[args.indexOf("--format") + 1], "app,app-zip,dmg");
  assert.equal(args[args.indexOf("--resource") + 1], "/path/to/resources:launcher");
  assert.equal(args[args.indexOf("--sign-identity") + 1], "-");
  assert.throws(() => resolvePlan("macos", [], { NOTARIZE: "1" }), /APPLE_SIGN_IDENTITY/);
  assert.throws(() => resolvePlan("windows", ["--arch=x64,arm64"]), /native architecture/);
  assert.throws(() => resolvePlan("windows", ["--app-version", "1.65536.0"]), /65535/);
  assert.throws(() => resolvePlan("linux", [], {
    A0_LAUNCHER_APP_VERSION: "1.12.0", A0_LAUNCHER_RELEASE_TAG: "v1.11"
  }), /must agree/);
  assert.throws(() => resolvePlan("linux", ["--publish"]), /Unknown desktop packaging argument/);
});

test("only Developer ID builds pass hardened runtime media entitlements to Rune", () => {
  const env = { APPLE_SIGN_IDENTITY: "Developer ID Application: Fixture", APPLE_NOTARY_PROFILE: "fixture" };
  const argsFor = (platform, config) => bundleArgs(resolvePlan(platform, ["--app-version=v1.11"], config), "app", "assets");
  const args = argsFor("macos", env);
  assert.ok(args.includes("--notarize"));
  assert.ok(args.some(arg => arg.startsWith("--mic=")));
  assert.ok(args.some(arg => arg.startsWith("--camera=")));
  const index = args.indexOf("--entitlements");
  assert.ok(index >= 0);
  const plist = fs.readFileSync(args[index + 1], "utf8");
  assert.deepEqual([...plist.matchAll(/<key>([^<]+)<\/key>\s*<true\/>/gu)].map(m => m[1]).sort(), [
    "com.apple.security.device.audio-input", "com.apple.security.device.camera"
  ]);
  for (const platform of ["windows", "linux"]) assert.ok(!argsFor(platform, env).includes("--entitlements"));
  const adHoc = argsFor("macos", { ...env, SKIP_SIGNING: "1" });
  assert.equal(adHoc[adHoc.indexOf("--sign-identity") + 1], "-");
  assert.ok(!adHoc.includes("--entitlements") && !adHoc.includes("--notarize"));
});

function checksum(bytes, algorithm) {
  return crypto.createHash(algorithm).update(bytes).digest(algorithm === "sha512" ? "base64" : "hex");
}

function makeFixture(root, platform, arch) {
  const version = "9.8.0";
  const directory = path.join(root, platform + "-" + arch);
  fs.mkdirSync(directory, { recursive: true });
  const target = platform + "-" + (arch === "arm64" ? "aarch64" : "x86_64");
  const stem = "a0-launcher-" + target;
  const dirFormat = { macos: "app", windows: "win-dir", linux: "linux-dir" }[platform];
  const receipt = {
    schema: 1, app_id: "ai.agent0.launcher", name: "Agent Zero Launcher", executable: "a0-launcher",
    version, build_version: version, target, signed: platform === "macos", notarized: false,
    artifacts: [{ format: dirFormat, path: "/build/" + stem, bytes: 128, sha256: null }]
  };
  const artifacts = {};
  function add(format, extension) {
    const file = stem + extension;
    const bytes = Buffer.from("synthetic " + file);
    artifacts[format] = path.join(directory, file);
    fs.writeFileSync(artifacts[format], bytes);
    if (format !== "nsis") {
      receipt.artifacts.push({ format, path: "/build/" + file, bytes: bytes.length, sha256: checksum(bytes, "sha256") });
    }
  }
  if (platform === "macos") {
    add("app-zip", ".app.zip");
    add("dmg", ".dmg");
  } else if (platform === "linux") add("appimage", ".AppImage");
  else add("nsis", "-setup.exe");
  fs.writeFileSync(path.join(directory, "a0-launcher.bundle.json"), JSON.stringify(receipt));
  writeMetadata(directory, artifacts, { platform, arch, version });
}

test("six Rune receipts stage 8 installers and updates, preserving the four legacy metadata indexes", (t) => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "a0-rune-assets-"));
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  const input = path.join(root, "input");
  const output = path.join(root, "output");
  for (const platform of ["linux", "macos", "windows"]) {
    for (const arch of ["arm64", "x64"]) makeFixture(input, platform, arch);
  }
  execFileSync(process.execPath, [path.join(__dirname, "release-metadata-merge.js"), input]);
  execFileSync(process.execPath, [path.join(__dirname, "release-assets-stage.js"), input, output, "9.8"]);
  const { uploadFiles, staleAssetNames } = JSON.parse(fs.readFileSync(path.join(output, ".manifest.json")));
  assert.equal(uploadFiles.length, 12);
  assert.ok(uploadFiles.every((file) => !staleAssetNames.includes(path.basename(file))));
  for (const arch of ["arm64", "x64"]) {
    for (const extension of ["macos-" + arch + ".dmg", "macos-" + arch + "-update.zip", "windows-" + arch + ".exe", "linux-" + arch + ".AppImage"]) {
      assert.ok(uploadFiles.includes(path.join(output, "a0-launcher-9.8-" + extension)));
    }
  }
  for (const suffix of ["mac", "windows", "linux", "linux-arm64"]) {
    const metadata = readUpdateMetadata(path.join(output, "metadata-latest-" + suffix + ".yml"));
    assert.equal(metadata.version, "9.8.0");
    assert.equal(metadata.files.length, suffix.startsWith("linux") ? 1 : 2);
    for (const record of metadata.files) {
      const bytes = fs.readFileSync(path.join(output, record.url));
      assert.equal(record.sha512, checksum(bytes, "sha512"));
      assert.equal(Number(record.size), bytes.length);
    }
  }

  const setup = path.join(input, "windows-arm64", "a0-launcher-windows-aarch64-setup.exe");
  const original = fs.readFileSync(setup);
  fs.writeFileSync(setup, Buffer.alloc(original.length));
  assert.throws(() => verifyReleaseInputs(input, "9.8"), /Updater metadata does not match/);
  fs.writeFileSync(setup, original);
  fs.appendFileSync(path.join(input, "macos-x64", "a0-launcher-macos-x86_64.dmg"), "tampered");
  assert.throws(() => verifyReleaseInputs(input, "9.8"), /checksum or size mismatch/);
});

test("a desktop bundle contains only native setup data and release identity", (t) => {
  const { verifyResources } = require("./desktop-resources");
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "launcher-resources-"));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const plan = resolvePlan("linux", ["--app-version=v1.11"], {
    A0_LAUNCHER_GITHUB_REPO: "https://fixture:synthetic@github.com/test/fixture.git",
    GITHUB_REPOSITORY: "different/launcher"
  });
  assert.equal(plan.githubRepo, "test/fixture");
  const write = (file, data) => {
    fs.mkdirSync(path.dirname(path.join(dir, file)), { recursive: true });
    fs.writeFileSync(path.join(dir, file), data);
  };
  write("package.json", JSON.stringify({ name: "a0-launcher", version: plan.releaseVersion }));
  const { readShowcase } = require("./showcase");
  const { PROJECT_ROOT } = require("./tooling");
  const files = readShowcase(PROJECT_ROOT);
  for (const [file, bytes] of files) write(file, bytes);
  for (const file of ["shell/assets/icon.png", "LICENSE"]) write(file, "fixture");
  write("shell/build-info.json", JSON.stringify({ githubRepo: "different/launcher" }));
  assert.throws(() => verifyResources(dir, plan), /update repository does not match/);
  write("shell/build-info.json", JSON.stringify({ githubRepo: "test/fixture" }));
  verifyResources(dir, plan);
  for (const unexpected of ["node", "node.exe", "shell/main.js", "app/code.node", "app/node_modules",
    "app/index.html", "app/docker_manager.js", "shell/a0_tag_overlay.js", "app/assets/setup-showcase/computer-use.webm"]) {
    write(unexpected, "unexpected");
    assert.throws(() => verifyResources(dir, plan), /Unexpected Launcher resource/);
    fs.unlinkSync(path.join(dir, unexpected));
  }
  for (const [file, bytes] of files) {
    fs.unlinkSync(path.join(dir, file));
    assert.throws(() => verifyResources(dir, plan), /Missing Launcher resources/);
    write(file, bytes);
  }
});

test("release content contains only the bounded slides manifest and its six PNGs", (t) => {
  const { FILES, contentBundle, readShowcase } = require("./showcase");
  const { PROJECT_ROOT } = require("./tooling");
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "launcher-content-"));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const files = readShowcase(PROJECT_ROOT);
  const bundle = JSON.parse(contentBundle(PROJECT_ROOT, "v1.11"));
  assert.equal(bundle.release_tag, "v1.11");
  assert.equal(bundle.file_count, 7);
  assert.deepEqual(Object.keys(bundle.files), FILES.map(file => file.slice("app/".length)));
  for (const [name, bytes] of files) {
    const { encoding, data } = bundle.files[name.slice("app/".length)];
    assert.equal(encoding, name.endsWith(".json") ? "utf8" : "base64");
    assert.deepEqual(Buffer.from(data, encoding), bytes);
    const target = path.join(dir, name);
    fs.mkdirSync(path.dirname(target), { recursive: true });
    fs.writeFileSync(target, bytes);
  }
  const manifest = path.join(dir, FILES[0]);
  const extra = path.join(path.dirname(manifest), "untrusted.js");
  fs.writeFileSync(extra, "unexpected");
  assert.throws(() => contentBundle(dir, "v1.11"), /Unexpected setup file/);
  fs.unlinkSync(extra);
  const slides = JSON.parse(fs.readFileSync(manifest, "utf8"));
  slides[0].media = "../untrusted.js";
  fs.writeFileSync(manifest, JSON.stringify(slides));
  assert.throws(() => contentBundle(dir, "v1.11"), /unexpected media/);
  fs.writeFileSync(manifest, files.get(FILES[0]));
  fs.writeFileSync(path.join(dir, FILES[1]), "not an image");
  assert.throws(() => contentBundle(dir, "v1.11"), /PNG/);
});
