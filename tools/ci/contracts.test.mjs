// docs/contracts.md "The update feeds" must name what the feed carries and what the app reads.
// Keeps the document tied to tools/ci/policy.mjs (the writer) and crates/oxide-core/src/updates/package.rs (the reader).
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { UPDATER_PLATFORMS, buildUpdateFeed } from "./policy.mjs";

const doc = readFileSync(new URL("../../docs/contracts.md", import.meta.url), "utf8");
const reader = readFileSync(new URL("../../crates/oxide-core/src/updates/package.rs", import.meta.url), "utf8");

const missing = (names) => names.filter((name) => !doc.includes(`\`${name}\``));

test("the contracts doc names every platform key of the feed", () => {
  assert.deepEqual(missing(UPDATER_PLATFORMS.map(({ key }) => key)), []);
});

test("the contracts doc names every field buildUpdateFeed writes", () => {
  const signatures = Object.fromEntries(UPDATER_PLATFORMS.map(({ asset }) => [asset, "sig"]));
  const feed = buildUpdateFeed({ tag: "v1.2.3", repository: "getoxide/oxide", signatures, pubDate: "2026-01-01T00:00:00Z" });
  const entry = Object.values(feed.platforms)[0];
  assert.deepEqual(missing([...Object.keys(feed), ...Object.keys(entry)]), []);
});

test("the contracts doc names every field the app reads", () => {
  // The struct body, found by matching braces: a field attribute or a type with braces cannot cut it short.
  const body = (struct) => {
    const open = reader.indexOf("{", reader.search(new RegExp(`struct ${struct}\\b`)));
    assert.ok(open > 0, `struct ${struct} not found in updates/package.rs`);
    let depth = 0;
    for (let i = open; i < reader.length; i++) {
      if (reader[i] === "{") depth++;
      else if (reader[i] === "}" && --depth === 0) return reader.slice(open + 1, i);
    }
    assert.fail(`struct ${struct} has no closing brace`);
  };
  const fields = (struct) => [...body(struct).matchAll(/^\s*(?:pub )?(\w+):/gm)].map((m) => m[1]);
  const read = [...fields("FeedManifest"), ...fields("FeedPlatform")];
  assert.ok(read.includes("version") && read.includes("signature"));
  assert.deepEqual(missing(read), []);
});
