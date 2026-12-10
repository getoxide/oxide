// ADR-0030: spacing, text sizes and corner radii stay on the UI scale.
//
//   node tools/checks/ui-scale.mjs                   fails when a file has more off-scale values than its baseline
//   node tools/checks/ui-scale.mjs --write-baseline  lowers the baseline after a screen moved onto the scale
//
// Scans the app's Rust sources for literal lengths given to spacing (padding, margin, gap),
// text size and corner radius, as `px(N)`, `rems(N)` or a GPUI shorthand such as `.gap_1p5()`.
// Lengths are compared in pixels at the default UI font (1 rem = 16 px). A length named by a
// token (`crate::theme::scale`) is not a literal, so it always passes.
import { fileURLToPath } from "node:url";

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
