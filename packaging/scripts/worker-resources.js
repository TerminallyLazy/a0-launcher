"use strict";

const fs = require("node:fs");
const path = require("node:path");
const { PROJECT_ROOT, capture, nodeDistribution, run } = require("./tooling");

function includeSource(source) {
  const name = path.basename(source);
  if (name.startsWith(".") || name === "AGENTS.md" || name === "node_modules" || /\.test\.[cm]?js$/u.test(name)) {
    return false;
  }
  if (fs.lstatSync(source).isSymbolicLink()) {
    throw new Error("Refusing to package a symlink: " + source);
  }
  return true;
}

function nodeName(platform) {
  return platform === "windows" ? "node.exe" : "node";
}

function workerDirectory(platform, bundle) {
  switch (platform) {
    case "macos": return path.join(bundle, "Contents", "Resources", "launcher");
    case "linux": return path.join(bundle, "usr", "share", "a0-launcher", "launcher");
    case "windows": return path.join(bundle, "launcher");
    default: throw new Error("Unsupported platform " + platform);
  }
}

function verifyWorker(directory, plan) {
  const runtime = path.join(directory, nodeName(plan.platform));
  for (const relative of ["app/index.html", "shell/main.js", "package.json", "NODE_LICENSE.txt"]) {
    if (!fs.lstatSync(path.join(directory, relative)).isFile()) {
      throw new Error("Missing bundled resource: " + relative);
    }
  }
  // Exercise the staged interpreter and dependencies without starting the worker,
  // which can contact Docker, install the CLI, or touch the user's profile.
  const result = capture(runtime, ["-e", [
    "const pkg = require('./package.json');",
    "for (const name of Object.keys(pkg.dependencies)) require(name);",
    "console.log(JSON.stringify([process.version, process.platform, process.arch, pkg.version]));"
  ].join("\n")], {
    cwd: directory,
    env: { ...process.env, NODE_OPTIONS: "", NODE_PATH: "" }
  });
  const expected = [process.version, process.platform, plan.arch, plan.releaseVersion];
  if (result !== JSON.stringify(expected)) {
    throw new Error("Bundled worker reports a mismatched Node version, platform, architecture or release.");
  }
}

function signNode(runtime, identity) {
  const args = [
    "--force", "--sign", identity, "--options", "runtime",
    "--entitlements", path.resolve(__dirname, "../platforms/macos/node.entitlements.plist")
  ];
  if (identity !== "-") args.push("--timestamp");
  run("codesign", [...args, runtime]);
  run("codesign", ["--verify", "--strict", runtime]);
}

function stageWorker(directory, plan) {
  const { npm, license } = nodeDistribution();
  fs.mkdirSync(directory, { recursive: true });
  for (const file of ["package.json", "package-lock.json", "LICENSE"]) {
    fs.copyFileSync(path.join(PROJECT_ROOT, file), path.join(directory, file));
  }
  // Rune refuses symlinks (including npm's .bin links). No native add-ons,
  // development dependencies or package lifecycle scripts are required here.
  run(process.execPath, [
    npm, "ci", "--omit=dev", "--omit=optional", "--ignore-scripts",
    "--no-bin-links", "--no-fund", "--no-audit"
  ], { cwd: directory });
  fs.unlinkSync(path.join(directory, "package-lock.json"));
  const packageFile = path.join(directory, "package.json");
  const metadata = JSON.parse(fs.readFileSync(packageFile, "utf8"));
  metadata.version = plan.releaseVersion;
  fs.writeFileSync(packageFile, JSON.stringify(metadata, null, 2) + "\n");
  for (const folder of ["app", "shell"]) {
    fs.cpSync(path.join(PROJECT_ROOT, folder), path.join(directory, folder), {
      recursive: true,
      filter: includeSource
    });
  }
  const runtime = path.join(directory, nodeName(plan.platform));
  fs.copyFileSync(process.execPath, runtime);
  fs.copyFileSync(license, path.join(directory, "NODE_LICENSE.txt"));
  if (plan.platform === "macos") signNode(runtime, plan.signIdentity);
  verifyWorker(directory, plan);
}

module.exports = { stageWorker, verifyWorker, workerDirectory };
