"use strict";

const fs = require("node:fs");
const path = require("node:path");
const { execFileSync } = require("node:child_process");

const PROJECT_ROOT = path.resolve(__dirname, "../..");

function run(file, args, options = {}) {
  return execFileSync(file, args, {
    cwd: PROJECT_ROOT,
    stdio: "inherit",
    windowsHide: true,
    ...options
  });
}

function capture(file, args, options = {}) {
  return run(file, args, {
    encoding: "utf8",
    stdio: ["ignore", "pipe", "inherit"],
    maxBuffer: 16 * 1024 * 1024,
    ...options
  }).trim();
}

// Use npm's JS entry point so Windows never has to invoke npm.cmd through a shell.
function nodeDistribution() {
  const bin = path.dirname(process.execPath);
  const root = process.platform === "win32" ? bin : path.dirname(bin);
  const npm = path.join(root, process.platform === "win32" ? "" : "lib", "node_modules/npm/bin/npm-cli.js");
  const license = path.join(root, "LICENSE");
  if (process.versions.node.split(".")[0] !== "24" || !fs.existsSync(npm) || !fs.existsSync(license)) {
    throw new Error("Package with the official Node.js 24 distribution including npm and LICENSE.");
  }
  if (process.platform === "darwin") {
    const libraries = capture("otool", ["-L", process.execPath]).split("\n").slice(1);
    if (libraries.some((line) => !/^\s*\/(?:usr\/lib|System\/Library)\//u.test(line))) {
      throw new Error("The Node binary links non-system libraries. Use the official standalone Node.js distribution.");
    }
  }
  return { npm, license };
}

function nsisCompiler() {
  if (process.env.MAKENSIS) return process.env.MAKENSIS;
  if (process.platform === "win32") {
    for (const root of [process.env["ProgramFiles(x86)"], process.env.ProgramFiles]) {
      if (root && fs.existsSync(path.join(root, "NSIS", "makensis.exe"))) {
        return path.join(root, "NSIS", "makensis.exe");
      }
    }
  }
  return "makensis";
}

module.exports = { PROJECT_ROOT, capture, nodeDistribution, nsisCompiler, run };
