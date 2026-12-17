// How long Oxide takes to build, in the development profile (issue #880).
//
//   node tools/build-times.mjs
//
// Prints a Markdown table row: a clean build of the app, then the median of three incremental
// rebuilds after a change to each file in SCENARIOS. Run it on an idle machine. It builds in
// `target/build-times/` (under CARGO_TARGET_DIR when set), which it empties first and removes
// at the end, so the normal build cache is untouched. The change is a small unused function
// appended to the file and removed after each build, also when the run fails or is interrupted.
import { spawn, spawnSync } from "node:child_process";
import { existsSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

/** The files changed to time a rebuild, one per column. Update the path when a file moves. */
export const SCENARIOS = [
  { column: "Surface drawing", file: "crates/oxide-github-ui/src/pull_requests/surface/list_view.rs" },
  { column: "Terminal drawing", file: "crates/oxide-app/src/terminal/grid_element.rs" },
  { column: "Core", file: "crates/oxide-core/src/lib.rs" },
];
const RUNS = 3;
const PROBE = "oxide_build_time_probe";

// A different function every time, so the compiler cannot reuse an earlier result.
const probe = (number) => `\n#[allow(dead_code)]\nfn ${PROBE}_${number}() -> u32 {\n    ${number}\n}\n`;

async function withProbe(path, number, run) {
  const added = probe(number);
  writeFileSync(path, readFileSync(path, "utf8") + added);
  try {
    return await run();
  } finally {
    // Take out only what was added: the file may have been edited during the build.
    writeFileSync(path, readFileSync(path, "utf8").replace(added, ""));
  }
}

/**
 * Times a clean `build(targetDir)`, then for each scenario the median of three builds that each
 * follow a change to its file. Times are in seconds; `now` is in milliseconds.
 */
export async function measureBuildTimes({ root, targetDir, scenarios = SCENARIOS, build, now = () => performance.now() }) {
  for (const { file } of scenarios) {
    const path = join(root, file);
    if (!existsSync(path)) throw new Error(`${file} does not exist. Point SCENARIOS in tools/build-times.mjs at where it moved.`);
    if (readFileSync(path, "utf8").includes(PROBE)) {
      throw new Error(`${file} still holds a ${PROBE} function from a run that was killed. Remove it first.`);
    }
  }
  const timed = async () => {
    const start = now();
    await build(targetDir);
    return (now() - start) / 1000;
  };
  const remove = () => rmSync(targetDir, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
  remove();
  try {
    const clean = await timed();
    const incremental = [];
    let number = 0;
    for (const [index, { file }] of scenarios.entries()) {
      // Untimed: compile the previous file's restored source, so this scenario changes one file.
      if (index > 0) await build(targetDir);
      const times = [];
      for (let run = 0; run < RUNS; run++) times.push(await withProbe(join(root, file), ++number, timed));
      incremental.push(times.sort((a, b) => a - b)[Math.floor(RUNS / 2)]);
    }
    return { clean, incremental };
  } finally {
    remove();
  }
}

/** The result as a Markdown table with one row. */
export function markdownTable({ date, commit, clean, incremental }, scenarios = SCENARIOS) {
  const line = (cells) => `| ${cells.join(" | ")} |`;
  const header = ["Date", "Commit", "Clean build", ...scenarios.map(({ column }) => column)];
  const seconds = [clean, ...incremental].map((value) => `${value.toFixed(1)} s`);
  return [line(header), line(header.map(() => "---")), line([date, commit, ...seconds])].join("\n");
}

// Runs Cargo with its output on stderr, so stdout holds only the table.
function cargo(args, { cwd, env, signal }) {
  return new Promise((done, fail) => {
    signal.throwIfAborted();
    const child = spawn("cargo", args, { cwd, env, signal, stdio: ["ignore", 2, 2] });
    let failure;
    child.on("error", (error) => (failure = error));
    // Settle only once Cargo has exited, so nothing is restored or removed under it.
    child.on("close", (code, killedBy) => {
      if (signal.aborted) fail(new Error("Interrupted."));
      else if (failure || code !== 0) fail(new Error(`cargo ${args.join(" ")} failed: ${failure?.message ?? killedBy ?? `exit ${code}`}`));
      else done();
    });
  });
}

function commitOf(root) {
  const git = (...args) => {
    const run = spawnSync("git", args, { cwd: root, encoding: "utf8" });
    if (run.status !== 0) throw new Error(`git ${args.join(" ")} failed: ${run.error?.message ?? run.stderr}`);
    return run.stdout.trim();
  };
  return git("rev-parse", "--short", "HEAD") + (git("status", "--porcelain") ? "-dirty" : "");
}

async function main() {
  const root = fileURLToPath(new URL("../", import.meta.url));
  const controller = new AbortController();
  // Handling the signal keeps Node alive until the changed file is restored.
  for (const name of ["SIGINT", "SIGTERM", "SIGHUP"]) process.on(name, () => controller.abort());
  const targetDir = resolve(root, process.env.CARGO_TARGET_DIR ?? "target", "build-times");
  // A compiler cache would answer the clean build; the dev profile decides what is incremental.
  const env = { ...process.env, CARGO_TARGET_DIR: targetDir, RUSTC_WRAPPER: "" };
  delete env.CARGO_INCREMENTAL;
  const run = (args) => cargo(args, { cwd: root, env, signal: controller.signal });

  const commit = commitOf(root);
  await run(["fetch", "--locked"]); // Downloads are not build time.
  const times = await measureBuildTimes({ root, targetDir, build: () => run(["build", "--locked", "-p", "oxide-app"]) });
  console.log(markdownTable({ date: new Date().toISOString().slice(0, 10), commit, ...times }));
}

if (process.argv[1] && realpathSync(process.argv[1]) === realpathSync(fileURLToPath(import.meta.url))) {
  main().catch((error) => {
    console.error(error.message);
    process.exitCode = 1;
  });
}
