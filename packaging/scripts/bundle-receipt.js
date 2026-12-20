"use strict";

const crypto = require("node:crypto");
const fs = require("node:fs");
const path = require("node:path");
const { readUpdateMetadata, serializeUpdateMetadata } = require("./release-metadata");
const { normalizeBuildVersion } = require("./release-version");
const { name, build } = require("../../package.json");

const RELEASE_FORMATS = {
  macos: ["app", "app-zip", "dmg"],
  linux: ["linux-dir", "appimage"],
  windows: ["win-dir"]
};

function metadataName(platform, arch) {
  if (platform === "macos") return "metadata-latest-mac.yml";
  if (platform === "windows") return "metadata-latest-windows.yml";
  return arch === "arm64" ? "metadata-latest-linux-arm64.yml" : "metadata-latest-linux.yml";
}

function targetName(platform, arch) {
  return platform + "-" + (arch === "arm64" ? "aarch64" : "x86_64");
}

function installerName(arch) {
  return name + "-" + targetName("windows", arch) + "-setup.exe";
}

function digest(file, algorithm, encoding) {
  const hash = crypto.createHash(algorithm);
  const fd = fs.openSync(file, "r");
  const buffer = Buffer.allocUnsafe(1024 * 1024);
  try {
    let bytes;
    while ((bytes = fs.readSync(fd, buffer, 0, buffer.length, null)) !== 0) {
      hash.update(buffer.subarray(0, bytes));
    }
  } finally {
    fs.closeSync(fd);
  }
  return hash.digest(encoding);
}

function readBundle(directory, { platform, arch, version, formats, notarize }, transferred = false) {
  const receipt = JSON.parse(fs.readFileSync(path.join(directory, name + ".bundle.json"), "utf8"));
  const expectedTarget = targetName(platform, arch);
  if (receipt.schema !== 1 || receipt.app_id !== build.appId || receipt.name !== build.productName ||
      receipt.executable !== name || receipt.version !== version || receipt.build_version !== version ||
      receipt.target !== expectedTarget || (notarize && !receipt.notarized) ||
      (platform === "macos" && !receipt.signed)) {
    throw new Error("Rune bundle receipt does not match " + expectedTarget + " " + version);
  }
  const expected = formats || RELEASE_FORMATS[platform];
  if (receipt.artifacts.length !== expected.length) {
    throw new Error("Unexpected artifact count in " + expectedTarget + " receipt.");
  }
  const artifacts = {};
  for (const format of expected) {
    const artifact = receipt.artifacts.find((entry) => entry.format === format);
    if (!artifact || !artifact.path || !Number.isSafeInteger(artifact.bytes) || artifact.bytes <= 0) {
      throw new Error("Missing or empty " + format + " in " + expectedTarget + " receipt.");
    }
    const file = path.join(directory, path.win32.basename(artifact.path));
    if (!transferred && path.resolve(artifact.path) !== path.resolve(file)) {
      throw new Error("Bundle artifact outside the designated output directory.");
    }
    if (format === expected[0]) {
      // Only release files, receipts and updater metadata cross CI jobs.
      if (!transferred && !fs.lstatSync(file).isDirectory()) {
        throw new Error("Missing packaged " + format + " directory.");
      }
    } else {
      const stat = fs.lstatSync(file);
      if (!stat.isFile() || stat.size !== artifact.bytes || digest(file, "sha256", "hex") !== artifact.sha256) {
        throw new Error("Rune checksum or size mismatch: " + file);
      }
    }
    artifacts[format] = file;
  }
  return artifacts;
}

function updaterFile(directory, artifacts, platform, arch) {
  if (platform === "windows") return path.join(directory, installerName(arch));
  return platform === "macos" ? artifacts["app-zip"] : artifacts.appimage;
}

function updaterEntry(file) {
  const stat = fs.lstatSync(file);
  if (!stat.isFile() || stat.size <= 0) throw new Error("Invalid updater payload: " + file);
  return { url: path.basename(file), sha512: digest(file, "sha512", "base64"), size: stat.size };
}

function writeMetadata(directory, artifacts, { platform, arch, version }) {
  const entry = updaterEntry(updaterFile(directory, artifacts, platform, arch));
  fs.writeFileSync(path.join(directory, metadataName(platform, arch)), serializeUpdateMetadata({
    version, files: [entry], releaseDate: new Date().toISOString()
  }));
}

function verifyReleaseInputs(root, releaseVersion) {
  const version = normalizeBuildVersion(releaseVersion);
  for (const platform of Object.keys(RELEASE_FORMATS)) {
    for (const arch of ["arm64", "x64"]) {
      const directory = path.join(root, platform + "-" + arch);
      const artifacts = readBundle(directory, { platform, arch, version }, true);
      const file = updaterFile(directory, artifacts, platform, arch);
      const entry = updaterEntry(file);
      const metadata = readUpdateMetadata(path.join(root, metadataName(platform, arch)));
      const count = platform === "linux" ? 1 : 2;
      if (metadata.version !== version || metadata.files.length !== count ||
          !metadata.files.some((item) => item.url === entry.url && item.sha512 === entry.sha512 &&
            Number(item.size) === entry.size)) {
        throw new Error("Updater metadata does not match " + file);
      }
    }
  }
}

module.exports = {
  RELEASE_FORMATS, installerName, metadataName, readBundle, targetName, verifyReleaseInputs, writeMetadata
};
