import assert from "node:assert/strict";
import { test } from "node:test";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { findDuplicateAdrNumbers } from "./adr-numbers.mjs";

function repo(t, names) {
  const root = mkdtempSync(join(tmpdir(), "oxide-adr-numbers-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  mkdirSync(join(root, "docs/adr"), { recursive: true });
  for (const name of names) writeFileSync(join(root, "docs/adr", name), "# Title\n");
  return root;
}

test("unique numbers pass", (t) => {
  const root = repo(t, ["0001-a.md", "0002-b.md", "README.md"]);
  assert.deepEqual(findDuplicateAdrNumbers(root), []);
});

test("two files sharing a number fail, naming both", (t) => {
  const root = repo(t, ["0025-native-packaging.md", "0025-sidebar.md", "0026-c.md"]);
  assert.deepEqual(findDuplicateAdrNumbers(root), [{ number: "0025", files: ["0025-native-packaging.md", "0025-sidebar.md"] }]);
});

test("files that are not numbered ADRs are ignored", (t) => {
  const root = repo(t, ["README.md", "notes.md", "0001-a.txt"]);
  assert.deepEqual(findDuplicateAdrNumbers(root), []);
});

test("a missing docs/adr folder fails instead of passing", (t) => {
  const root = mkdtempSync(join(tmpdir(), "oxide-adr-numbers-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  assert.throws(() => findDuplicateAdrNumbers(root));
});

test("the repository's own ADR numbers are unique", () => {
  assert.deepEqual(findDuplicateAdrNumbers(fileURLToPath(new URL("../../", import.meta.url))), []);
});
