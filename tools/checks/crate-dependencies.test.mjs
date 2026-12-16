import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { test } from "node:test";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { findForbiddenDependencies } from "./crate-dependencies.mjs";

const script = fileURLToPath(new URL("./crate-dependencies.mjs", import.meta.url));

// A temporary workspace of empty crates. `crates` maps a name to the TOML after its `[package]`
// table. `cargo metadata --no-deps` resolves nothing, so registry dependencies need no network.
function workspace(t, crates) {
  const root = mkdtempSync(join(tmpdir(), "oxide-crate-dependencies-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const file = (path, text) => {
    mkdirSync(dirname(join(root, path)), { recursive: true });
    writeFileSync(join(root, path), text);
  };
  file("Cargo.toml", `[workspace]\nresolver = "3"\nmembers = ["crates/*"]\n`);
  for (const [name, manifest] of Object.entries(crates)) {
    file(`crates/${name}/Cargo.toml`, `[package]\nname = "${name}"\nversion = "0.0.0"\nedition = "2024"\n${manifest}`);
    file(`crates/${name}/src/lib.rs`, "");
  }
  return root;
}

const uses = (...names) =>
  `[dependencies]\n${names.map((name) => (name.startsWith("gpui") ? `${name} = "1"` : `${name} = { path = "../${name}" }`)).join("\n")}\n`;
const forbidden = (root) => findForbiddenDependencies(root).map(({ crate, dependency }) => `${crate} -> ${dependency}`);

// The structure ADR-0036 describes.
const TARGET = {
  "oxide-platform": "",
  "oxide-core": uses("oxide-platform"),
  "oxide-code": uses("oxide-core"),
  "oxide-ui": uses("oxide-code", "gpui-kit"),
  "oxide-terminal-ui": uses("oxide-ui", "oxide-core", "gpui-kit"),
  "oxide-code-ui": uses("oxide-ui", "oxide-code", "gpui-kit"),
  "oxide-app": uses("oxide-ui", "oxide-terminal-ui", "oxide-code-ui", "gpui-kit"),
};

test("the target structure passes", (t) => {
  assert.deepEqual(forbidden(workspace(t, TARGET)), []);
});

test("only *-ui crates and oxide-app may depend on the UI framework", (t) => {
  const root = workspace(t, { ...TARGET, "oxide-core": uses("oxide-platform", "gpui-kit"), "oxide-code": uses("gpui") });
  assert.deepEqual(forbidden(root), ["oxide-code -> gpui", "oxide-core -> gpui-kit"]);
});

test("a UI dependency counts in every dependency table and under another name", (t) => {
  const root = workspace(t, {
    "oxide-platform": `[dev-dependencies]\ngpui-kit = "1"\n`,
    "oxide-core": `[build-dependencies]\nkit = { package = "gpui-kit", version = "1" }\n`,
    "oxide-code": `[target.'cfg(windows)'.dependencies]\ngpui-kit = "1"\n`,
  });
  assert.deepEqual(forbidden(root), ["oxide-code -> gpui-kit", "oxide-core -> gpui-kit", "oxide-platform -> gpui-kit"]);
});

test("a capability UI crate may not depend on a sibling or on the shell", (t) => {
  const root = workspace(t, {
    ...TARGET,
    "oxide-terminal-ui": uses("oxide-ui", "oxide-code-ui"),
    "oxide-footer-ui": `[dev-dependencies]\noxide-app = { path = "../oxide-app" }\n`,
  });
  assert.deepEqual(forbidden(root), ["oxide-footer-ui -> oxide-app", "oxide-terminal-ui -> oxide-code-ui"]);
});

test("the UI foundation may not depend on a capability or on the shell", (t) => {
  const root = workspace(t, { "oxide-ui": uses("oxide-code-ui", "oxide-app"), "oxide-code-ui": "", "oxide-app": "" });
  assert.deepEqual(forbidden(root), ["oxide-ui -> oxide-app", "oxide-ui -> oxide-code-ui"]);
});

test("a UI-free crate may not depend on a UI crate or on the shell", (t) => {
  const root = workspace(t, { "oxide-code": uses("oxide-ui", "oxide-app"), "oxide-ui": "", "oxide-app": "" });
  assert.deepEqual(forbidden(root), ["oxide-code -> oxide-app", "oxide-code -> oxide-ui"]);
});

test("the message names the crate, the forbidden dependency and the rule", (t) => {
  const root = workspace(t, { "oxide-core": uses("gpui-kit") });
  const [{ message }] = findForbiddenDependencies(root);
  assert.match(message, /^crates\/oxide-core\/Cargo\.toml: oxide-core must not depend on gpui-kit: .*ADR-0036/);
});

test("a workspace Cargo cannot read fails instead of passing", (t) => {
  const root = workspace(t, { "oxide-core": "[dependencies\n" });
  assert.throws(() => findForbiddenDependencies(root), /cargo metadata/);
});

test("the repository's own workspace passes", () => {
  assert.deepEqual(findForbiddenDependencies(fileURLToPath(new URL("../../", import.meta.url))), []);
  const run = spawnSync(process.execPath, [script], { encoding: "utf8" });
  assert.equal(run.status, 0, run.stderr);
});
