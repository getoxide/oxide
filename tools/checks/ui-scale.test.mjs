import assert from "node:assert/strict";
import { test } from "node:test";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { compareBaseline, findOffScale, scanOffScale } from "./ui-scale.mjs";

function repo(t, files) {
  const root = mkdtempSync(join(tmpdir(), "oxide-ui-scale-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  for (const [path, text] of Object.entries(files)) {
    mkdirSync(dirname(join(root, path)), { recursive: true });
    writeFileSync(join(root, path), text);
  }
  return root;
}

const found = (source) => findOffScale(source).map(({ line, kind, value }) => `${line}:${kind}:${value}`);

test("spacing off the 2/4/8/12/16/24/32 px scale is found, in pixels and in shorthands", () => {
  const source = [
    ".p(px(8.0))",
    ".gap(px(6.0))",
    ".px(px(10.))",
    ".gap_1p5()",
    ".p_3()",
    ".mt_5()",
    ".py_0p5()",
    ".gap(rems(0.375))",
    ".ml(px(14.0)).my(px(2.0))",
  ].join("\n");
  assert.deepEqual(found(source), ["2:spacing:6", "3:spacing:10", "4:spacing:6", "6:spacing:20", "8:spacing:6", "9:spacing:14"]);
});

test("text off 12/14/16/18/20 px and radii off 4/6/8 px are found; full round passes", () => {
  const source = [
    ".text_size(px(13.0))",
    ".text_size(px(14.0)).text_xs().text_xl()",
    ".text_2xl()",
    ".rounded(px(6.0)).rounded_full().rounded_md()",
    ".rounded(px(3.0))",
    ".rounded_xs()",
    ".rounded_t_xl()",
    ".rounded_tl(px(10.0))",
  ].join("\n");
  assert.deepEqual(found(source), ["1:text:13", "3:text:24", "5:radius:3", "6:radius:2", "7:radius:12", "8:radius:10"]);
});

test("comments, strings and named tokens are not literals", () => {
  const source = [
    "// .gap(px(6.0))",
    'let s = ".p(px(5.0))";',
    ".gap(scale::space::SM).text_size(scale::text::SM).rounded(cx.theme().radius)",
    "/* .rounded_xs() */",
  ].join("\n");
  assert.deepEqual(found(source), []);
});

test("only the app's sources are scanned", (t) => {
  const root = repo(t, {
    "crates/oxide-app/src/workspace/shell.rs": ".gap(px(6.0))\n.p(px(8.0))\n",
    "crates/oxide-app/src/theme/scale.rs": ".p(px(8.0))\n",
    "crates/oxide-core/src/lib.rs": ".gap(px(6.0))\n",
    "crates/oxide-app/tests/ui.rs": ".gap(px(6.0))\n",
  });
  assert.deepEqual(Object.keys(scanOffScale(root)), ["crates/oxide-app/src/workspace/shell.rs"]);
});

test("an off-scale value in a file outside the baseline fails, and the baseline only shrinks", () => {
  const scanned = {
    "crates/oxide-app/src/workspace/shell.rs": [{ line: 3, kind: "spacing", value: 6 }],
    "crates/oxide-app/src/issues/mod.rs": [{ line: 9, kind: "text", value: 13 }],
  };
  const { grew, shrunk } = compareBaseline(scanned, {
    "crates/oxide-app/src/workspace/shell.rs": 1,
    "crates/oxide-app/src/settings/mod.rs": 4,
  });
  assert.deepEqual(grew.map(({ file, allowed, found }) => [file, allowed, found]), [["crates/oxide-app/src/issues/mod.rs", 0, 1]]);
  assert.deepEqual(shrunk.map(({ file, allowed, found }) => [file, allowed, found]), [["crates/oxide-app/src/settings/mod.rs", 4, 0]]);
});

test("a file that gains a value above its baseline fails", () => {
  const scanned = { "crates/oxide-app/src/a.rs": [{ line: 1, kind: "spacing", value: 6 }, { line: 2, kind: "spacing", value: 10 }] };
  const { grew } = compareBaseline(scanned, { "crates/oxide-app/src/a.rs": 1 });
  assert.equal(grew.length, 1);
});
