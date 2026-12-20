"use strict";

// The executable owns the native Launcher and its private service. These
// are the only external resources they read from an installed bundle.
const fs = require("node:fs");
const path = require("node:path");
const { PROJECT_ROOT } = require("./tooling");
const { FILES, readShowcase } = require("./showcase");
const { name, license } = require("../../package.json");

const SHELL_FILES = ["LICENSE", "shell/assets/icon.png", "shell/build-info.json"];
const DIRECTORIES = new Set(["app", "app/assets", "app/assets/setup-showcase", "shell", "shell/assets"]);

function resourceDirectory(platform, bundle) {
  switch (platform) {
    case "macos": return path.join(bundle, "Contents", "Resources", "launcher");
    case "linux": return path.join(bundle, "usr", "share", "a0-launcher", "launcher");
    case "windows": return path.join(bundle, "launcher");
    default: throw new Error("Unsupported platform " + platform);
  }
}

function verifyResources(directory, plan) {
  const required = new Set([...FILES, ...SHELL_FILES, "package.json"]);
  if (!fs.lstatSync(directory).isDirectory()) throw new Error("Invalid Launcher resource directory.");
  for (const entry of fs.readdirSync(directory, { recursive: true, withFileTypes: true })) {
    const file = path.relative(directory, path.join(entry.parentPath, entry.name)).split(path.sep).join("/");
    if (entry.isDirectory() && DIRECTORIES.has(file)) continue;
    if (!entry.isFile() || !required.has(file)) throw new Error("Unexpected Launcher resource: " + file);
    if (fs.statSync(path.join(directory, file)).size > 0) required.delete(file);
  }
  if (required.size) throw new Error("Missing Launcher resources: " + [...required].join(", "));
  readShowcase(directory);
  const metadata = JSON.parse(fs.readFileSync(path.join(directory, "package.json"), "utf8"));
  if (metadata.name !== name || metadata.version !== plan.releaseVersion ||
      Object.keys(metadata).some(key => !["name", "version", "license"].includes(key))) {
    throw new Error("Invalid Launcher package identity or unexpected runtime dependencies.");
  }
  const build = JSON.parse(fs.readFileSync(path.join(directory, "shell/build-info.json"), "utf8"));
  if (!plan.githubRepo || build.githubRepo !== plan.githubRepo) {
    throw new Error("Launcher update repository does not match this build. Run node scripts/write-build-info.js again.");
  }
}

function stageResources(directory, plan) {
  const files = readShowcase(PROJECT_ROOT);
  for (const folder of ["shell", "shell/assets"]) {
    if (!fs.lstatSync(path.join(PROJECT_ROOT, folder)).isDirectory()) throw new Error("Invalid Launcher directory: " + folder);
  }
  for (const file of SHELL_FILES) {
    const src = path.join(PROJECT_ROOT, file);
    if (!fs.lstatSync(src).isFile()) throw new Error("Invalid Launcher resource: " + file);
    files.set(file, fs.readFileSync(src));
  }
  for (const [file, bytes] of files) {
    const target = path.join(directory, file);
    fs.mkdirSync(path.dirname(target), { recursive: true });
    fs.writeFileSync(target, bytes, { flag: "wx" });
  }
  fs.writeFileSync(path.join(directory, "package.json"),
    JSON.stringify({ name, version: plan.releaseVersion, license }, null, 2) + "\n", { flag: "wx" });
  verifyResources(directory, plan);
}

module.exports = { resourceDirectory, stageResources, verifyResources };
