#!/usr/bin/env node
// Vendors the Material Icon Theme (https://github.com/material-extensions/vscode-material-icon-theme,
// MIT) into the bundle the Files view reads: crates/oxide-app/assets/file-icons/material-icons.json.gz.
//
// Usage: npm pack material-icon-theme@<version> && tar xzf material-icon-theme-<version>.tgz
//        node tools/vendor-file-icons.mjs ./package
//
// The bundle holds the theme's name, extension and folder mappings (dark and light) and the SVG of
// every icon they reference, and the theme's LICENSE, also copied to docs/licenses/material-icon-theme.txt.
import { readFileSync, writeFileSync, mkdirSync } from "node:fs";
import { dirname, join, relative, resolve, isAbsolute } from "node:path";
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
// MIT asks for the notice in every copy, so the bundle carries it into the app binary too.
const license = readFileSync(join(pkg, "LICENSE"), "utf8");
const bundle = { version, license, file: manifest.file, folder: manifest.folder, folderExpanded: manifest.folderExpanded, light: {} };
for (const key of MAPS) {
  bundle[key] = sorted(manifest[key]);
  bundle.light[key] = sorted(manifest.light?.[key]);
  for (const icon of [...Object.values(bundle[key]), ...Object.values(bundle.light[key])]) used.add(icon);
}

bundle.icons = {};
for (const icon of [...used].sort()) {
  const definition = manifest.iconDefinitions[icon];
  if (!definition) throw new Error(`icon ${icon} is mapped but not defined`);
  const dist = join(pkg, "dist");
  const path = resolve(dist, definition.iconPath);
  const inside = relative(pkg, path);
  if (inside.startsWith("..") || isAbsolute(inside) || !path.endsWith(".svg")) {
    throw new Error(`icon ${icon} points outside the package: ${definition.iconPath}`);
  }
  bundle.icons[icon] = readFileSync(path, "utf8").trim();
}

const out = join(root, "crates/oxide-app/assets/file-icons/material-icons.json.gz");
mkdirSync(dirname(out), { recursive: true });
const gz = gzipSync(Buffer.from(JSON.stringify(bundle)), { level: 9 });
writeFileSync(out, gz);
writeFileSync(join(root, "docs/licenses/material-icon-theme.txt"), license);
console.log(`material-icon-theme ${version}: ${used.size} icons, ${gz.length} bytes -> ${out}`);
