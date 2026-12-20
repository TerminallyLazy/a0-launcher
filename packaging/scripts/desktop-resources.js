"use strict";

// The Rust executable runs both the native host and its service. Only static
// browser assets and release identity belong in the resource directory.
const fs = require("node:fs");
const path = require("node:path");
const { PROJECT_ROOT } = require("./tooling");
const { name, license } = require("../../package.json");

const DASHBOARD_FILES = [
  "app/index.html",
  "app/docker_manager.js",
  "app/a0ui/js/initFw.js",
  "app/components/docker-manager/sidebar/rune-dashboard.js"
];

const SHELL_FILES = [
  "shell/assets/icon.png",
  "shell/build-info.json",
  "shell/a0_tag_overlay.css",
  "shell/a0_tag_overlay.html",
  "shell/a0_tag_overlay.js"
];

function resourceDirectory(platform, bundle) {
  switch (platform) {
    case "macos": return path.join(bundle, "Contents", "Resources", "launcher");
    case "linux": return path.join(bundle, "usr", "share", "a0-launcher", "launcher");
    case "windows": return path.join(bundle, "launcher");
    default: throw new Error("Unsupported platform " + platform);
  }
}

function includeSource(file) {
  const base = path.basename(file);
  if (base.startsWith(".") || base === "AGENTS.md" || base === "node_modules" || /\.test\.[cm]?js$/u.test(base)) {
    return false;
  }
  const stat = fs.lstatSync(file);
  if (!stat.isFile() && !stat.isDirectory()) throw new Error("Refusing to package a link or special file: " + file);
  return true;
}

function verifyResources(directory, plan) {
  const required = new Set([...DASHBOARD_FILES, ...SHELL_FILES, "package.json", "LICENSE"]);
  for (const entry of fs.readdirSync(directory, { recursive: true, withFileTypes: true })) {
    const file = path.relative(directory, path.join(entry.parentPath, entry.name)).split(path.sep).join("/");
    const allowed = file.startsWith("app/") || (entry.isDirectory()
      ? ["app", "shell", "shell/assets"].includes(file) : required.has(file));
    if (!allowed || /^(node(?:\.exe)?|node_modules|NODE_LICENSE\.txt)$/iu.test(entry.name) ||
        entry.name.endsWith(".node") || !(entry.isDirectory() || entry.isFile())) {
      throw new Error("Unexpected Launcher resource: " + file);
    }
    if (entry.isFile() && required.has(file) && fs.statSync(path.join(directory, file)).size > 0) required.delete(file);
  }
  if (required.size) throw new Error("Missing Launcher resources: " + [...required].join(", "));
  const metadata = JSON.parse(fs.readFileSync(path.join(directory, "package.json"), "utf8"));
  if (metadata.name !== name || metadata.version !== plan.releaseVersion || metadata.dependencies || metadata.scripts) {
    throw new Error("Invalid Launcher package identity or unexpected runtime dependencies.");
  }
  const build = JSON.parse(fs.readFileSync(path.join(directory, "shell/build-info.json"), "utf8"));
  if (!plan.githubRepo || build.githubRepo !== plan.githubRepo) {
    throw new Error("Launcher update repository does not match this build. Run node scripts/write-build-info.js again.");
  }
}

function stageResources(directory, plan) {
  fs.mkdirSync(directory, { recursive: true });
  for (const file of ["LICENSE", ...SHELL_FILES, "app"]) {
    fs.cpSync(path.join(PROJECT_ROOT, file), path.join(directory, file), { recursive: true, filter: includeSource });
  }
  fs.writeFileSync(path.join(directory, "package.json"),
    JSON.stringify({ name, version: plan.releaseVersion, license }, null, 2) + "\n");
  verifyResources(directory, plan);
}

module.exports = { resourceDirectory, stageResources, verifyResources };
