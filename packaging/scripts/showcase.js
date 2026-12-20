"use strict";

// Both the desktop build and the same-version content job use this exact
// data set. Keep the media names aligned with src/showcase.rs.
const fs = require("node:fs");
const path = require("node:path");
const { PROJECT_ROOT } = require("./tooling");

const DIRECTORY = "app/assets/setup-showcase";
const MANIFEST = "slides.json";
const IMAGES = [
  "everything-is-ui.png",
  "plugin-hub-view.png",
  "dox.png",
  "a0-create-plugin-skill.png",
  "timetravel.png",
  "computer-use-poster.png"
];
const FILES = [MANIFEST, ...IMAGES].map(name => DIRECTORY + "/" + name);
const PNG = Buffer.from("89504e470d0a1a0a", "hex");
const IEND = Buffer.from("0000000049454e44ae426082", "hex");

function regularFile(root, name, limit) {
  const file = path.join(root, name);
  const stat = fs.lstatSync(file);
  if (!stat.isFile() || stat.size === 0 || stat.size > limit) {
    throw new Error("Expected a nonempty, bounded regular file: " + name);
  }
  return fs.readFileSync(file);
}

function validateSlides(buffer) {
  const slides = JSON.parse(new TextDecoder("utf-8", { fatal: true }).decode(buffer));
  if (!Array.isArray(slides) || slides.length !== IMAGES.length) throw new Error("Incomplete setup showcase.");
  const images = new Set(IMAGES);
  const ids = new Set();
  const fields = ["id", "title", "description", "mediaLabel", "media"];
  for (const slide of slides) {
    if (!slide || Object.keys(slide).length !== fields.length ||
        fields.some(key => typeof slide[key] !== "string" || !slide[key].trim() || /\p{Cc}/u.test(slide[key])) ||
        !/^[A-Za-z0-9-]{1,48}$/u.test(slide.id) || [...slide.title].length > 82 ||
        [...slide.description].length > 380 || [...slide.mediaLabel].length > 220 ||
        !images.delete(slide.media) || ids.has(slide.id)) {
      throw new Error("Invalid slide or unexpected media in setup showcase.");
    }
    ids.add(slide.id);
  }
}

function readShowcase(root) {
  for (const dir of ["app", "app/assets", DIRECTORY]) {
    if (!fs.lstatSync(path.join(root, dir)).isDirectory()) throw new Error("Unexpected showcase directory: " + dir);
  }
  for (const entry of fs.readdirSync(path.join(root, DIRECTORY), { withFileTypes: true })) {
    if (entry.isFile() && (entry.name === "computer-use.webm" || entry.name === "AGENTS.md" ||
        entry.name.startsWith(".") || FILES.includes(DIRECTORY + "/" + entry.name))) continue;
    throw new Error("Unexpected setup file or link: " + entry.name);
  }
  const files = new Map();
  for (const name of FILES) {
    const isManifest = name.endsWith(".json");
    const data = regularFile(root, name, isManifest ? 16 * 1024 : 4 * 1024 * 1024);
    if (isManifest) validateSlides(data);
    else {
      if (data.length < 45 || !data.subarray(0, PNG.length).equals(PNG) ||
          data.toString("ascii", 12, 16) !== "IHDR" || !data.subarray(-IEND.length).equals(IEND)) {
        throw new Error("Expected a PNG image: " + name);
      }
      const width = data.readUInt32BE(16);
      const height = data.readUInt32BE(20);
      if (width < 240 || height < 120 || width > 3840 || height > 2160) {
        throw new Error("Invalid showcase image dimensions: " + name);
      }
    }
    files.set(name, data);
  }
  return files;
}

function contentBundle(root, tag) {
  const files = {};
  for (const [name, bytes] of readShowcase(root)) {
    const encoding = name.endsWith(".json") ? "utf8" : "base64";
    files[name.slice("app/".length)] = { encoding, data: bytes.toString(encoding) };
  }
  const bundle = { release_tag: tag || undefined, bundled_at: new Date().toISOString(), file_count: FILES.length, files };
  const json = JSON.stringify(bundle);
  if (Buffer.byteLength(json) > 48 * 1024 * 1024) throw new Error("Bundle exceeds Launcher content limits.");
  return json;
}

if (require.main === module) {
  const json = contentBundle(PROJECT_ROOT, process.env.RELEASE_TAG);
  fs.writeFileSync("content.json", json, { flag: "wx" });
  console.log("Bundled " + FILES.length + " setup files into content.json");
}

module.exports = { FILES, contentBundle, readShowcase };
