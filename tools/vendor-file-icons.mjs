#!/usr/bin/env node
// Vendors the Material Icon Theme (https://github.com/material-extensions/vscode-material-icon-theme,
// MIT) into the bundle the Files view reads: crates/oxide-app/assets/file-icons/material-icons.json.gz.
//
// Usage: npm pack material-icon-theme && tar xzf material-icon-theme-*.tgz
//        node tools/vendor-file-icons.mjs ./package
//
// The bundle holds the theme's name, extension and folder mappings (dark and light) and the SVG of
// every icon they reference. The theme's LICENSE is copied to docs/licenses/material-icon-theme.txt.
import { readFileSync, writeFileSync, mkdirSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { gzipSync } from "node:zlib";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const pkgDir = process.argv[2];
if (!pkgDir) {
  console.error("usage: node tools/vendor-file-icons.mjs <unpacked material-icon-theme package>");
  process.exit(2);
}
const pkg = resolve(pkgDir);
const { version } = JSON.parse(readFileSync(join(pkg, "package.json"), "utf8"));
const manifest = JSON.parse(readFileSync(join(pkg, "dist/material-icons.json"), "utf8"));

const MAPS = ["fileExtensions", "fileNames", "folderNames", "folderNamesExpanded"];
const sorted = (map = {}) => Object.fromEntries(Object.entries(map).sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0)));

const used = new Set([manifest.file, manifest.folder, manifest.folderExpanded]);
const bundle = { version, file: manifest.file, folder: manifest.folder, folderExpanded: manifest.folderExpanded, light: {} };
for (const key of MAPS) {
  bundle[key] = sorted(manifest[key]);
  bundle.light[key] = sorted(manifest.light?.[key]);
  for (const icon of [...Object.values(bundle[key]), ...Object.values(bundle.light[key])]) used.add(icon);
}

bundle.icons = {};
for (const icon of [...used].sort()) {
  const definition = manifest.iconDefinitions[icon];
  if (!definition) throw new Error(`icon ${icon} is mapped but not defined`);
  bundle.icons[icon] = readFileSync(join(pkg, "dist", definition.iconPath), "utf8").trim();
}

const out = join(root, "crates/oxide-app/assets/file-icons/material-icons.json.gz");
mkdirSync(dirname(out), { recursive: true });
const gz = gzipSync(Buffer.from(JSON.stringify(bundle)), { level: 9 });
writeFileSync(out, gz);
writeFileSync(join(root, "docs/licenses/material-icon-theme.txt"), readFileSync(join(pkg, "LICENSE"), "utf8"));
console.log(`material-icon-theme ${version}: ${used.size} icons, ${gz.length} bytes -> ${out}`);
