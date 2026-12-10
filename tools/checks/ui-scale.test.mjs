import assert from "node:assert/strict";
import { test } from "node:test";
import { findOffScale } from "./ui-scale.mjs";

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
