#!/usr/bin/env node
"use strict";

const fs = require("node:fs");
const path = require("node:path");
const { PROJECT_ROOT, capture, nsisCompiler, run } = require("./tooling");
const { parseReleaseVersion, resolveDesktopBuildVersion } = require("./release-version");
const { RELEASE_FORMATS, installerName, readBundle, writeMetadata } = require("./bundle-receipt");
const { stageResources, verifyResources, resourceDirectory } = require("./desktop-resources");
const { name, build, version: packageVersion } = require("../../package.json");
const rune = require("../../.rune-pin.json");
const { resolvePublisher } = require("../../scripts/write-build-info");

const HOSTS = {
  macos: { os: "darwin", icon: "icns", target: "apple-darwin" },
  linux: { os: "linux", icon: "png", target: "unknown-linux-gnu" },
  windows: { os: "win32", icon: "ico", target: "pc-windows-msvc" }
};

function resolvePlan(platform, argv, env = process.env) {
  const host = HOSTS[platform];
  if (!host) throw new Error("Unknown desktop packaging platform: " + platform);
  let arch = process.arch;
  let explicitValue = "";
  let dir = false;
  let dryRun = false;
  for (let index = 0; index < argv.length; index++) {
    const arg = argv[index];
    if (arg === "--dir") dir = true;
    else if (arg === "--dry-run") dryRun = true;
    else if (arg === "--x64" || arg === "--arm64") arch = arg.slice(2);
    else if (arg === "--arch") arch = argv[++index];
    else if (arg.startsWith("--arch=")) arch = arg.slice("--arch=".length);
    else if (arg === "--app-version" || arg.startsWith("--app-version=")) {
      explicitValue = arg === "--app-version" ? argv[++index] : arg.slice("--app-version=".length);
      if (!parseReleaseVersion(explicitValue)) throw new Error("Expected a numeric --app-version or release tag.");
    } else throw new Error("Unknown desktop packaging argument: " + arg);
  }
  if (!["x64", "arm64"].includes(arch)) throw new Error("Pass one native architecture, x64 or arm64.");
  const version = resolveDesktopBuildVersion({ explicitValue, env, packageVersion, cwd: PROJECT_ROOT });
  const { releaseVersion } = parseReleaseVersion(version);
  if ((env.A0_LAUNCHER_RELEASE_TAG && env.A0_LAUNCHER_RELEASE_TAG !== "v" + releaseVersion) ||
      (env.A0_LAUNCHER_APP_VERSION && parseReleaseVersion(env.A0_LAUNCHER_APP_VERSION)?.semver !== version)) {
    throw new Error("The release tag and desktop version must agree.");
  }
  if (platform === "windows" && version.split(".").some((part) => Number(part) > 65535)) {
    throw new Error("Windows version components cannot exceed 65535.");
  }
  const skipSigning = /^(1|true|yes)$/iu.test(env.SKIP_SIGNING || "");
  const signIdentity = skipSigning ? "-" : env.APPLE_SIGN_IDENTITY || env.RUNE_BUNDLE_SIGN_IDENTITY || "-";
  const notarize = platform === "macos" && !skipSigning && Boolean(
    env.APPLE_NOTARY_PROFILE || env.APPLE_NOTARY_KEY || env.APPLE_NOTARY_ISSUER_ID ||
    env.APPLE_NOTARY_KEY_ID || /^(1|true|yes)$/iu.test(env.NOTARIZE || "")
  );
  if (notarize && signIdentity === "-") throw new Error("Notarization needs APPLE_SIGN_IDENTITY.");
  return {
    platform, host, arch, dir, dryRun, version, releaseVersion, signIdentity, notarize,
    githubRepo: resolvePublisher(env).githubRepo,
    formats: dir ? RELEASE_FORMATS[platform].slice(0, 1) : RELEASE_FORMATS[platform],
    output: path.join(PROJECT_ROOT, "dist", "desktop", platform, arch)
  };
}

function checkToolchain(plan) {
  if (process.platform !== plan.host.os || process.arch !== plan.arch) {
    throw new Error("Packaging requires Node.js on the requested native OS and architecture.");
  }
  const target = (plan.arch === "x64" ? "x86_64-" : "aarch64-") + plan.host.target;
  const rustc = capture("rustc", ["-vV"]);
  if (!rustc.split(/\r?\n/u).includes("host: " + target) ||
      (process.env.CARGO_BUILD_TARGET && process.env.CARGO_BUILD_TARGET !== target)) {
    throw new Error("Expected the native Rust toolchain for " + target);
  }
  if (!capture("rune", ["--version"]).includes(rune.rev.slice(0, 12))) {
    throw new Error("Install the matching CLI with cargo install --locked --git " + rune.repo + " --rev " + rune.rev + " rune-cli");
  }
  run("rune", ["pins", "check"]);
}

function compile(plan) {
  const output = capture("cargo", [
    "build", "--release", "--locked", "--bin", name, "--message-format=json-render-diagnostics"
  ], { env: { ...process.env, A0_LAUNCHER_APP_VERSION: plan.version } });
  // Cargo owns target-directory resolution (including CARGO_TARGET_DIR).
  for (const line of output.split(/\r?\n/u)) {
    const record = JSON.parse(line);
    if (record.reason === "compiler-artifact" && record.target.name === name && record.executable) {
      return record.executable;
    }
  }
  throw new Error("Cargo did not report the launcher executable.");
}

function bundleArgs(plan, binary, resources) {
  const args = [
    "bundle", "--bin-path", binary, "--bin", name, "--name", build.productName, "--id", build.appId,
    "--version", plan.version, "--out-dir", plan.output, "--format", plan.formats.join(","),
    "--icon", "shell/assets/icon." + plan.host.icon, "--resource", resources + ":launcher"
  ];
  if (plan.platform === "macos") {
    args.push(
      "--category", "public.app-category.developer-tools", "--sign-identity", plan.signIdentity,
      "--mic=Use your microphone for voice input in an Agent Zero Instance.",
      "--camera=Use your camera when requested by an Agent Zero Instance.",
      "--usage", "NSAppleEventsUsageDescription=Open Terminal for Agent Zero CLI commands you select."
    );
    if (plan.signIdentity !== "-") {
      args.push("--entitlements", path.join(__dirname, "../platforms/macos/entitlements.plist"));
    }
    if (plan.notarize) args.push("--notarize");
  }
  if (plan.platform === "linux") args.push("--category", "Development");
  return args;
}

function buildWindowsInstaller(plan, directory) {
  run(nsisCompiler(), [
    "/V2", "/WX", "/DVERSION=" + plan.version, "/DARCH=" + plan.arch, "/DPRODUCT_NAME=" + build.productName,
    "/DAPP_PACKAGE_NAME=" + name, "/DAPP_DIR=" + directory,
    "/DOUTPUT_FILE=" + path.join(plan.output, installerName(plan.arch)),
    path.join(__dirname, "../platforms/windows/installer.nsi")
  ]);
}

async function runDesktopPackaging(platform, argv = process.argv.slice(2)) {
  if (argv.includes("--help") || argv.includes("-h")) {
    console.log("Usage: node packaging/scripts/host-package.js [--arch x64|arm64] [--app-version v1.11] [--dir] [--dry-run]");
    return;
  }
  const plan = resolvePlan(platform, argv);
  const targets = [...plan.formats];
  if (!plan.dir && platform === "windows") targets.push("NSIS");
  console.log(build.productName + " " + plan.version + " (" + platform + " " + plan.arch + ")");
  console.log("Rune " + rune.rev + " / Rust service / " + targets.join(", "));
  console.log("Output: " + path.relative(PROJECT_ROOT, plan.output));
  if (plan.dryRun) return;

  checkToolchain(plan);
  const binary = compile(plan);
  fs.mkdirSync(plan.output, { recursive: true });
  const resources = fs.mkdtempSync(path.join(path.dirname(plan.output), "resources-"));
  try {
    stageResources(resources, plan);
    fs.rmSync(path.join(plan.output, name + ".bundle.json"), { force: true });
    run("rune", bundleArgs(plan, binary, resources));
    const artifacts = readBundle(plan.output, plan);
    const directory = artifacts[plan.formats[0]];
    if (platform === "macos") run("codesign", ["--verify", "--deep", "--strict", directory]);
    verifyResources(resourceDirectory(platform, directory), plan);
    if (!plan.dir) {
      if (platform === "windows") buildWindowsInstaller(plan, directory);
      writeMetadata(plan.output, artifacts, plan);
    }
  } finally {
    fs.rmSync(resources, { recursive: true, force: true });
  }
}

module.exports = { bundleArgs, resolvePlan, runDesktopPackaging };
