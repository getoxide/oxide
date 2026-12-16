import assert from "node:assert/strict";
import { test } from "node:test";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { markdownTable, measureBuildTimes } from "./build-times.mjs";

const SCENARIOS = [
  { column: "Surface drawing", file: "crates/app/src/surface.rs" },
  { column: "Core", file: "crates/core/src/lib.rs" },
];
const SOURCE = "pub fn draw() {}\r\n";

function repo(t) {
  const root = mkdtempSync(join(tmpdir(), "oxide-build-times-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  for (const { file } of SCENARIOS) {
    mkdirSync(dirname(join(root, file)), { recursive: true });
    writeFileSync(join(root, file), SOURCE);
  }
  mkdirSync(join(root, "target/debug"), { recursive: true });
  writeFileSync(join(root, "target/debug/keep"), "");
  return root;
}

const read = (root) => SCENARIOS.map(({ file }) => readFileSync(join(root, file), "utf8"));
const changed = (root) => SCENARIOS.filter((_, index) => read(root)[index] !== SOURCE).map(({ file }) => file);
const targetDir = (root) => join(root, "target/build-times");

// A build that takes the next of `seconds` on a fake clock and records what it saw.
function fakeBuild(root, seconds = [], during = () => {}) {
  const seen = [];
  let time = 0;
  return {
    seen,
    now: () => time,
    build: async (target) => {
      seen.push({ changed: changed(root), sources: read(root), target });
      mkdirSync(target, { recursive: true });
      during(seen.length);
      time += (seconds[seen.length - 1] ?? 0) * 1000;
    },
  };
}

const measure = (root, fake) => measureBuildTimes({ root, targetDir: targetDir(root), scenarios: SCENARIOS, ...fake });

test("reports the clean build and, per file, the median of three rebuilds that changed only it", async (t) => {
  const root = repo(t);
  // Clean, three Surface rebuilds, the untimed rebuild that settles the tree, three Core rebuilds.
  const fake = fakeBuild(root, [300, 9, 1, 5, 100, 20, 40, 30]);
  assert.deepEqual(await measure(root, fake), { clean: 300, incremental: [5, 30] });
  const [surface, core] = SCENARIOS.map(({ file }) => [file]);
  assert.deepEqual(fake.seen.map((build) => build.changed), [[], surface, surface, surface, [], core, core, core]);
  assert.equal(new Set(fake.seen.map((build) => build.sources.join())).size, 7, "every timed rebuild compiles a new change");
});

test("starts from an empty measurement directory, removes it, and leaves the rest of target/", async (t) => {
  const root = repo(t);
  mkdirSync(targetDir(root), { recursive: true });
  writeFileSync(join(targetDir(root), "stale"), "");
  const fake = fakeBuild(root, [], (count) => count === 1 && assert.ok(!existsSync(join(targetDir(root), "stale"))));
  await measure(root, fake);
  assert.ok(fake.seen.every((build) => build.target === targetDir(root)));
  assert.ok(!existsSync(targetDir(root)));
  assert.ok(existsSync(join(root, "target/debug/keep")));
});

test("a file to change that is missing fails before anything is built", async (t) => {
  const root = repo(t);
  rmSync(join(root, SCENARIOS[1].file));
  const fake = { build: async () => assert.fail("built"), now: () => 0 };
  await assert.rejects(measure(root, fake), /crates\/core\/src\/lib\.rs.*SCENARIOS/);
});

test("a failed or interrupted rebuild restores the changed file", async (t) => {
  const root = repo(t);
  const fake = fakeBuild(root, [], (count) => {
    if (count === 2) throw new Error("interrupted");
  });
  await assert.rejects(measure(root, fake), /interrupted/);
  assert.deepEqual(changed(root), []);
  assert.ok(!existsSync(targetDir(root)));
});

test("restoring keeps an edit made while the build ran", async (t) => {
  const root = repo(t);
  const path = join(root, SCENARIOS[0].file);
  const fake = fakeBuild(root, [], (count) => {
    if (count === 2) writeFileSync(path, `// mine\n${readFileSync(path, "utf8")}`);
  });
  await measure(root, fake);
  assert.equal(readFileSync(path, "utf8"), `// mine\n${SOURCE}`);
});

test("a change left behind by a killed run is refused", async (t) => {
  const root = repo(t);
  writeFileSync(join(root, SCENARIOS[0].file), "fn oxide_build_time_probe_1() {}\n");
  await assert.rejects(measure(root, fakeBuild(root)), /surface\.rs.*killed/);
});

test("prints one Markdown row with the date and commit", () => {
  const row = { date: "2026-12-16", commit: "85c0131", clean: 301.26, incremental: [5, 12.04] };
  assert.equal(markdownTable(row, SCENARIOS), [
    "| Date | Commit | Clean build | Surface drawing | Core |",
    "| --- | --- | --- | --- | --- |",
    "| 2026-12-16 | 85c0131 | 301.3 s | 5.0 s | 12.0 s |",
  ].join("\n"));
});
