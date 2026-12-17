// ADR-0036: workspace crate dependencies point one way.
//
//   node tools/checks/crate-dependencies.mjs
//
// The layers, lowest first: UI-free crates (`oxide-platform`, `oxide-core`, capability crates
// such as `oxide-code`), the UI foundation `oxide-ui`, the capability UI crates (`*-ui`) and
// the shell `oxide-app`. A crate's layer follows from its name:
//
// - only `*-ui` crates and `oxide-app` depend on the UI framework (`gpui-kit`, `gpui*`);
// - a capability UI crate depends on no other UI crate than `oxide-ui`, and not on the shell;
// - `oxide-ui` depends on no capability UI crate and not on the shell;
// - a UI-free crate depends on no UI crate and not on the shell.
//
// Every dependency table counts (normal, dev, build, per target, renamed). The manifests are read
// through `cargo metadata --no-deps`, which resolves nothing and needs no network. Cargo itself
// refuses dependency cycles.
import { spawnSync } from "node:child_process";
import { realpathSync } from "node:fs";
import { relative, sep } from "node:path";
import { fileURLToPath } from "node:url";

export const SHELL = "oxide-app";
export const FOUNDATION = "oxide-ui";

const isFramework = (name) => name === "gpui" || /^gpui[-_]/.test(name);
const isUiCrate = (name) => name.endsWith("-ui");

// Why `crate` may not depend on `dependency`, or undefined when it may.
function violation(crate, dependency, members) {
  if (isFramework(dependency)) {
    return isUiCrate(crate) || crate === SHELL ? undefined : `only *-ui crates and ${SHELL} may depend on the UI framework`;
  }
  if (crate === SHELL || !members.has(dependency) || !(isUiCrate(dependency) || dependency === SHELL)) return undefined;
  if (crate === FOUNDATION) return "the UI foundation must not depend on a capability or on the shell";
  if (!isUiCrate(crate)) return "a UI-free crate must not depend on a UI crate or on the shell";
  return dependency === FOUNDATION ? undefined : `a capability UI crate depends only on ${FOUNDATION} and UI-free crates`;
}

function workspacePackages(root) {
  const run = spawnSync("cargo", ["metadata", "--no-deps", "--format-version", "1"], {
    cwd: root, encoding: "utf8", maxBuffer: 64 * 1024 * 1024,
  });
  // A workspace that cannot be read must fail the check, not pass it.
  if (run.status !== 0) throw new Error(`cargo metadata failed: ${run.error?.message ?? run.stderr}`);
  return JSON.parse(run.stdout);
}

/** Every dependency that goes the wrong way, as `{ crate, dependency, manifest, message }`, sorted. */
export function findForbiddenDependencies(root) {
  const { packages, workspace_root: workspaceRoot } = workspacePackages(root);
  const members = new Set(packages.map(({ name }) => name));
  const found = new Map();
  for (const { name: crate, manifest_path: path, dependencies } of packages) {
    const manifest = relative(workspaceRoot, path).split(sep).join("/");
    for (const { name: dependency } of dependencies) {
      const reason = violation(crate, dependency, members);
      if (!reason) continue;
      const message = `${manifest}: ${crate} must not depend on ${dependency}: ${reason}. See ADR-0036.`;
      found.set(`${crate}\n${dependency}`, { crate, dependency, manifest, message });
    }
  }
  return [...found.keys()].sort().map((key) => found.get(key));
}

// Compare real paths: run through a symlinked folder, argv[1] and the module URL differ, and a
// plain comparison would skip the check and exit 0.
const isMain = () => {
  try {
    return realpathSync(process.argv[1]) === realpathSync(fileURLToPath(import.meta.url));
  } catch {
    return false;
  }
};

if (isMain()) {
  const root = fileURLToPath(new URL("../../", import.meta.url));
  const forbidden = findForbiddenDependencies(root);
  for (const { manifest, message } of forbidden) {
    console.error(process.env.GITHUB_ACTIONS === "true" ? `::error file=${manifest}::${message}` : message);
  }
  if (forbidden.length === 0) console.log("Every crate dependency points the right way.");
  process.exitCode = forbidden.length === 0 ? 0 : 1;
}
