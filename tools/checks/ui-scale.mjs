// ADR-0030: spacing, text sizes and corner radii stay on the UI scale.
//
//   node tools/checks/ui-scale.mjs                   fails when a file has more off-scale values than its baseline
//   node tools/checks/ui-scale.mjs --write-baseline  lowers the baseline after a screen moved onto the scale
//
// Scans the app's Rust sources for literal lengths given to spacing (padding, margin, gap),
// text size and corner radius, as `px(N)`, `rems(N)` or a GPUI shorthand such as `.gap_1p5()`.
// Lengths are compared in pixels at the default UI font (1 rem = 16 px). A length named by a
// token (`crate::theme::scale`) is not a literal, so it always passes.
import { readdirSync, readFileSync, writeFileSync } from "node:fs";
import { join, relative, sep } from "node:path";
import { fileURLToPath } from "node:url";

/** The sources scanned: the app's UI code. */
export const SCANNED = "crates/oxide-app/src";
export const BASELINE_FILE = "tools/checks/ui-scale-baseline.json";

/** The scale, in pixels at the default UI font. 0 is "none" and always allowed. */
export const SCALE = {
  spacing: [0, 2, 4, 8, 12, 16, 24, 32],
  text: [12, 14, 16, 18, 20],
  radius: [0, 4, 6, 8, 9999],
};

const TEXT_SHORTHAND = { xs: 12, sm: 14, base: 16, lg: 18, xl: 20, "2xl": 24, "3xl": 30, "4xl": 36, "5xl": 48, "6xl": 60 };
const RADIUS_SHORTHAND = { none: 0, xs: 2, sm: 4, md: 6, lg: 8, xl: 12, "2xl": 16, "3xl": 24, full: 9999 };
const CORNER = String.raw`(?:_(?:t|b|l|r|tl|tr|bl|br))?`;

const SPACING_METHOD = String.raw`(?:p|px|py|pt|pb|pl|pr|m|mx|my|mt|mb|ml|mr|gap|gap_x|gap_y)`;
const LENGTH = String.raw`(px|rems)\(\s*(-?\d+(?:\.\d*)?)\s*\)`;
// A GPUI shorthand: `_3` is 0.75 rem, `_1p5` is 0.375 rem, `_px` is 1 px.
const SHORTHAND = String.raw`(?:neg_)?(\d+(?:p5)?|px)`;

const toPixels = (unit, number) => (unit === "rems" ? Number(number) * 16 : Number(number));
const shorthandPixels = (suffix) => (suffix === "px" ? 1 : Number(suffix.replace("p5", ".5")) * 4);

// Blank comments and string literals, keeping line numbers.
function strip(source) {
  return source
    .replace(/\/\*[\s\S]*?\*\//g, (block) => block.replace(/[^\n]/g, " "))
    .replace(/\/\/.*$/gm, "")
    .replace(/"(?:[^"\\\n]|\\.)*"/g, '""');
}

const lineOf = (text, index) => text.slice(0, index).split("\n").length;

/** Every literal length off the scale in one Rust source, as `{ line, kind, value }` (value in px). */
export function findOffScale(source) {
  const text = strip(source);
  const found = [];
  const check = (kind, index, value) => {
    if (!SCALE[kind].includes(Math.abs(value))) found.push({ index, line: lineOf(text, index), kind, value: Math.abs(value) });
  };
  for (const match of text.matchAll(new RegExp(String.raw`\.${SPACING_METHOD}\(\s*${LENGTH}\s*\)`, "g"))) {
    check("spacing", match.index, toPixels(match[1], match[2]));
  }
  for (const match of text.matchAll(new RegExp(String.raw`\.${SPACING_METHOD}_${SHORTHAND}\(\)`, "g"))) {
    check("spacing", match.index, shorthandPixels(match[1]));
  }
  for (const match of text.matchAll(new RegExp(String.raw`\.text_size\(\s*${LENGTH}\s*\)`, "g"))) {
    check("text", match.index, toPixels(match[1], match[2]));
  }
  for (const match of text.matchAll(/\.text_(xs|sm|base|lg|xl|[2-6]xl)\(\)/g)) {
    check("text", match.index, TEXT_SHORTHAND[match[1]]);
  }
  for (const match of text.matchAll(new RegExp(String.raw`\.rounded${CORNER}\(\s*${LENGTH}\s*\)`, "g"))) {
    check("radius", match.index, toPixels(match[1], match[2]));
  }
  for (const match of text.matchAll(new RegExp(String.raw`\.rounded${CORNER}_(none|xs|sm|md|lg|xl|2xl|3xl|full)\(\)`, "g"))) {
    check("radius", match.index, RADIUS_SHORTHAND[match[1]]);
  }
  return found.sort((a, b) => a.index - b.index).map(({ line, kind, value }) => ({ line, kind, value }));
}

function* rustFiles(directory) {
  // A directory that cannot be read must fail the check, not pass it.
  for (const entry of readdirSync(directory, { withFileTypes: true })) {
    if (entry.isDirectory()) yield* rustFiles(join(directory, entry.name));
    else if (entry.name.endsWith(".rs")) yield join(directory, entry.name);
  }
}

/** Every app source with off-scale values, as `{ [file]: [{ line, kind, value }] }`, files in path order. */
export function scanOffScale(root) {
  const files = {};
  for (const path of [...rustFiles(join(root, SCANNED))].sort()) {
    const found = findOffScale(readFileSync(path, "utf8"));
    if (found.length > 0) files[relative(root, path).split(sep).join("/")] = found;
  }
  return files;
}

/**
 * Compares counts to the baseline. `grew` lists files above their allowance (a file not in the
 * baseline allows none); `shrunk` lists files whose entry must be lowered or removed.
 */
export function compareBaseline(scanned, baseline) {
  const grew = [];
  const shrunk = [];
  for (const [file, found] of Object.entries(scanned)) {
    const allowed = baseline[file] ?? 0;
    if (found.length > allowed) grew.push({ file, allowed, found: found.length, values: found });
  }
  for (const [file, allowed] of Object.entries(baseline)) {
    const count = scanned[file]?.length ?? 0;
    if (count < allowed) shrunk.push({ file, allowed, found: count });
  }
  return { grew, shrunk };
}

const HOW_TO_FIX =
  "Use the tokens in crates/oxide-app/src/theme/scale.rs: spacing 2/4/8/12/16/24/32 px, text 12/14/16/18/20 px, radii 4/6/8 px or fully round. A value off the scale needs a reason in review. See ADR-0030.";

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const root = fileURLToPath(new URL("../../", import.meta.url));
  const github = process.env.GITHUB_ACTIONS === "true";
  const report = (message, file, line) => console.error(github && file ? `::error file=${file}${line ? `,line=${line}` : ""}::${message}` : message);
  const scanned = scanOffScale(root);
  const baseline = JSON.parse(readFileSync(join(root, BASELINE_FILE), "utf8"));

  if (process.argv.includes("--write-baseline")) {
    const { grew } = compareBaseline(scanned, baseline);
    for (const { file, allowed, found } of grew) {
      console.error(`${file} has ${found} off-scale values, above its baseline of ${allowed}. The baseline only shrinks: use the scale tokens.`);
    }
    if (grew.length > 0) process.exit(1);
    const next = Object.fromEntries(Object.entries(scanned).map(([file, found]) => [file, found.length]));
    writeFileSync(join(root, BASELINE_FILE), `${JSON.stringify(next, null, 2)}\n`);
    console.log(`Baseline written: ${Object.keys(next).length} files, ${Object.values(next).reduce((sum, count) => sum + count, 0)} off-scale values.`);
    process.exit(0);
  }

  const { grew, shrunk } = compareBaseline(scanned, baseline);
  for (const { file, allowed, found, values } of grew) {
    for (const { line, kind, value } of values) {
      report(`${file}:${line}: ${kind} ${value} px is off the UI scale (${found} in this file, baseline ${allowed}). ${HOW_TO_FIX}`, file, line);
    }
  }
  for (const { file, allowed, found } of shrunk) {
    report(`${file} now has ${found} off-scale values, below its baseline of ${allowed}. Lower the baseline so it cannot grow back: node tools/checks/ui-scale.mjs --write-baseline`, BASELINE_FILE);
  }
  const failed = grew.length > 0 || shrunk.length > 0;
  if (!failed) console.log("Spacing, text sizes and radii stay on the UI scale (or within the baseline).");
  process.exitCode = failed ? 1 : 0;
}
