"use strict";

const { spawnSync } = require("node:child_process");
const { createHash } = require("node:crypto");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { build } = require("../../package.json");
const { readBundle } = require("./bundle-receipt");
const { capture, PROJECT_ROOT, run } = require("./tooling");

// Only a completely unconfigured release job may select manual installation.
function releaseTeam(env) {
  const { APPLE_SIGN_IDENTITY, APPLE_NOTARY_PROFILE, A0_MAC_TEAM_SHA256, SKIP_SIGNING } = env;
  if (SKIP_SIGNING === "1" && !APPLE_SIGN_IDENTITY && !APPLE_NOTARY_PROFILE && !A0_MAC_TEAM_SHA256) {
    return null;
  }
  if (SKIP_SIGNING || !/^[a-f0-9]{40}$/iu.test(APPLE_SIGN_IDENTITY) ||
      !APPLE_NOTARY_PROFILE || !/^[a-f0-9]{64}$/u.test(A0_MAC_TEAM_SHA256)) {
    throw new Error("Missing or conflicting macOS release signing settings.");
  }
  return A0_MAC_TEAM_SHA256;
}

function signatureRequirement(details, teamDigest) {
  const identifier = 'identifier "' + build.appId + '"';
  if (!teamDigest) {
    if (!/^Signature=adhoc$/mu.test(details)) throw new Error("Expected an ad hoc manual installation.");
    return identifier;
  }
  const team = /^TeamIdentifier=([A-Z0-9]{10})$/mu.exec(details)?.[1];
  if (!team || createHash("sha256").update(team).digest("hex") !== teamDigest) {
    throw new Error("Launcher signing team does not match the configured Apple team.");
  }
  // Match Rune's Developer ID policy. Team membership is checked separately above.
  return "anchor apple generic and " + identifier +
    " and certificate 1[field.1.2.840.113635.100.6.2.6] exists" +
    " and certificate leaf[field.1.2.840.113635.100.6.1.13] exists and notarized";
}

function verifyApp(root, version, teamDigest) {
  const app = path.join(root, build.productName + ".app");
  if (!fs.lstatSync(app).isDirectory()) throw new Error("Missing Launcher application bundle.");
  const plist = path.join(app, "Contents", "Info.plist");
  const field = key => capture("/usr/bin/plutil", ["-extract", key, "raw", "-o", "-", plist]);
  if (field("CFBundleIdentifier") !== build.appId || field("CFBundleShortVersionString") !== version) {
    throw new Error("Unexpected application identity or version in macOS release.");
  }
  // codesign writes its display output to stderr. Keep certificate details out of CI logs.
  const info = spawnSync("/usr/bin/codesign", ["--display", "--verbose=4", app], { encoding: "utf8" });
  if (info.status !== 0) throw new Error("Unable to read the application signature.");
  const details = info.stdout + "\n" + info.stderr;
  const requirement = signatureRequirement(details, teamDigest);
  run("/usr/bin/codesign", ["--verify", "--strict", "--deep", "-R=" + requirement, app]);
  if (teamDigest) {
    run("/usr/bin/xcrun", ["stapler", "validate", app]);
    run("/usr/sbin/spctl", ["--assess", "--type", "execute", app]);
  }
  const codeHash = /^CDHash=([a-f0-9]+)$/mu.exec(details)?.[1];
  if (!codeHash) throw new Error("Missing application code directory hash.");
  return codeHash;
}

function verifyRelease(version) {
  if (process.platform !== "darwin") throw new Error("Expected a native macOS release runner.");
  const teamDigest = releaseTeam(process.env);
  const directory = path.join(PROJECT_ROOT, "dist", "desktop", "macos", process.arch);
  const artifacts = readBundle(directory, { platform: "macos", arch: process.arch, version, notarize: Boolean(teamDigest) });
  if (teamDigest) run("/usr/bin/xcrun", ["stapler", "validate", artifacts.dmg]);

  const archive = fs.mkdtempSync(path.join(os.tmpdir(), "launcher-zip-"));
  let codeHash;
  try {
    run("/usr/bin/ditto", ["-x", "-k", artifacts["app-zip"], archive]);
    codeHash = verifyApp(archive, version, teamDigest);
  } finally {
    fs.rmSync(archive, { recursive: true, force: true });
  }

  // Never recursively remove a mount point, even if attachment or detach fails.
  const mount = fs.mkdtempSync(path.join(os.tmpdir(), "launcher-dmg-"));
  try {
    run("/usr/bin/hdiutil", ["attach", "-readonly", "-nobrowse", "-mountpoint", mount, artifacts.dmg]);
    try {
      if (verifyApp(mount, version, teamDigest) !== codeHash) {
        throw new Error("The DMG and update ZIP contain different signed applications.");
      }
    } finally {
      run("/usr/bin/hdiutil", ["detach", mount]);
    }
  } finally {
    if (fs.existsSync(mount)) fs.rmdirSync(mount);
  }
  console.log(teamDigest ? "Verified Developer ID, Gatekeeper and notarization for both macOS distributions."
    : "Verified ad hoc signatures for manual macOS installation.");
}

if (require.main === module) verifyRelease(process.argv[2]);

module.exports = { releaseTeam, signatureRequirement };
