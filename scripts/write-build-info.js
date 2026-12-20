#!/usr/bin/env node
"use strict";

const fs = require("node:fs");
const path = require("node:path");
const { execFileSync } = require("node:child_process");
const { build: { publish } } = require("../package.json");

const PROJECT_ROOT = path.join(__dirname, "..");
const OUTPUT_FILE = path.join(PROJECT_ROOT, "shell", "build-info.json");

function originUrl() {
  try {
    return execFileSync("git", ["config", "--get", "remote.origin.url"], {
      cwd: PROJECT_ROOT,
      stdio: ["ignore", "pipe", "ignore"],
      encoding: "utf8",
    }).trim();
  } catch {
    return "";
  }
}

function normalizeOwnerRepo(value) {
  // Match the owner and repository syntax accepted by the Rust update service.
  // Never include credentials from an authenticated Git URL in metadata.
  const raw = (value || "").trim().replace(/\.git$/u, "");
  const short = raw.replace(/^(?:(?:https?|ssh|git):\/\/)?(?:[^/?#@]+@)?github\.com[/:]/iu, "");
  return /^[A-Za-z0-9-]+\/(?!\.{1,2}$)[A-Za-z0-9_.-]+$/u.test(short) ? short : "";
}

function resolvePublisher(env = process.env) {
  const explicit = normalizeOwnerRepo(env.A0_LAUNCHER_GITHUB_REPO) ||
    normalizeOwnerRepo(env.GITHUB_REPOSITORY);
  if (explicit) return { githubRepo: explicit, source: "env" };
  const origin = normalizeOwnerRepo(originUrl());
  if (origin) return { githubRepo: origin, source: "git" };
  return { githubRepo: publish.owner + "/" + publish.repo, source: "default" };
}

function writeBuildInfo(payload) {
  try {
    fs.writeFileSync(OUTPUT_FILE, `${JSON.stringify(payload, null, 2)}\n`, "utf8");
    return true;
  } catch (error) {
    // Do not block local dev builds if this file cannot be written.
    // The runtime falls back to the default repo when this file is absent.
    process.stderr.write(
      `[build-info] WARNING: failed to write ${OUTPUT_FILE}: ${error?.message || String(error)}\n`,
    );
    return false;
  }
}

if (require.main === module) {
  const { githubRepo, source } = resolvePublisher();
  writeBuildInfo({ githubRepo, source, generatedAt: new Date().toISOString() });
  process.stdout.write("[build-info] githubRepo=" + githubRepo + " source=" + source + "\n");
}

module.exports = { resolvePublisher };
