import { execFileSync } from "node:child_process";
import assert from "node:assert/strict";
import { existsSync, readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { describe, test } from "node:test";
import { fileURLToPath } from "node:url";
import { generateMinisignKeypair, signUpdaterPackage } from "./minisign.mjs";
import {
  bumpVersion, checkPrTitle, checkPrerelease, checkReleaseVersion, commandLine, dependabotDecision, evaluateGate, lanesFor, PATH_RULES,
  ADVISORY_SCANS, downloadsSection, localPlan, previousReleaseTag, releaseNotes,
  INSTALLERS, RELEASE_MANIFEST, UPDATER_PLATFORMS, UPDATE_SECRETS, R2_SECRETS, buildMatrix, buildUpdateFeed, buildWebsiteManifest, checkPublishedFeeds, checkUpdaterSignature, extractUpdatePublicKey, feedUrls, isUpdaterOnlyAsset, missingSecrets, prereleaseFeedUrl, r2Deliverables, r2StaleReleaseKeys, releaseChecksums, stagePlan, verifyUpdaterPackages,
  APT_REPOSITORY_FILES, REPOSITORY_KEY_FILES, REPOSITORY_SECRETS, aptReleaseFile, checkAptRepository, checkDnfRepository, dnfRepoFile, aptSourceFile, APT_KEYRING_PATH, APT_SOURCE_PATH, DNF_REPO_PATH, isRepositoryAsset, missingPresent, repositoryPlan,
  RUST_CACHE_SLOTS, cachePrunePlan,
  OXIDE_REMOTE_TARGETS, checkRemoteBinarySignature, verifyRemotePackages,
} from "./policy.mjs";

const ALL_PLATFORMS = RELEASE_MANIFEST.map((entry) => entry.platform);
const MACOS_PLATFORMS = ["macos-aarch64"];
const WINDOWS_PLATFORMS = ["windows-x64", "windows-aarch64"];
const LINUX_PLATFORMS = ["linux-x64", "linux-aarch64"];
const ALL_ON = { rust: true, bundle: true, bundlePlatforms: ALL_PLATFORMS, supplyChain: true, automation: true };
const ALL_OFF = { rust: false, bundle: false, bundlePlatforms: [], supplyChain: false, automation: false };

describe("lanesFor", () => {
  test("a docs-only change turns every lane off", () => {
    assert.deepEqual(lanesFor(["docs/workbench.md", "README.md", "assets/README.md", "GLOSSARY.md"], "pull_request"), ALL_OFF);
  });

  test("a change under docs/adr/ runs automation, whose tooling tests check that ADR numbers are unique", () => {
    assert.deepEqual(lanesFor(["docs/adr/0026-files-follow-the-terminal-in-a-split-sidebar.md"], "pull_request"), { ...ALL_OFF, automation: true });
  });

  test("a change to a document that tests read runs the lanes of those tests", () => {
    for (const path of ["docs/data.md", "docs/contracts.md"]) {
      assert.deepEqual(lanesFor([path], "pull_request"), { ...ALL_OFF, rust: true, automation: true }, path);
    }
  });

  test("a change to the update feed reader runs automation, whose contracts test reads it", () => {
    for (const path of ["crates/oxide-core/src/updates/package.rs", "crates/oxide-core/src/updates/signature.rs"]) {
      assert.deepEqual(lanesFor([path], "pull_request"), { ...ALL_OFF, rust: true, automation: true }, path);
    }
  });

  test("repository metadata files turn every lane off", () => {
    assert.deepEqual(lanesFor([".gitattributes", "llms.txt"], "pull_request"), ALL_OFF);
  });

  test("a Rust-only source change runs rust only with no release build", () => {
    for (const path of ["crates/oxide-app/src/lib.rs", "crates/oxide-core/src/lib.rs", "crates/oxide-platform/src/lib.rs"]) {
      assert.deepEqual(lanesFor([path], "pull_request"), { ...ALL_OFF, rust: true }, path);
    }
  });

  test("a Node tooling script change runs automation only with no release build", () => {
    for (const path of ["tools/check.mjs", "tools/build.mjs", "tools/checks/platform-layer.mjs", "tools/ci/policy.mjs", "tools/ci/cli.mjs"]) {
      assert.deepEqual(lanesFor([path], "pull_request"), { ...ALL_OFF, automation: true }, path);
    }
  });

  test("a bundled app asset or dev icon change turns on rust and all bundle platforms", () => {
    assert.deepEqual(lanesFor(["crates/oxide-ui/assets/fonts/Inter.ttf"], "pull_request"), { ...ALL_OFF, rust: true, bundle: true, bundlePlatforms: ALL_PLATFORMS });
    assert.deepEqual(lanesFor(["crates/oxide-app/icons-dev/128x128@2x.png"], "pull_request"), { ...ALL_OFF, rust: true, bundle: true, bundlePlatforms: ALL_PLATFORMS });
  });

  test("macOS packaging inputs run only macos-aarch64 packaging", () => {
    assert.deepEqual(lanesFor(["crates/oxide-app/dmg/README.md"], "pull_request"), { ...ALL_OFF, rust: true, bundle: true, bundlePlatforms: MACOS_PLATFORMS });
    assert.deepEqual(lanesFor(["crates/oxide-app/icons/icon.icns"], "pull_request"), { ...ALL_OFF, rust: true, bundle: true, bundlePlatforms: MACOS_PLATFORMS });
    assert.deepEqual(lanesFor(["tools/packaging/macos.mjs"], "pull_request"), { ...ALL_OFF, bundle: true, bundlePlatforms: MACOS_PLATFORMS, automation: true });
  });

  test("Windows packaging inputs run only Windows packaging", () => {
    for (const path of ["crates/oxide-app/windows/installer.nsi", "crates/oxide-app/windows/oxide.rc", "crates/oxide-app/icons/icon.ico", "crates/oxide-app/build.rs"]) {
      assert.deepEqual(lanesFor([path], "pull_request"), { ...ALL_OFF, rust: true, bundle: true, bundlePlatforms: WINDOWS_PLATFORMS }, path);
    }
    assert.deepEqual(lanesFor(["tools/ci/package-windows.mjs"], "pull_request"), { ...ALL_OFF, bundle: true, bundlePlatforms: WINDOWS_PLATFORMS, automation: true });
  });

  test("Linux packaging inputs, maintainer scripts, and repository key run only Linux packaging", () => {
    for (const path of ["crates/oxide-app/linux/deb/postinst", "crates/oxide-app/linux/rpm/preun.sh", "crates/oxide-app/linux/repository/oxide-repository.gpg", "crates/oxide-app/icons/128x128.png"]) {
      assert.deepEqual(lanesFor([path], "pull_request"), { ...ALL_OFF, rust: true, bundle: true, bundlePlatforms: LINUX_PLATFORMS, ...(path.includes("/linux/") ? { automation: true } : {}) }, path);
    }
    for (const path of ["tools/package-linux.mjs", "tools/ci/linux-packaging.mjs"]) {
      assert.deepEqual(lanesFor([path], "pull_request"), { ...ALL_OFF, bundle: true, bundlePlatforms: LINUX_PLATFORMS, automation: true }, path);
    }
  });

  test("a bundled licence file under docs turns on macOS and Linux bundle platforms", () => {
    assert.deepEqual(lanesFor(["docs/licenses/inter.txt"], "pull_request"), { ...ALL_OFF, bundle: true, bundlePlatforms: [...MACOS_PLATFORMS, ...LINUX_PLATFORMS] });
  });

  test("a lockfile, manifest, or toolchain change turns on supplyChain/rust and all bundle platforms", () => {
    assert.deepEqual(lanesFor(["Cargo.lock"], "pull_request"), { ...ALL_OFF, rust: true, supplyChain: true, bundle: true, bundlePlatforms: ALL_PLATFORMS });
    assert.deepEqual(lanesFor(["Cargo.toml"], "pull_request"), { ...ALL_OFF, rust: true, supplyChain: true, bundle: true, bundlePlatforms: ALL_PLATFORMS });
    assert.deepEqual(lanesFor(["crates/oxide-app/Cargo.toml"], "pull_request"), { ...ALL_OFF, rust: true, supplyChain: true, bundle: true, bundlePlatforms: ALL_PLATFORMS });
    assert.deepEqual(lanesFor(["rust-toolchain.toml"], "pull_request"), { ...ALL_OFF, rust: true, bundle: true, bundlePlatforms: ALL_PLATFORMS });
  });

  test("a change to the shared Rust setup turns on rust, all bundle platforms, and automation", () => {
    assert.deepEqual(lanesFor([".github/actions/setup-rust/action.yml"], "pull_request"), { ...ALL_OFF, rust: true, bundle: true, bundlePlatforms: ALL_PLATFORMS, automation: true });
  });

  test("a change to install-linux-deps turns on rust, Linux bundle platforms, and automation", () => {
    assert.deepEqual(lanesFor([".github/actions/install-linux-deps/action.yml"], "pull_request"), { ...ALL_OFF, rust: true, bundle: true, bundlePlatforms: ["linux-x64", "linux-aarch64"], automation: true });
  });

  test("a workflow change turns on automation, and all bundle platforms if it is the build workflow", () => {
    assert.deepEqual(lanesFor([".github/workflows/ci.yml"], "pull_request"), { ...ALL_OFF, automation: true });
    assert.deepEqual(lanesFor([".github/workflows/build.yml"], "pull_request"), { ...ALL_OFF, automation: true, bundle: true, bundlePlatforms: ALL_PLATFORMS });
  });

  test("an unknown top-level path turns every lane on", () => {
    assert.deepEqual(lanesFor(["docs/workbench.md", "Makefile"], "pull_request"), ALL_ON);
  });

  test("an empty, missing or truncated list turns every lane on", () => {
    assert.deepEqual(lanesFor([], "pull_request"), ALL_ON);
    assert.deepEqual(lanesFor(undefined, "pull_request"), ALL_ON);
    assert.deepEqual(lanesFor(["docs/a.md"], "pull_request", { total: 4000 }), ALL_ON);
  });

  test("push, schedule and dispatch events turn every lane and every shipped platform on", () => {
    for (const event of ["push", "schedule", "workflow_dispatch"]) {
      assert.deepEqual(lanesFor(["docs/workbench.md"], event), ALL_ON);
    }
  });

  test("every PATH_RULES pattern matches a tracked file and every tracked file matches at least one rule", () => {
    const repoRoot = fileURLToPath(new URL("../..", import.meta.url));
    const tracked = execFileSync("git", ["ls-files"], { cwd: repoRoot, encoding: "utf8" })
      .split(/\r?\n/)
      .filter(Boolean);
    for (const [pattern] of PATH_RULES) {
      assert.ok(tracked.some((file) => pattern.test(file)), `PATH_RULES pattern ${pattern} matches no tracked file`);
    }
    for (const file of tracked) {
      assert.ok(PATH_RULES.some(([pattern]) => pattern.test(file)), `Tracked file ${file} matches no rule in PATH_RULES`);
    }
  });
});

describe("evaluateGate", () => {
  const passing = {
    changes: "success", "rust-fmt": "success", rust: "success", "supply-chain": "success",
    automation: "success", "pr-title": "success", bundle: "success",
  };

  test("all jobs succeeding passes", () => {
    assert.equal(evaluateGate(passing, ALL_ON, "pull_request").ok, true);
  });

  test("a failed or cancelled job fails, naming the job", () => {
    const failed = evaluateGate({ ...passing, rust: "failure" }, ALL_ON, "pull_request");
    assert.equal(failed.ok, false);
    assert.match(failed.message, /rust/);
    const cancelled = evaluateGate({ ...passing, bundle: "cancelled" }, ALL_ON, "pull_request");
    assert.equal(cancelled.ok, false);
    assert.match(cancelled.message, /bundle.*cancelled/);
  });

  test("a job skipped because its lane was off passes", () => {
    const docsOnly = { ...passing, "rust-fmt": "skipped", rust: "skipped", "supply-chain": "skipped", automation: "skipped", bundle: "skipped" };
    assert.equal(evaluateGate(docsOnly, ALL_OFF, "pull_request").ok, true);
  });

  test("a job skipped although its lane was on fails", () => {
    const result = evaluateGate({ ...passing, rust: "skipped" }, { ...ALL_OFF, rust: true }, "pull_request");
    assert.equal(result.ok, false);
    assert.match(result.message, /rust/);
  });

  test("pr-title skipped on push passes, but not on a pull request", () => {
    assert.equal(evaluateGate({ ...passing, "pr-title": "skipped" }, ALL_ON, "push").ok, true);
    assert.equal(evaluateGate({ ...passing, "pr-title": "skipped" }, ALL_ON, "pull_request").ok, false);
  });

  test("a skipped job that no lane accounts for fails", () => {
    assert.equal(evaluateGate({ ...passing, changes: "skipped" }, ALL_OFF, "pull_request").ok, false);
    assert.equal(evaluateGate({ ...passing, "new-job": "skipped" }, ALL_OFF, "pull_request").ok, false);
  });

  test("reads lanes written as step outputs, where only \"false\" turns a lane off", () => {
    assert.equal(evaluateGate({ ...passing, rust: "skipped" }, { rust: "false" }, "pull_request").ok, true);
    assert.equal(evaluateGate({ ...passing, rust: "skipped" }, { rust: "true" }, "pull_request").ok, false);
    assert.equal(evaluateGate({ ...passing, rust: "skipped" }, {}, "pull_request").ok, false);
  });

  test("accepts the shape of the workflow's needs context", () => {
    const needs = Object.fromEntries(Object.entries(passing).map(([job, result]) => [job, { result, outputs: {} }]));
    assert.equal(evaluateGate(needs, ALL_ON, "pull_request").ok, true);
    assert.equal(evaluateGate({ ...needs, rust: { result: "failure" } }, ALL_ON, "pull_request").ok, false);
  });

  test("no results fails", () => {
    assert.equal(evaluateGate({}, ALL_ON, "pull_request").ok, false);
    assert.equal(evaluateGate(undefined, ALL_ON, "pull_request").ok, false);
  });
});

describe("checkPrTitle", () => {
  test("allowed types pass with and without scope, and with the breaking marker", () => {
    for (const title of [
      "feat(terminal): render Markdown in command blocks",
      "fix: terminal input on Windows",
      "research: compare terminal emulators",
      "chore(deps): bump serde from 1.0.1 to 1.0.2",
      "refactor(core)!: rename the Project API",
      "feat!: drop the legacy settings file",
      "ci: add the gate check",
    ]) {
      assert.equal(checkPrTitle(title).ok, true, title);
    }
  });

  test("non-conventional titles fail, listing the allowed types", () => {
    for (const title of [".github modified", "fix windows agy", "feature(chat): unknown type", "fix(core) missing colon", "fix(): empty scope", "fix: ", "Feat: capitalised type"]) {
      const result = checkPrTitle(title);
      assert.equal(result.ok, false, title);
      assert.match(result.message, /feat, fix, docs, chore, refactor, test, research, perf, build, ci, revert/);
    }
  });
});

const manifests = (cargo) => ({
  cargoToml: `[workspace]\nmembers = ["crates/oxide-core"]\n\n[workspace.package]\nversion = "${cargo}"\nedition = "2024"\n\n[profile.dev]\ndebug = "line-tables-only"\n`,
});

describe("checkPrerelease", () => {
  test("a stable tag must not be marked pre-release, and an -rc tag must be", () => {
    assert.equal(checkPrerelease({ tag: "v0.1.0", prerelease: false }).ok, true);
    assert.equal(checkPrerelease({ tag: "v0.1.0-rc.1", prerelease: true }).ok, true);
  });

  test("a disagreement fails and says which way and how to fix it", () => {
    const stableMarked = checkPrerelease({ tag: "v0.0.5", prerelease: true });
    assert.equal(stableMarked.ok, false);
    assert.match(stableMarked.message, /v0\.0\.5/);
    assert.match(stableMarked.message, /pre-release/);
    assert.equal(checkPrerelease({ tag: "v0.1.0-rc.1", prerelease: false }).ok, false);
  });

  test("the flag arrives as the string the workflow expression produces", () => {
    assert.equal(checkPrerelease({ tag: "v0.1.0", prerelease: "false" }).ok, true);
    assert.equal(checkPrerelease({ tag: "v0.1.0", prerelease: "true" }).ok, false);
    assert.equal(checkPrerelease({ tag: "v0.1.0-rc.1", prerelease: "true" }).ok, true);
    assert.equal(checkPrerelease({ tag: "v0.1.0", prerelease: "" }).ok, false, "an unknown flag is refused");
  });
});

describe("checkReleaseVersion", () => {
  test("a tag matching Cargo.toml passes", () => {
    assert.equal(checkReleaseVersion({ tag: "v0.2.0", ...manifests("0.2.0") }).ok, true);
  });

  test("a mismatch names Cargo.toml and its version", () => {
    const result = checkReleaseVersion({ tag: "v0.2.0", ...manifests("0.1.5") });
    assert.equal(result.ok, false);
    assert.match(result.message, /Cargo\.toml 0\.1\.5/);
  });

  test("a malformed tag fails", () => {
    for (const tag of ["0.2.0", "v0.2", "release-0.2.0", "v0.2.0 ", "v0.2.0-beta", "v0.2.0-rc"]) {
      const result = checkReleaseVersion({ tag, ...manifests("0.2.0") });
      assert.equal(result.ok, false, tag);
      assert.match(result.message, /vX\.Y\.Z/);
    }
  });

  test("a release-candidate suffix is accepted", () => {
    assert.equal(checkReleaseVersion({ tag: "v0.2.0-rc.1", ...manifests("0.2.0-rc.1") }).ok, true);
  });

  test("an unreadable manifest fails instead of throwing", () => {
    const result = checkReleaseVersion({ tag: "v0.2.0", cargoToml: "{ not toml" });
    assert.equal(result.ok, false);
    assert.match(result.message, /Cargo\.toml/);
  });
});

describe("bumpVersion", () => {
  const cargoLock = [
    "version = 4", "",
    "[[package]]", 'name = "oxide-core"', 'version = "0.1.0"', "dependencies = [", ' "serde",', "]", "",
    "[[package]]", 'name = "serde"', 'version = "0.1.0"', 'source = "registry+https://github.com/rust-lang/crates.io-index"', "",
  ].join("\n");

  test("writes the version to Cargo.toml and the workspace entries of Cargo.lock", () => {
    const bumped = bumpVersion({ ...manifests("0.1.0"), cargoLock }, "0.2.0", { members: ["oxide-core"] });
    assert.equal(checkReleaseVersion({ tag: "v0.2.0", ...bumped }).ok, true);
    assert.match(bumped.cargoLock, /name = "oxide-core"\nversion = "0\.2\.0"/);
    assert.match(bumped.cargoLock, /name = "serde"\nversion = "0\.1\.0"/);
    assert.match(bumped.cargoToml, /\[profile\.dev\]\ndebug = "line-tables-only"/);
  });

  test("accepts a leading v and a release-candidate suffix", () => {
    const bumped = bumpVersion({ ...manifests("0.1.0"), cargoLock }, "v0.2.0-rc.1", { members: ["oxide-core"] });
    assert.equal(checkReleaseVersion({ tag: "v0.2.0-rc.1", ...bumped }).ok, true);
  });

  test("refuses a version that is not X.Y.Z or a release candidate", () => {
    for (const version of ["0.2", "0.2.0-beta"]) {
      assert.throws(() => bumpVersion({ ...manifests("0.1.0"), cargoLock }, version, { members: ["oxide-core"] }), /X\.Y\.Z/);
    }
  });

  test("refuses a workspace member missing from Cargo.lock", () => {
    assert.throws(() => bumpVersion({ ...manifests("0.1.0"), cargoLock }, "0.2.0", { members: ["oxide-app"] }), /oxide-app/);
  });
});

describe("releaseNotes", () => {
  const identity = { repository: "cavallinilorenzo/oxide", previousTag: "v0.1.0", tag: "v0.2.0" };
  // The lines under one `### <heading>` of the notes.
  const section = (notes, heading) =>
    notes.split(`### ${heading}\n`)[1]?.split("\n###")[0].split("\n").filter((line) => line.startsWith("- ")) ?? [];

  test("types map to sections, and breaking changes and dependency bumps get their own", () => {
    const notes = releaseNotes([
      { subject: "feat(terminal): render Markdown in command blocks (#215)" },
      { subject: "fix(workbench): terminal input (#218)" },
      { subject: "docs: explain Project palette (#230)" },
      { subject: "chore(deps): bump serde from 1.0.1 to 1.0.2 (#231)" },
      { subject: "chore(deps-dev): bump vitest (#232)" },
      { subject: "refactor(core)!: rename the Project API (#233)" },
      { subject: "feat(settings): new storage (#234)", body: "BREAKING CHANGE: old settings are not migrated." },
    ], identity);
    assert.deepEqual(section(notes, "Breaking changes"), [
      "- **core:** rename the Project API ([#233](https://github.com/cavallinilorenzo/oxide/pull/233))",
      "- **settings:** new storage ([#234](https://github.com/cavallinilorenzo/oxide/pull/234))",
    ]);
    assert.deepEqual(section(notes, "Features"), ["- **terminal:** render Markdown in command blocks ([#215](https://github.com/cavallinilorenzo/oxide/pull/215))"]);
    assert.deepEqual(section(notes, "Fixes"), ["- **workbench:** terminal input ([#218](https://github.com/cavallinilorenzo/oxide/pull/218))"]);
    assert.deepEqual(section(notes, "Documentation"), ["- explain Project palette ([#230](https://github.com/cavallinilorenzo/oxide/pull/230))"]);
    assert.equal(section(notes, "Dependencies").length, 2);
    assert.ok(notes.indexOf("### Breaking changes") < notes.indexOf("### Features"));
    assert.match(notes, /compare\/v0\.1\.0\.\.\.v0\.2\.0/);
  });

  test("release bumps are omitted and other titles go to Other, with PR links", () => {
    const notes = releaseNotes([
      { subject: "chore(release): v0.2.0 (#240)" },
      { subject: ".github modified (#223)" },
      { subject: "ci: add the gate check (#237)" },
    ], identity);
    assert.doesNotMatch(notes, /chore\(release\)|v0\.2\.0 \(/);
    assert.deepEqual(section(notes, "Other"), [
      "- .github modified ([#223](https://github.com/cavallinilorenzo/oxide/pull/223))",
      "- ci: add the gate check ([#237](https://github.com/cavallinilorenzo/oxide/pull/237))",
    ]);
    assert.equal(section(notes, "Features").length, 0);
  });

  test("an empty range says so explicitly", () => {
    for (const commits of [[], [{ subject: "chore(release): v0.2.0 (#240)" }]]) {
      assert.match(releaseNotes(commits, identity), /No changes since v0\.1\.0\./);
    }
    assert.match(releaseNotes([], { ...identity, previousTag: undefined }), /No changes\./);
  });

  test("a stable release is compared with the previous stable tag, a candidate with any earlier tag", () => {
    const earlier = ["v0.2.0-rc.2", "v0.2.0-rc.1", "v0.1.1", "v0.1.0"];
    assert.equal(previousReleaseTag("v0.2.0", earlier), "v0.1.1");
    assert.equal(previousReleaseTag("v0.2.0-rc.3", earlier), "v0.2.0-rc.2");
    assert.equal(previousReleaseTag("v0.1.0", []), undefined);
  });

  test("the first release links to the tag's history instead of a comparison", () => {
    assert.match(releaseNotes([{ subject: "feat: first" }], { ...identity, previousTag: undefined }), /commits\/v0\.2\.0/);
  });
});

describe("dependabotDecision", () => {
  const update = (updateType, prevVersion, newVersion, extra = {}) =>
    ({ dependencyName: "serde", updateType: `version-update:semver-${updateType}`, prevVersion, newVersion, ...extra });

  test("a patch merges automatically, but a 0.0.x patch needs review", () => {
    assert.equal(dependabotDecision([update("patch", "1.0.1", "1.0.2")]).decision, "auto");
    assert.equal(dependabotDecision([update("patch", "0.4.1", "0.4.2")]).decision, "auto");
    const result = dependabotDecision([update("patch", "0.0.3", "0.0.4")]);
    assert.equal(result.decision, "manual");
    assert.match(result.reason, /serde 0\.0\.3/);
  });

  test("a 1.x minor merges automatically, a 0.x minor needs review", () => {
    assert.equal(dependabotDecision([update("minor", "1.2.0", "1.3.0")]).decision, "auto");
    assert.equal(dependabotDecision([update("minor", "v0.11.0", "v0.12.0")]).decision, "manual");
  });

  test("majors, the gpui-kit group, and any gpui/gpui_*/gpui-*/gpui-fast* crate need review", () => {
    assert.equal(dependabotDecision([update("major", "1.0.0", "2.0.0")]).decision, "manual");
    for (const dependencyGroup of ["gpui-kit"]) {
      const result = dependabotDecision([update("patch", "0.12.0", "0.12.1", { dependencyGroup })]);
      assert.equal(result.decision, "manual");
      assert.match(result.reason, new RegExp(dependencyGroup));
    }
    for (const dependencyName of ["gpui", "gpui_macros", "gpui_wgpu", "gpui-kit", "gpui-base", "gpui-component", "gpui-fast", "gpui-fast-linux"]) {
      const result = dependabotDecision([update("patch", "1.0.0", "1.0.1", { dependencyName })]);
      assert.equal(result.decision, "manual", dependencyName);
      assert.match(result.reason, /GPUI/);
    }
  });

  test("a mixed group with any manual member needs review", () => {
    const result = dependabotDecision([update("patch", "1.0.1", "1.0.2"), update("major", "4.0.0", "5.0.0", { dependencyName: "vite" })]);
    assert.equal(result.decision, "manual");
    assert.match(result.reason, /vite/);
  });

  test("an unknown update type or unreadable versions need review", () => {
    assert.equal(dependabotDecision([{ dependencyName: "serde", updateType: "", prevVersion: "1.0.0", newVersion: "1.0.1" }]).decision, "manual");
    assert.equal(dependabotDecision([update("patch", "abc1234", "def5678")]).decision, "manual");
    assert.equal(dependabotDecision([update("minor", undefined, "1.3.0")]).decision, "manual");
  });

  test("an empty or unreadable list needs review", () => {
    assert.equal(dependabotDecision([]).decision, "manual");
    assert.equal(dependabotDecision(undefined).decision, "manual");
  });
});

describe("localPlan", () => {
  const lines = (plan) => plan.run.map(({ command }) => commandLine(command));
  const CLIPPY = "cargo clippy --locked --workspace --all-targets -- -D warnings";
  const NEXTEST = "cargo nextest run --locked --workspace";
  const RELEASE_BUILD = "cargo build --release --locked -p oxide-app";

  test("every OS runs Rust checks, clippy, nextest, and release build", () => {
    for (const platform of ["darwin", "win32", "linux"]) {
      const plan = localPlan(platform);
      assert.ok(lines(plan).includes(CLIPPY), platform);
      assert.ok(lines(plan).includes(NEXTEST), platform);
      assert.ok(lines(plan).includes(RELEASE_BUILD), platform);
    }
  });

  test("the full tier runs the tooling suite and reports CI-only checks as skipped", () => {
    const plan = localPlan("darwin");
    assert.ok(lines(plan).includes('node --test "tools/**/*.test.mjs"'));
    for (const id of ["cargo-deny", "actionlint", "zizmor", "pr-title"]) assert.ok(plan.skipped.some((entry) => entry.id === id), id);
    for (const { reason } of plan.skipped) assert.ok(reason.length > 0);
  });

  test("fast has rustfmt, process-builders, platform-layer, crate-dependencies, adr-numbers and maintainer-scripts on every platform", () => {
    for (const platform of ["darwin", "win32", "linux"]) {
      assert.deepEqual(lines(localPlan(platform, "fast")), [
        "cargo fmt --all --check",
        "node tools/checks/process-builders.mjs",
        "node tools/checks/platform-layer.mjs",
        "node tools/checks/crate-dependencies.mjs",
        "node tools/checks/adr-numbers.mjs",
        "node --test tools/ci/maintainer-scripts.test.mjs",
      ]);
    }
    const fastIds = localPlan("linux", "fast").run.map(({ id }) => id);
    const docsRoot = fileURLToPath(new URL("../../", import.meta.url));
    for (const doc of ["AGENTS.md", "docs/devops.md"]) {
      const text = readFileSync(join(docsRoot, doc), "utf8");
      for (const id of fastIds) {
        const name = id === "rust-fmt" ? "rustfmt" : id;
        assert.ok(text.includes(name), `${doc} should list ${name} for fast`);
      }
    }
  });

  test("the full tier checks that OS-specific code stays in the platform layer", () => {
    for (const platform of ["darwin", "win32", "linux"]) assert.ok(lines(localPlan(platform)).includes("node tools/checks/platform-layer.mjs"), platform);
  });

  test("the windows tier cross-compiles and lints the full workspace for Windows on macOS and Linux only", () => {
    for (const platform of ["darwin", "linux"]) {
      const [line] = lines(localPlan(platform, "windows"));
      assert.equal(line, "cargo xwin clippy --locked --target x86_64-pc-windows-msvc --workspace --all-targets -- -D warnings");
    }
    const onWindows = localPlan("win32", "windows");
    assert.deepEqual(onWindows.run, []);
    assert.match(onWindows.skipped[0].reason, /macOS and Linux/);
  });

  test("the full tier checks that Git and gh start only in the hardened builders", () => {
    for (const platform of ["darwin", "win32", "linux"]) assert.ok(lines(localPlan(platform)).includes("node tools/checks/process-builders.mjs"), platform);
  });

  test("an unknown platform or tier fails", () => {
    assert.throws(() => localPlan("aix"), /platform/);
    assert.throws(() => localPlan("toString"), /platform/);
    assert.throws(() => localPlan("darwin", "slow"), /tier/);
  });

  // The one parity test: green locally must mean the same commands as CI.
  const workflowDir = fileURLToPath(new URL("../../.github/workflows/", import.meta.url));
  const workflows = readdirSync(workflowDir).filter((name) => /\.ya?ml$/.test(name)).map((name) => readFileSync(join(workflowDir, name), "utf8"));
  test("every local command appears verbatim in a CI workflow", () => {
    for (const platform of ["darwin", "win32", "linux"]) {
      const checks = localPlan(platform).run;
      for (const line of lines({ run: checks })) {
        assert.ok(workflows.some((workflow) => workflow.includes(line)), `${line} is not in .github/workflows/`);
      }
    }
  });
});


describe("downloadsSection", () => {
  test("names the platform of every installer, not just its architecture", () => {
    const section = downloadsSection([
      "Oxide.dmg", "Oxide-x64.exe", "Oxide-arm64.exe",
      "Oxide-x64.AppImage", "Oxide-x64.deb", "Oxide-x64.rpm", "notes.txt",
    ]);
    assert.match(section, /\| macOS \(Apple Silicon\) \| Disk image \| `Oxide\.dmg` \|/);
    assert.match(section, /\| Windows \(Intel\/AMD, 64-bit\) \| Installer \| `Oxide-x64\.exe` \|/);
    assert.match(section, /\| Windows \(Arm\) \|/);
    assert.match(section, /\| Linux \(Intel\/AMD, 64-bit\): Debian, Ubuntu \|/);
    assert.match(section, /Fedora, RHEL, openSUSE/);
    assert.doesNotMatch(section, /notes\.txt/);
  });

  test("is empty when there is no installer", () => {
    assert.equal(downloadsSection(["notes.txt"]), "");
  });

  test("every installer has a short name with no version, so releases/latest/download/<name> always serves the newest", () => {
    assert.deepEqual(INSTALLERS.map(({ name }) => name), [
      "Oxide.dmg", "Oxide-x64.exe", "Oxide-arm64.exe",
      "Oxide-x64.AppImage", "Oxide-arm64.AppImage", "Oxide-x64.deb", "Oxide-arm64.deb", "Oxide-x64.rpm", "Oxide-arm64.rpm",
    ]);
    const section = downloadsSection(INSTALLERS.map(({ name }) => name).reverse());
    assert.equal(section.split("\n").filter((line) => line.startsWith("| ") && !line.startsWith("| Platform") && !line.startsWith("| ---")).length, INSTALLERS.length);
    assert.ok(section.indexOf("Oxide.dmg") < section.indexOf("Oxide-x64.exe"), "rows follow the platform order, not the input order");
  });

  test("an old versioned name is not an installer", () => {
    assert.equal(downloadsSection(["Oxide_0.0.4_aarch64.dmg", "Oxide_1.0.0_windows_x64.exe"]), "");
  });
});

describe("ADVISORY_SCANS", () => {
  const read = (name) => readFileSync(fileURLToPath(new URL(`../../.github/workflows/${name}`, import.meta.url)), "utf8");
  const needs = (workflow, job) => {
    const block = workflow.split(/^ {2}(?=[a-z][\w-]*:$)/m).find((part) => part.startsWith(`${job}:`)) ?? "";
    return block.match(/^ {4}needs: (.+)$/m)?.[1] ?? "";
  };

  test("covers Rust at the severity the release refuses", () => {
    assert.deepEqual(ADVISORY_SCANS.map(({ id }) => id), ["cargo-deny-advisories"]);
    assert.ok(ADVISORY_SCANS.some(({ command }) => commandLine(command) === "cargo deny --locked check advisories"));
  });

  test("the daily workflow and the release workflow run every scan", () => {
    for (const name of ["advisories.yml", "release.yml"]) {
      const workflow = read(name);
      for (const { command } of ADVISORY_SCANS) assert.ok(workflow.includes(commandLine(command)), `${commandLine(command)} is not in ${name}`);
    }
  });

  test("a release cannot build until the Rust scan passes", () => {
    const release = read("release.yml");
    const build = needs(release, "build");
    assert.match(build, /verify/);
    assert.match(release, /^ {2}audit-rust:$/m);
    assert.match(build, /audit-rust/);
  });
});

const REPO = "getoxide/oxide";
const signaturesFor = () => Object.fromEntries(UPDATER_PLATFORMS.map(({ asset }) => [asset, `SIG ${asset}`]));

describe("checkUpdaterSignature", () => {
  // Fixture generated once with minisign on DATA using a throwaway key.
  const DATA = Buffer.from("oxide updater fixture\n");
  const PUBKEY = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IDA1NTU0NkM0QTM5MTRBOUUKUldTZVNwR2p4RVpWQmFaanNhTmw3emNWcDJlVkZyalpuK1R3clUzZXVadDFMb3dmM0xEcHNqTXIK";
  const SIGNATURE = "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIHRhdXJpIHNlY3JldCBrZXkKUlVTZVNwR2p4RVpWQlNGcnVVZElxNDk5aitOakZ5TllmZGk3TTVIU1ZKZkRkclZtdmx1VE5JeEJGK3NheHJ6SVBqVlBEV3VYSkQybE9yTUx3SloxaGhXb0N3YTIreDVVYmc0PQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDoxNzk1Njk0MzUxCWZpbGU6ZGF0YS5iaW4KeTF1T282aXFVZWZyeWlpb2JDZ3hUSm9JMU42bnA1bEoydzJhSUdyb2NhZ3prRjRQS0VPUkoweXRpMm5lVjlZZ1c3SHh4akU3b3hGeFc2ZTY5bDJjQVE9PQo=";
  const decoded = (base64) => Buffer.from(base64, "base64").toString("utf8");
  const encoded = (text) => Buffer.from(text, "utf8").toString("base64");

  test("a signature made by the key accepts the package", () => {
    assert.equal(checkUpdaterSignature({ pubkey: PUBKEY, signature: SIGNATURE, data: DATA, name: "pkg" }).ok, true);
  });

  test("a changed package is refused", () => {
    const result = checkUpdaterSignature({ pubkey: PUBKEY, signature: SIGNATURE, data: Buffer.from("oxide updater fixturE\n"), name: "pkg" });
    assert.equal(result.ok, false);
    assert.match(result.message, /pkg/);
  });

  test("a signature by another key is refused, naming both key ids", () => {
    const updatesRs = readFileSync(fileURLToPath(new URL("../../crates/oxide-core/src/updates/signature.rs", import.meta.url)), "utf8");
    const pubkeyLine = updatesRs.match(/const UPDATE_PUBKEY_LINE:\s*&str\s*=\s*"([^"]+)"/)[1];
    const appPubkey = encoded(`untrusted comment: minisign public key\n${pubkeyLine}\n`);
    const result = checkUpdaterSignature({ pubkey: appPubkey, signature: SIGNATURE, data: DATA, name: "pkg" });
    assert.equal(result.ok, false);
    assert.match(result.message, /key/);
  });

  test("a changed trusted comment is refused", () => {
    const tampered = encoded(decoded(SIGNATURE).replace("file:data.bin", "file:other.bin"));
    assert.equal(checkUpdaterSignature({ pubkey: PUBKEY, signature: tampered, data: DATA, name: "pkg" }).ok, false);
  });

  test("a malformed signature or key is refused, not thrown", () => {
    assert.equal(checkUpdaterSignature({ pubkey: PUBKEY, signature: "not base64 at all", data: DATA, name: "pkg" }).ok, false);
    assert.equal(checkUpdaterSignature({ pubkey: "", signature: SIGNATURE, data: DATA, name: "pkg" }).ok, false);
  });
});

describe("buildUpdateFeed", () => {
  const input = (overrides = {}) => ({ tag: "v0.1.0", repository: REPO, signatures: signaturesFor("0.1.0"), pubDate: "2026-12-01T10:00:00Z", ...overrides });

  test("names every in-app platform with the signed package of that release", () => {
    const feed = buildUpdateFeed(input());
    assert.equal(feed.version, "0.1.0");
    assert.equal(feed.pub_date, "2026-12-01T10:00:00Z");
    assert.deepEqual(Object.keys(feed.platforms).sort(), ["darwin-aarch64", "linux-aarch64", "linux-x86_64", "windows-aarch64", "windows-x86_64"]);
    assert.deepEqual(feed.platforms["darwin-aarch64"], {
      url: "https://dl.getoxide.dev/releases/v0.1.0/Oxide.app.tar.gz",
      signature: "SIG Oxide.app.tar.gz",
    });
    assert.equal(feed.platforms["windows-x86_64"].url, "https://dl.getoxide.dev/releases/v0.1.0/Oxide_0.1.0_x64-setup.exe");
    assert.equal(feed.platforms["linux-aarch64"].url, "https://dl.getoxide.dev/releases/v0.1.0/Oxide_0.1.0_aarch64.AppImage");
  });

  test("points the notes at the release page", () => {
    assert.equal(buildUpdateFeed(input()).notes, "https://github.com/getoxide/oxide/releases/tag/v0.1.0");
  });

  test("rejects a missing signature, naming the package", () => {
    const signatures = signaturesFor("0.1.0");
    delete signatures["Oxide-arm64.exe"];
    assert.throws(() => buildUpdateFeed(input({ signatures })), /Oxide-arm64\.exe/);
  });

  test("rejects an empty or blank signature", () => {
    for (const blank of ["", "  \n"]) {
      const signatures = { ...signaturesFor("0.1.0"), "Oxide-x64.AppImage": blank };
      assert.throws(() => buildUpdateFeed(input({ signatures })), /Oxide-x64\.AppImage/);
    }
  });

  test("rejects a tag that is not a version", () => {
    assert.throws(() => buildUpdateFeed(input({ tag: "main" })), /tag/);
  });

  test("keeps a pre-release version whole", () => {
    assert.equal(buildUpdateFeed(input({ tag: "v0.2.0-rc.1", signatures: signaturesFor("0.2.0-rc.1") })).version, "0.2.0-rc.1");
  });
});

describe("updater-only assets", () => {
  test("are the macOS archive, every signature and the feed", () => {
    for (const name of ["Oxide.app.tar.gz", "Oxide-x64.exe.sig", "latest.json"]) assert.ok(isUpdaterOnlyAsset(name), name);
    for (const name of ["Oxide.dmg", "Oxide-x64.exe", "Oxide-x64.AppImage"]) assert.ok(!isUpdaterOnlyAsset(name), name);
  });

  test("the Downloads table ignores them", () => {
    assert.equal(downloadsSection(["Oxide.app.tar.gz", "Oxide-x64.exe.sig", "latest.json"]), "");
  });

  test("the notes' checksum list drops them and keeps the installers", () => {
    const sums = ["aaa  Oxide.dmg", "bbb  Oxide.app.tar.gz", "ccc  Oxide-x64.exe.sig", "ddd  Oxide-x64.exe", "eee  latest.json"].join("\n") + "\n";
    assert.equal(releaseChecksums(sums), "aaa  Oxide.dmg\nddd  Oxide-x64.exe\n");
  });
});

describe("checkPublishedFeeds", () => {
  const feed = (version, tag = `v${version}`) => buildUpdateFeed({ tag, repository: REPO, signatures: signaturesFor(version), pubDate: "2026-12-01T10:00:00Z" });

  test("a stable release must be named by both feeds", () => {
    assert.equal(checkPublishedFeeds({ tag: "v0.1.0", stable: feed("0.1.0"), prerelease: feed("0.1.0") }).ok, true);
    const stale = checkPublishedFeeds({ tag: "v0.1.0", stable: feed("0.0.9"), prerelease: feed("0.1.0") });
    assert.equal(stale.ok, false);
    assert.match(stale.message, /stable feed/);
    assert.equal(checkPublishedFeeds({ tag: "v0.1.0", stable: feed("0.1.0"), prerelease: feed("0.0.9") }).ok, false);
  });

  test("a pre-release is never named by the stable feed", () => {
    assert.equal(checkPublishedFeeds({ tag: "v0.2.0-rc.1", stable: feed("0.1.0") }).ok, true);
    assert.equal(checkPublishedFeeds({ tag: "v0.2.0-rc.1", stable: feed("0.1.0"), prerelease: feed("0.2.0-rc.1") }).ok, true);
    const leaked = checkPublishedFeeds({ tag: "v0.2.0-rc.1", stable: feed("0.2.0-rc.1"), prerelease: feed("0.2.0-rc.1") });
    assert.equal(leaked.ok, false);
    assert.match(leaked.message, /stable feed/);
  });

  test("an entry with an empty signature or a foreign URL fails", () => {
    const bad = feed("0.1.0");
    bad.platforms["linux-x86_64"].signature = "";
    assert.equal(checkPublishedFeeds({ tag: "v0.1.0", stable: bad, prerelease: feed("0.1.0") }).ok, false);
    const foreign = feed("0.1.0");
    foreign.platforms["linux-x86_64"].url = "https://example.com/Oxide.AppImage";
    assert.equal(checkPublishedFeeds({ tag: "v0.1.0", stable: feed("0.1.0"), prerelease: foreign }).ok, false);
  });

  test("a missing feed fails", () => {
    assert.equal(checkPublishedFeeds({ tag: "v0.1.0", stable: undefined, prerelease: feed("0.1.0") }).ok, false);
  });

  test("feedUrls lists every package URL for the reachability check", () => {
    assert.equal(feedUrls(feed("0.1.0")).length, 5);
  });
});

describe("R2 release manifest and cleanup", () => {
  test("r2Deliverables lists the 9 website installers plus Oxide.app.tar.gz with exact R2 names", () => {
    const items = r2Deliverables("v1.2.3");
    const installerNames = items.filter((i) => !i.updaterOnly).map((i) => i.r2Name);
    assert.deepEqual(installerNames, [
      "Oxide_1.2.3_aarch64.dmg",
      "Oxide_1.2.3_x64-setup.exe",
      "Oxide_1.2.3_arm64-setup.exe",
      "Oxide_1.2.3_amd64.AppImage",
      "Oxide_1.2.3_amd64.deb",
      "Oxide-1.2.3-1.x86_64.rpm",
      "Oxide_1.2.3_aarch64.AppImage",
      "Oxide_1.2.3_arm64.deb",
      "Oxide-1.2.3-1.aarch64.rpm",
    ]);
    assert.ok(items.some((i) => i.updaterOnly && i.r2Name === "Oxide.app.tar.gz"));
  });

  test("buildWebsiteManifest produces the exact releases/latest.json schema for stable releases", () => {
    const installers = r2Deliverables("v1.2.3").filter((i) => !i.updaterOnly).map((i) => i.r2Name);
    const sizes = Object.fromEntries(installers.map((name, idx) => [name, 1000 + idx]));
    const manifest = buildWebsiteManifest({ tag: "v1.2.3", sizes });
    assert.equal(manifest.tag, "v1.2.3");
    assert.deepEqual(Object.keys(manifest.assets), installers);
    assert.deepEqual(manifest.assets["Oxide_1.2.3_aarch64.dmg"], {
      url: "https://dl.getoxide.dev/releases/v1.2.3/Oxide_1.2.3_aarch64.dmg",
      size: 1000,
    });
  });

  test("buildWebsiteManifest rejects pre-releases and missing sizes", () => {
    assert.throws(() => buildWebsiteManifest({ tag: "v1.2.3-rc.1", sizes: {} }), /pre-release/);
    assert.throws(() => buildWebsiteManifest({ tag: "v1.2.3", sizes: {} }), /Missing or invalid byte size/);
  });

  test("r2StaleReleaseKeys returns only older releases/v*/ keys and preserves latest.json and current tag", () => {
    const keys = [
      "releases/latest.json",
      "releases/v1.2.2/Oxide_1.2.2_aarch64.dmg",
      "releases/v1.2.3/Oxide_1.2.3_aarch64.dmg",
      "releases/v1.2.3/Oxide.app.tar.gz",
      "releases/v1.1.0/Oxide_1.1.0_amd64.deb",
      "other/file.txt",
    ];
    assert.deepEqual(r2StaleReleaseKeys({ tag: "v1.2.3", keys }), [
      "releases/v1.2.2/Oxide_1.2.2_aarch64.dmg",
      "releases/v1.1.0/Oxide_1.1.0_amd64.deb",
    ]);
    assert.throws(() => r2StaleReleaseKeys({ tag: "v1.2.3-rc.1", keys }), /pre-release/);
  });

  test("R2_SECRETS lists all required R2 secrets", () => {
    assert.deepEqual(R2_SECRETS, ["R2_ACCESS_KEY_ID", "R2_SECRET_ACCESS_KEY", "R2_ENDPOINT", "R2_BUCKET"]);
  });
});

describe("repositoryPlan", () => {
  const REPO_ASSETS = [
    "Oxide_1.2.3_amd64.deb", "Oxide_1.2.3_arm64.deb", "Oxide-1.2.3-1.x86_64.rpm", "Oxide-1.2.3-1.aarch64.rpm",
    "Oxide_1.2.3_amd64.AppImage", "Oxide_1.2.3_aarch64.dmg", "Oxide_1.2.3_x64-setup.exe", "latest.json",
  ];
  const RC_ASSETS = [
    "Oxide_1.3.0-rc.1_amd64.deb", "Oxide_1.3.0-rc.1_arm64.deb", "Oxide-1.3.0~rc.1-1.x86_64.rpm", "Oxide-1.3.0~rc.1-1.aarch64.rpm",
  ];

  test("the packages of a repository are the one .deb and one .rpm of each architecture, and nothing else", () => {
    const plan = repositoryPlan({ tag: "v1.2.3", repository: "getoxide/oxide", assetNames: REPO_ASSETS });
    assert.deepEqual(plan.debs, [
      { name: "Oxide_1.2.3_amd64.deb", arch: "amd64" },
      { name: "Oxide_1.2.3_arm64.deb", arch: "arm64" },
    ]);
    assert.deepEqual(plan.rpms, [
      { name: "Oxide-1.2.3-1.x86_64.rpm", arch: "x86_64" },
      { name: "Oxide-1.2.3-1.aarch64.rpm", arch: "aarch64" },
    ]);
  });

  test("a missing package is an error", () => {
    const without = REPO_ASSETS.filter((name) => name !== "Oxide-1.2.3-1.aarch64.rpm");
    assert.throws(() => repositoryPlan({ tag: "v1.2.3", repository: "getoxide/oxide", assetNames: without }), /Oxide-1\.2\.3-1\.aarch64\.rpm/);
    assert.throws(() => repositoryPlan({ tag: "main", repository: "getoxide/oxide", assetNames: [] }), /not a release tag/);
  });

  test("a stable release writes the DNF metadata, whose packages are on dl.getoxide.dev", () => {
    const { dnf, stable } = repositoryPlan({ tag: "v1.2.3", repository: "getoxide/oxide", assetNames: REPO_ASSETS });
    assert.equal(stable, true);
    assert.deepEqual(dnf, { publish: true, baseUrl: "https://dl.getoxide.dev/releases/v1.2.3/", sitePath: "rpm" });
  });

  test("a pre-release is signed for rehearsal but never enters the DNF repository", () => {
    const { dnf, stable } = repositoryPlan({ tag: "v1.3.0-rc.1", repository: "getoxide/oxide", assetNames: RC_ASSETS });
    assert.equal(stable, false);
    assert.equal(dnf.publish, false);
    assert.equal(dnf.baseUrl, "https://dl.getoxide.dev/releases/v1.3.0-rc.1/");
  });

  test("the APT repository is these release assets, next to the public key", () => {
    assert.deepEqual(APT_REPOSITORY_FILES, ["InRelease", "Release", "Packages"]);
    assert.deepEqual(REPOSITORY_KEY_FILES, ["oxide-repository.gpg", "oxide-repository.asc"]);
    assert.deepEqual(repositoryPlan({ tag: "v1.2.3", repository: "getoxide/oxide", assetNames: REPO_ASSETS }).aptFiles, [...APT_REPOSITORY_FILES, ...REPOSITORY_KEY_FILES]);
  });

  test("the release needs both repository secrets", () => {
    assert.deepEqual(REPOSITORY_SECRETS, ["OXIDE_REPOSITORY_SIGNING_KEY", "OXIDE_REPOSITORY_SIGNING_KEY_PASSPHRASE"]);
    assert.deepEqual(missingSecrets({ OXIDE_REPOSITORY_SIGNING_KEY: "-----BEGIN" }, REPOSITORY_SECRETS), ["OXIDE_REPOSITORY_SIGNING_KEY_PASSPHRASE"]);
  });
});

describe("repository index files", () => {
  test("the APT Release file pins the Packages index by SHA-256 and size and names both architectures", () => {
    // sha256("abc") is the NIST test vector.
    assert.equal(aptReleaseFile({ packagesText: "abc", date: "Thu, 26 Nov 2026 10:00:00 UTC" }), [
      "Origin: Oxide",
      "Label: Oxide",
      "Suite: stable",
      "Date: Thu, 26 Nov 2026 10:00:00 UTC",
      "Architectures: amd64 arm64",
      "Description: Oxide Linux packages",
      "SHA256:",
      " ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad 3 Packages",
      "",
    ].join("\n"));
  });

  test("the size is in bytes, not characters", () => {
    assert.match(aptReleaseFile({ packagesText: "é", date: "d" }), / 2 Packages\n$/);
  });

  test("the DNF repo file checks package and metadata signatures against the update site's key", () => {
    assert.equal(dnfRepoFile(), [
      "[oxide]",
      "name=Oxide",
      "baseurl=https://updates.getoxide.dev/rpm/",
      "enabled=1",
      "gpgcheck=1",
      "repo_gpgcheck=1",
      "gpgkey=https://updates.getoxide.dev/rpm/oxide-repository.asc",
      "metadata_expire=6h",
      "skip_if_unavailable=1",
      "",
    ].join("\n"));
  });

  test("the APT source file is the documented one-line source, signed by the Oxide keyring", () => {
    assert.equal(aptSourceFile(), "deb [signed-by=/usr/share/keyrings/oxide.gpg] https://updates.getoxide.dev/apt/ ./\n");
    assert.equal(APT_SOURCE_PATH, "/etc/apt/sources.list.d/oxide.list");
    assert.equal(APT_KEYRING_PATH, "/usr/share/keyrings/oxide.gpg");
    assert.equal(DNF_REPO_PATH, "/etc/yum.repos.d/oxide.repo");
  });

  test("repository files and the key are release assets, kept out of the notes' checksums", () => {
    for (const name of ["InRelease", "Release", "Packages", "oxide-repository.gpg", "oxide-repository.asc", "dnf-site.tar.gz"]) assert.ok(isRepositoryAsset(name), name);
    for (const name of ["Oxide-x64.deb", "Oxide-x64.rpm", "latest.json"]) assert.ok(!isRepositoryAsset(name), name);
    assert.equal(releaseChecksums("a  InRelease\nb  Oxide-x64.deb\nc  oxide-repository.asc\nd  dnf-site.tar.gz\n"), "b  Oxide-x64.deb\n");
  });
});

describe("published repositories", () => {
  const assetNames = ["Oxide_1.2.3_amd64.deb", "Oxide_1.2.3_arm64.deb", "Oxide-1.2.3-1.x86_64.rpm", "Oxide-1.2.3-1.aarch64.rpm"];
  const plan = repositoryPlan({ tag: "v1.2.3", repository: REPO, assetNames });
  const hashes = {
    "Oxide_1.2.3_amd64.deb": "a1", "Oxide_1.2.3_arm64.deb": "a2", "Oxide-1.2.3-1.x86_64.rpm": "b1", "Oxide-1.2.3-1.aarch64.rpm": "b2",
  };
  const stanza = (name, arch, sha) => `Package: oxide\nVersion: 1.2.3\nArchitecture: ${arch}\nFilename: ./${name}\nSize: 10\nSHA256: ${sha}\n`;
  const packagesText = [stanza("Oxide_1.2.3_amd64.deb", "amd64", "a1"), stanza("Oxide_1.2.3_arm64.deb", "arm64", "a2")].join("\n");
  const releaseText = aptReleaseFile({ packagesText, date: "d" });

  test("APT: an index that pins Packages and lists both architectures with the published hashes passes", () => {
    assert.equal(checkAptRepository({ plan, releaseText, packagesText, hashes }).ok, true);
  });

  test("APT: a Packages file the Release does not pin fails", () => {
    const result = checkAptRepository({ plan, releaseText, packagesText: packagesText + "\n", hashes });
    assert.equal(result.ok, false);
    assert.match(result.message, /Release/);
  });

  test("APT: a missing architecture, a wrong hash or a foreign package name fails", () => {
    const one = stanza("Oxide_1.2.3_amd64.deb", "amd64", "a1");
    assert.match(checkAptRepository({ plan, releaseText: aptReleaseFile({ packagesText: one, date: "d" }), packagesText: one, hashes }).message, /arm64/);
    const wrong = packagesText.replace("a2", "ff");
    assert.match(checkAptRepository({ plan, releaseText: aptReleaseFile({ packagesText: wrong, date: "d" }), packagesText: wrong, hashes }).message, /Oxide_1\.2\.3_arm64\.deb/);
    const foreign = packagesText.replace("Package: oxide", "Package: other");
    assert.equal(checkAptRepository({ plan, releaseText: aptReleaseFile({ packagesText: foreign, date: "d" }), packagesText: foreign, hashes }).ok, false);
  });

  const BASE = "https://dl.getoxide.dev/releases/v1.2.3/";
  const rpmEntry = (name, arch, sha, base = BASE) => `<package type="rpm"><name>oxide</name><arch>${arch}</arch><checksum type="sha256" pkgid="YES">${sha}</checksum><location xml:base="${base}" href="${name}"/></package>`;
  const primaryXml = `<metadata packages="2">${rpmEntry("Oxide-1.2.3-1.x86_64.rpm", "x86_64", "b1")}${rpmEntry("Oxide-1.2.3-1.aarch64.rpm", "aarch64", "b2")}</metadata>`;
  const repomd = `<repomd><data type="filelists"><checksum type="sha256">zz</checksum><location href="repodata/f.xml.gz"/></data><data type="primary"><checksum type="sha256">p1</checksum><open-checksum type="sha256">p0</open-checksum><location href="repodata/p1-primary.xml.gz"/></data></repomd>`;

  test("DNF: metadata whose primary hash matches and whose packages are the release's assets passes", () => {
    assert.equal(checkDnfRepository({ plan, repomd, primaryXml, primarySha256: "p1", hashes }).ok, true);
  });

  test("DNF: a primary file that does not match repomd fails", () => {
    const result = checkDnfRepository({ plan, repomd, primaryXml, primarySha256: "other", hashes });
    assert.equal(result.ok, false);
    assert.match(result.message, /repomd/);
  });

  test("DNF: a wrong package hash, a missing arch or a foreign location fails", () => {
    assert.match(checkDnfRepository({ plan, repomd, primaryXml: primaryXml.replace("b2", "ff"), primarySha256: "p1", hashes }).message, /aarch64\.rpm/);
    assert.equal(checkDnfRepository({ plan, repomd, primaryXml: `<metadata>${rpmEntry("Oxide-1.2.3-1.x86_64.rpm", "x86_64", "b1")}</metadata>`, primarySha256: "p1", hashes }).ok, false);
    assert.equal(checkDnfRepository({ plan, repomd, primaryXml: primaryXml.replaceAll(BASE, "https://example.com/"), primarySha256: "p1", hashes }).ok, false);
  });
});

describe("missingPresent", () => {
  test("names the secrets whose presence flag is not exactly true", () => {
    const env = { HAS_A: "true", HAS_B: "false", HAS_C: "" };
    assert.deepEqual(missingPresent(env, ["A", "B", "C", "D"]), ["B", "C", "D"]);
    assert.deepEqual(missingPresent(env, ["A"]), []);
    assert.deepEqual(missingPresent(undefined, ["A"]), ["A"]);
  });
});

describe("the repository pipeline", () => {
  const read = (name) => readFileSync(fileURLToPath(new URL(`../../.github/workflows/${name}`, import.meta.url)), "utf8");
  const stepsOf = (text) => text.split(/\n {6}- /);

  test("every release build checks the repository signing secrets before it builds anything", () => {
    const build = read("build.yml");
    const step = stepsOf(build).find((candidate) => candidate.includes("require-secrets"));
    for (const secret of REPOSITORY_SECRETS) {
      assert.ok(step.includes(`\${{ secrets.${secret} != '' }}`), `${secret} is not tested for presence by the check`);
      assert.match(step, new RegExp(`require-secrets --present .*${secret}`));
    }
    // The check never puts a key's value into the environment of the build jobs.
    for (const secret of [...REPOSITORY_SECRETS, ...UPDATE_SECRETS]) {
      assert.ok(!step.includes(`\${{ secrets.${secret} }}`), `${secret}'s value is exported by the check`);
    }
    for (const marker of ["./.github/actions/setup-rust", "cargo build --release --locked -p oxide-app"]) assert.ok(build.indexOf(marker) > build.indexOf("require-secrets"), marker);
  });

  test("signing happens in its own approved job, before the draft, and only that job holds the key", () => {
    const release = read("release.yml");
    const job = release.slice(release.indexOf("\n  repositories:"), release.indexOf("\n  publish:"));
    assert.match(job, /needs: build/);
    assert.match(job, /environment: release/);
    assert.ok(job.indexOf("require-secrets") > 0 && job.indexOf("require-secrets") < job.indexOf("sign-repositories.sh"), "the secrets are checked before anything is signed");
    for (const secret of REPOSITORY_SECRETS) assert.ok(job.includes(`secrets.${secret}`), secret);
    const publish = release.slice(release.indexOf("\n  publish:"));
    assert.match(publish, /needs: \[build, remote, repositories\]/);
    for (const secret of REPOSITORY_SECRETS) assert.ok(!publish.includes(secret), `${secret} reaches the publish job`);
    assert.ok(publish.indexOf("gh release create") > publish.indexOf("repository-release"), "the signed files are in the draft");
    for (const secret of REPOSITORY_SECRETS) assert.ok(!read("verify-release.yml").includes(secret), `${secret} reaches verify-release.yml`);
  });

  test("sign-repositories.sh makes its directories absolute before it changes directory", () => {
    // release.yml passes relative paths (linux, repository); the APT index is written from inside a temp folder.
    const script = readFileSync(fileURLToPath(new URL("./sign-repositories.sh", import.meta.url)), "utf8");
    const firstCd = script.search(/^\(cd "/m);
    assert.ok(firstCd > 0, "the script changes directory somewhere");
    for (const dir of ["packages", "out"]) {
      const resolved = script.indexOf(`\n${dir}=$(cd "$${dir}" && pwd)\n`);
      assert.ok(resolved > 0 && resolved < firstCd, `${dir} is made absolute before the first cd`);
    }
  });

  test("the signed .rpm files replace the unsigned ones before the checksums and attestations", () => {
    const publish = read("release.yml");
    const assemble = publish.slice(publish.indexOf("Assemble the deliverables"), publish.indexOf("Upload release metadata"));
    assert.ok(assemble.indexOf("staged-repository") > assemble.indexOf("-name '*.rpm'"), "the signed files are copied after the build's");
    assert.ok(assemble.indexOf("staged-repository") < assemble.indexOf("sha256sum"));
  });

  test("publishing deploys the update site from the release's DNF archive for a stable release only, then checks both repositories", () => {
    const verify = read("verify-release.yml");
    assert.match(verify, /repository-plan/);
    assert.match(verify, /steps\.plan\.outputs\.publish == 'true'/);
    assert.ok(!verify.includes("remote push origin"), "verify-release.yml must not push to an updates branch");
    for (const marker of ["cli.mjs check-apt", "cli.mjs check-dnf", "gpgv", "repomd.xml.asc", "updates.getoxide.dev/apt/", "updates.getoxide.dev/rpm/", "dnf-site.tar.gz"]) assert.ok(verify.includes(marker), marker);
  });
});

describe("missingSecrets", () => {
  test("lists the secrets that are unset or empty", () => {
    assert.deepEqual(missingSecrets({ A: "x", B: "", C: "  " }, ["A", "B", "C", "D"]), ["B", "C", "D"]);
    assert.deepEqual(missingSecrets({ A: "x" }, ["A"]), []);
  });
});

describe("the update pipeline", () => {
  const read = (name) => readFileSync(fileURLToPath(new URL(`../../.github/workflows/${name}`, import.meta.url)), "utf8");
  const SECRETS = UPDATE_SECRETS;

  test("a release build checks the update signing secrets before it builds anything", () => {
    const build = read("build.yml");
    const check = build.indexOf("require-secrets");
    assert.ok(check > 0, "build.yml never checks the secrets");
    assert.match(build.slice(check, check + 200), /OXIDE_UPDATE_SIGNING_KEY OXIDE_UPDATE_SIGNING_KEY_PASSWORD/);
    for (const marker of ["./.github/actions/setup-rust", "cargo build --release --locked -p oxide-app"]) {
      assert.ok(build.indexOf(marker) > check, `${marker} runs before the secrets are checked`);
    }
    // Only a release has secrets to check; CI builds stay unsigned.
    assert.match(build.split(/\n {6}- /).find((step) => step.includes("require-secrets")), /if: inputs\.release/);
  });

  test("no secret or step name in any workflow refers to Tauri", () => {
    for (const name of ["ci.yml", "build.yml", "release.yml", "verify-release.yml"]) {
      assert.doesNotMatch(read(name), /tauri/i, `${name} still mentions Tauri`);
    }
  });

  test("the compiled-in update public key is pinned to key id 692A8984428B953D", () => {
    const updatesRs = readFileSync(fileURLToPath(new URL("../../crates/oxide-core/src/updates/signature.rs", import.meta.url)), "utf8");
    const extracted = extractUpdatePublicKey(updatesRs);
    assert.equal(extracted.keyId, "692A8984428B953D");
  });

  test("verifyUpdaterPackages fails and names any package that does not verify", () => {
    const updatesRs = readFileSync(fileURLToPath(new URL("../../crates/oxide-core/src/updates/signature.rs", import.meta.url)), "utf8");
    const { pubkey } = extractUpdatePublicKey(updatesRs);
    const result = verifyUpdaterPackages({
      pubkey,
      packages: [{ name: "Oxide-x64.exe", data: Buffer.from("payload"), signature: "not-a-valid-sig" }],
    });
    assert.equal(result.ok, false);
    assert.match(result.message, /Oxide-x64\.exe/);
  });

  test("only release builds make updater packages, and only build steps see the key", () => {
    const build = read("build.yml");
    for (const step of build.split(/\n {6}- /)) {
      for (const secret of SECRETS) {
        if (step.includes(`secrets.${secret}`)) assert.match(step, /cargo build --release|Stage the release deliverables|require-secrets/, `${secret} is exposed to a step that neither builds nor checks it`);
      }
    }
  });

  test("the build stages deliverables and verifies updater signatures from the release manifest", () => {
    const build = read("build.yml");
    assert.match(build, /cli\.mjs stage /);
  });

  test("the Linux build packages AppImage, .deb, and .rpm and signs the updater package on release", () => {
    const build = read("build.yml");
    assert.match(build, /node tools\/package-linux\.mjs/);
    assert.match(build, /cli\.mjs sign-updater/);
    assert.ok(build.indexOf("tools/package-linux.mjs") < build.indexOf("cli.mjs stage"));
    assert.ok(build.indexOf("cli.mjs sign-updater") < build.indexOf("cli.mjs stage"));
  });

  test("the release publishes latest.json made from the signatures and keeps updater assets out of the notes", () => {
    const release = read("release.yml");
    assert.match(release, /cli\.mjs updater-feed "\$TAG"/);
    assert.match(release, /cli\.mjs release-checksums/);
    assert.ok(release.indexOf("updater-feed") < release.indexOf("sha256sum"), "the feed is written before the checksums and attestations cover it");
  });

  test("publishing deploys the update site, uploads stable installers to R2, and checks both feeds", () => {
    const verify = read("verify-release.yml");
    assert.match(verify, /wrangler@4\.168\.0/);
    assert.match(verify, /_redirects/);
    assert.match(verify, /cli\.mjs website-manifest/);
    assert.match(verify, /cli\.mjs r2-stale-keys/);
    assert.match(verify, /cli\.mjs check-feeds/);
    assert.match(verify, /cli\.mjs feed-urls/);
    assert.match(verify, /https:\/\/updates\.getoxide\.dev\/latest\.json/);
    assert.match(verify, /https:\/\/dl\.getoxide\.dev\/releases\/latest\.json/);
    // The workflow that verifies and deploys the site holds no signing key.
    for (const secret of SECRETS) assert.ok(!verify.includes(secret), `${secret} reaches verify-release.yml`);
  });

  test("prereleaseFeedUrl picks the newest non-draft release by semver with a latest.json asset", () => {
    const releases = [
      { tag_name: "v1.0.0-rc.3", draft: true, assets: [{ name: "latest.json", browser_download_url: "https://example.com/rc3.json" }] },
      { tag_name: "v1.0.0-rc.1", draft: false, assets: [{ name: "latest.json", browser_download_url: "https://example.com/rc1.json" }] },
      { tag_name: "v1.0.0-rc.2", draft: false, assets: [{ name: "latest.json", browser_download_url: "https://example.com/rc2.json" }] },
    ];
    assert.equal(prereleaseFeedUrl(releases), "https://example.com/rc2.json");
    assert.equal(prereleaseFeedUrl([]), undefined);
  });

  test("publishing first refuses a pre-release flag that disagrees with the tag, before anything is written", () => {
    const verify = read("verify-release.yml");
    assert.match(verify, /PRERELEASE: \$\{\{ github\.event\.release\.prerelease \}\}/);
    assert.match(verify, /cli\.mjs check-prerelease "\$TAG" "\$PRERELEASE"/);
    const first = verify.indexOf("check-prerelease");
    for (const later of ["gh release download", "wrangler"]) {
      assert.ok(first < verify.indexOf(later), `the flag is checked before ${later}`);
    }
  });

  test("the pipeline's feed address is the one compiled into the app", () => {
    const core = readFileSync(fileURLToPath(new URL("../../crates/oxide-core/src/updates.rs", import.meta.url)), "utf8");
    const verify = read("verify-release.yml");
    assert.ok(core.includes("https://updates.getoxide.dev/latest.json"));
    assert.ok(verify.includes("https://updates.getoxide.dev/latest.json"));
  });

  test("release.yml assembles every promised asset, signs and attests them, and attaches only lightweight verification files", () => {
    const release = read("release.yml");
    assert.doesNotMatch(release, /audit-js/i, "release.yml still mentions audit-js");
    const assemble = release.slice(release.indexOf("Assemble the deliverables"), release.indexOf("Upload release metadata"));
    for (const pattern of ["*.dmg", "*.exe", "*.AppImage", "*.deb", "*.rpm", "*.app.tar.gz", "*.sig"]) {
      assert.ok(assemble.includes(pattern), `Assemble step missing ${pattern}`);
    }
    assert.match(assemble, /staged-repository\/\*/);
    assert.match(assemble, /updater-feed "\$TAG" release > deliverables\/latest\.json/);
    assert.match(assemble, /r2-stage "\$TAG" release deliverables/);
    assert.ok(release.indexOf("sha256sum") < release.indexOf("attest-build-provenance"), "checksums before attestation");
    assert.ok(release.indexOf("attest-build-provenance") < release.indexOf("gh release create"), "attestation before draft creation");
    assert.match(release, /gh release create "\$TAG" metadata\/SHA256SUMS\.txt/);
    assert.match(release, /case "\$TAG" in \*-\*\) flags\+=\(--prerelease\) ;; esac/);
  });

  test("verify-release.yml chains verify -> deploy-site -> update-feeds -> linux-repositories and reports failures", () => {
    const verify = read("verify-release.yml");
    const jobBlock = (name) => {
      const start = verify.indexOf(`\n  ${name}:`);
      assert.ok(start >= 0, `verify-release.yml missing job ${name}`);
      const next = verify.slice(start + 1).search(/\n  [a-z][\w-]*:/);
      return next >= 0 ? verify.slice(start, start + 1 + next) : verify.slice(start);
    };
    assert.match(jobBlock("verify"), /sha256sum --check/);
    assert.match(jobBlock("verify"), /gh attestation verify/);
    assert.match(jobBlock("deploy-site"), /needs: verify/);
    assert.match(jobBlock("update-feeds"), /needs: deploy-site/);
    assert.match(jobBlock("linux-repositories"), /needs: update-feeds/);
    for (const name of ["verify", "deploy-site", "update-feeds", "linux-repositories"]) {
      const block = jobBlock(name);
      assert.match(block, /if: failure\(\)/, `${name} missing failure handler`);
      assert.match(block, /--label needs-triage/, `${name} failure handler missing needs-triage label`);
    }
  });

  test("an -rc tag signs all 5 updater packages, builds latest.json, verifies every signature, and passes checkPublishedFeeds", () => {
    const tag = "v1.0.3-rc.1";
    const version = "1.0.3-rc.1";
    const { publicKey, secretKey } = generateMinisignKeypair();
    const payloads = new Map();
    const signatures = {};
    for (const { asset } of UPDATER_PLATFORMS) {
      const data = Buffer.from(`payload-for-${asset}`);
      payloads.set(asset, data);
      signatures[asset] = signUpdaterPackage({ secretKey, data, fileName: asset, version });
    }
    const feed = buildUpdateFeed({ tag, repository: "getoxide/oxide", signatures, pubDate: "2026-12-03T00:00:00Z" });
    assert.equal(feed.version, version);
    assert.deepEqual(Object.keys(feed.platforms), UPDATER_PLATFORMS.map((p) => p.key));
    const verified = verifyUpdaterPackages({
      pubkey: publicKey,
      packages: UPDATER_PLATFORMS.map(({ key, asset }) => ({
        name: asset,
        data: payloads.get(asset),
        signature: feed.platforms[key].signature,
      })),
    });
    assert.equal(verified.ok, true, verified.message);
    const stableFeed = {
      version: "1.0.2",
      platforms: { "darwin-aarch64": { url: "https://github.com/getoxide/oxide/releases/download/v1.0.2/Oxide.app.tar.gz", signature: "sig" } },
    };
    assert.equal(checkPublishedFeeds({ tag, stable: stableFeed, prerelease: feed }).ok, true);
    assert.equal(checkPublishedFeeds({ tag, stable: feed, prerelease: feed }).ok, false);
  });
});

describe("supply-chain policy", () => {
  const repoFile = (path) => readFileSync(fileURLToPath(new URL(`../../${path}`, import.meta.url)), "utf8");

  test("dependency-review allow-licenses matches deny.toml allowlist", () => {
    const deny = repoFile("deny.toml");
    const allowBlock = deny.match(/\[licenses\][\s\S]*?allow\s*=\s*\[([\s\S]*?)\]/);
    assert.ok(allowBlock, "deny.toml must define [licenses] allow");
    const denyLicences = [...allowBlock[1].matchAll(/"([^"]+)"/g)].map((m) => m[1]).sort();
    assert.ok(denyLicences.length > 0);

    const ci = repoFile(".github/workflows/ci.yml");
    const reviewBlock = ci.match(/allow-licenses:\s*>-\s*\n((?:[ \t]{12,}[^\n]+\n?)+)/);
    assert.ok(reviewBlock, "ci.yml must define dependency-review allow-licenses");
    const ciLicences = reviewBlock[1].split(",").map((s) => s.trim()).filter(Boolean).sort();
    assert.deepEqual(ciLicences, denyLicences);
  });

  test("every GPUI-stack crate in Cargo.lock is in the manual-review Dependabot group and never auto-merges", () => {
    const lock = repoFile("Cargo.lock");
    const gpuiCrates = [...new Set([...lock.matchAll(/^name = "(gpui-[^"]+)"$/gm)].map((m) => m[1]))].sort();
    assert.ok(gpuiCrates.length > 0, "Cargo.lock must contain gpui-* crates");

    const dependabot = repoFile(".github/dependabot.yml");
    const groupMatch = dependabot.match(/\bgpui-kit:\s*\n\s+patterns:\s*\[([^\]]+)\]/);
    assert.ok(groupMatch, "dependabot.yml must define the gpui-kit group patterns");
    const patterns = [...groupMatch[1].matchAll(/"([^"]+)"/g)].map((m) => m[1]);
    const matchers = patterns.map((p) => new RegExp(`^${p.replace(/[.+?^${}()|[\]\\]/g, "\\$&").replaceAll("*", ".*")}$`));

    const uncovered = gpuiCrates.filter((crate) => !matchers.some((re) => re.test(crate)));
    assert.deepEqual(uncovered, [], `GPUI crates missing from dependabot gpui-kit group: ${uncovered.join(", ")}`);

    for (const crate of gpuiCrates) {
      const decision = dependabotDecision([{
        dependencyName: crate,
        updateType: "version-update:semver-patch",
        prevVersion: "1.0.0",
        newVersion: "1.0.1",
        dependencyGroup: "gpui-kit",
      }]);
      assert.equal(decision.decision, "manual", `${crate} in gpui-kit group must never auto-merge`);
    }
    assert.match(repoFile(".github/workflows/dependabot-auto-merge.yml"), /manual-review/);
  });
});

describe("CI network resilience", () => {
  const read = (name) => readFileSync(fileURLToPath(new URL(`../../.github/workflows/${name}`, import.meta.url)), "utf8");

  test("zizmor runs offline in CI and online daily in advisories.yml with issue reporting", () => {
    const ci = read("ci.yml");
    const zizmorStep = ci.split(/\n {6}- /).find((step) => step.includes("name: zizmor"));
    assert.ok(zizmorStep, "ci.yml has a zizmor step");
    assert.match(zizmorStep, /zizmor --offline\b/);
    assert.doesNotMatch(zizmorStep, /GH_TOKEN/);

    const advisories = read("advisories.yml");
    assert.match(advisories, /zizmor --format/);
    assert.doesNotMatch(advisories, /zizmor --offline/);
    assert.match(advisories, /gh issue (create|comment)/);
  });

  test("changes job retries changed-files listing with a short timeout and fails open", () => {
    const ci = read("ci.yml");
    const step = ci.split(/\n {6}- /).find((entry) => entry.includes("name: List the changed files"));
    assert.ok(step, "ci.yml has a List the changed files step");
    const timeout = Number(step.match(/timeout-minutes:\s*(\d+)/)?.[1]);
    assert.ok(timeout > 0 && timeout <= 2, `expected timeout-minutes <= 2, got ${timeout}`);
    assert.match(step, /\btimeout\s+\d+s?\s+gh api\b/);
    assert.match(step, /\bfor\s+\w+\s+in\b/);
    assert.match(step, /rm -f\s+"?\$\{RUNNER_TEMP\}\/changed-files\.txt"?/);
    assert.match(step, /GitHub API/);
    assert.match(step, /exit 0/);
  });

  test("every network-dependent step in ci.yml has a step timeout of at most 2 minutes and names the service on failure", () => {
    const ci = read("ci.yml");
    const isNetworkStep = (step) =>
      /^\s*uses:/m.test(step) ||
      /\b(gh api|rustup|curl|pip install|cargo deny|apt-get)\b/.test(step) ||
      /https?:\/\//.test(step) ||
      (/^\s*(?:run:\s*)?zizmor\b/m.test(step) && !/--offline\b/.test(step));

    const steps = ci
      .split(/\n {2}(?=[a-z][\w-]*:$)/m)
      .flatMap((job) => job.split(/\n {6}- /).slice(1));
    const networkSteps = steps.filter(isNetworkStep);
    assert.ok(networkSteps.length >= 10, `expected at least 10 network steps, found ${networkSteps.length}`);

    for (const step of networkSteps) {
      const label = step.split("\n")[0].trim();
      const timeout = Number(step.match(/^\s*timeout-minutes:\s*(\d+)/m)?.[1]);
      // setup-rust runs Swatinem/rust-cache in Post on main, where compressing Windows target/ exceeds 2 minutes.
      const limit = step.includes("uses: ./.github/actions/setup-rust") ? 10 : 2;
      assert.ok(timeout > 0 && timeout <= limit, `network step "${label}" must set timeout-minutes <= ${limit} (got ${timeout})`);
    }

    for (const service of ["GitHub API", "Rustup", "GitHub Releases", "crates.io", "PyPI", "Dependency Review API"]) {
      assert.ok(ci.includes(service), `ci.yml failure messages must name ${service}`);
    }
  });

  test("every network-dependent step in build.yml has a step timeout of at most 2 minutes", () => {
    const build = read("build.yml");
    const isNetworkStep = (step) =>
      /^\s*uses:/m.test(step) ||
      /\b(pip install|package-linux\.mjs|package-windows\.mjs)\b/.test(step);

    const steps = build
      .split(/\n {2}(?=[a-z][\w-]*:$)/m)
      .flatMap((job) => job.split(/\n {6}- /).slice(1));
    const networkSteps = steps.filter(isNetworkStep);
    assert.ok(networkSteps.length >= 7, `expected at least 7 network steps in build.yml, found ${networkSteps.length}`);

    for (const step of networkSteps) {
      const label = step.split("\n")[0].trim();
      const timeout = Number(step.match(/^\s*timeout-minutes:\s*(\d+)/m)?.[1]);
      // setup-rust runs Swatinem/rust-cache in Post on main, where compressing Windows target/ exceeds 2 minutes.
      const limit = step.includes("uses: ./.github/actions/setup-rust") ? 10 : 2;
      assert.ok(timeout > 0 && timeout <= limit, `build.yml network step "${label}" must set timeout-minutes <= ${limit} (got ${timeout})`);
    }
  });

  test("build.yml uses a single deduplicated Sign and verify CI updater package step", () => {
    const build = read("build.yml");
    const matches = build.match(/name:\s*Sign and verify CI.*updater package/g) ?? [];
    assert.deepEqual(matches, ["name: Sign and verify CI updater package"]);
  });

  test("docs/devops.md lists nsis and nsis_tauri_utils with versions and SHA-256 hashes", () => {
    const devops = readFileSync(fileURLToPath(new URL("../../docs/devops.md", import.meta.url)), "utf8");
    const pinnedSection = devops.split("## Pinned versions Dependabot can't bump")[1]?.split("\n## ")[0] ?? "";
    assert.match(pinnedSection, /\bnsis\b.*3\.11/);
    assert.match(pinnedSection, /c7d27f780ddb6cffb4730138cd1591e841f4b7edb155856901cdf5f214394fa1/);
    assert.match(pinnedSection, /\bnsis_tauri_utils\b.*0\.6\.1/);
    assert.match(pinnedSection, /83aede92017ac290a7f2bd606b01950cab2c0e88093d5f2dc9d2ae83bd94db96/);
  });
});

describe("RELEASE_MANIFEST", () => {
  test("every shipped platform has runner, target, launch, updater, and deliverables", () => {
    assert.deepEqual(
      RELEASE_MANIFEST.map((entry) => entry.platform),
      ["macos-aarch64", "windows-x64", "windows-aarch64", "linux-x64", "linux-aarch64"],
    );
    for (const entry of RELEASE_MANIFEST) {
      assert.ok(entry.runner, `${entry.platform} missing runner`);
      assert.ok(entry.target, `${entry.platform} missing target`);
      assert.ok(entry.launch?.executable, `${entry.platform} missing launch.executable`);
      assert.ok(entry.updater?.key && entry.updater?.asset, `${entry.platform} missing updater`);
      assert.ok(entry.deliverables.length > 0, `${entry.platform} has no deliverables`);
      assert.ok(
        entry.deliverables.some((d) => d.name === entry.updater.asset),
        `${entry.platform} updater asset ${entry.updater.asset} is not in deliverables`,
      );
    }
  });

  test("INSTALLERS and UPDATER_PLATFORMS derive from RELEASE_MANIFEST", () => {
    const manifestInstallers = RELEASE_MANIFEST.flatMap((p) => p.deliverables.filter((d) => !d.updaterOnly).map((d) => d.name));
    assert.deepEqual(new Set(INSTALLERS.map((i) => i.name)), new Set(manifestInstallers));
    assert.deepEqual(UPDATER_PLATFORMS, RELEASE_MANIFEST.map((p) => p.updater));
  });

  test("buildMatrix derives runners and targets from RELEASE_MANIFEST", () => {
    const matrix = buildMatrix();
    assert.equal(matrix.length, RELEASE_MANIFEST.length);
    assert.deepEqual(matrix[0], {
      platform: "macos-aarch64",
      label: "macos",
      runner: "macos-26",
      target: "aarch64-apple-darwin",
    });
  });

  test("ci.yml, release.yml, and build.yml matrices and runners match RELEASE_MANIFEST", () => {
    const readWf = (name) => readFileSync(fileURLToPath(new URL(`../../.github/workflows/${name}`, import.meta.url)), "utf8");
    const ci = readWf("ci.yml");
    const release = readWf("release.yml");
    const build = readWf("build.yml");
    const runners = JSON.parse(build.match(/fromJSON\('([^']+)'\)/)[1]);
    assert.match(ci, /bundlePlatforms:\s*\$\{\{\s*steps\.lanes\.outputs\.bundlePlatforms\s*\}\}/);
    assert.match(ci, /bundleMatrix:\s*\$\{\{\s*steps\.lanes\.outputs\.bundleMatrix\s*\}\}/);
    assert.match(ci, /include:\s*\$\{\{\s*fromJSON\(needs\.changes\.outputs\.bundleMatrix\)\s*\}\}/);
    for (const { platform, runner } of buildMatrix()) {
      assert.ok(release.includes(platform), `release.yml missing ${platform}`);
      assert.equal(runners[platform], runner, `build.yml runner mismatch for ${platform}`);
    }
  });

  test("stagePlan maps bundle outputs to staged release names and signatures", () => {
    const mac = stagePlan({
      platform: "macos-aarch64",
      version: "1.0.2",
      bundleFiles: ["dmg/Oxide_1.0.2_aarch64.dmg", "macos/Oxide.app.tar.gz", "macos/Oxide.app.tar.gz.sig"],
    });
    assert.deepEqual(mac.copies, [
      { from: "dmg/Oxide_1.0.2_aarch64.dmg", to: "Oxide.dmg" },
      { from: "macos/Oxide.app.tar.gz", to: "Oxide.app.tar.gz" },
      { from: "macos/Oxide.app.tar.gz.sig", to: "Oxide.app.tar.gz.sig" },
    ]);

    const linux = stagePlan({
      platform: "linux-x64",
      version: "1.0.2",
      bundleFiles: [
        "appimage/Oxide_1.0.2_amd64.AppImage",
        "appimage/Oxide_1.0.2_amd64.AppImage.sig",
        "deb/Oxide_1.0.2_amd64.deb",
        "rpm/Oxide-1.0.2-1.x86_64.rpm",
      ],
    });
    assert.deepEqual(linux.copies, [
      { from: "appimage/Oxide_1.0.2_amd64.AppImage", to: "Oxide-x64.AppImage" },
      { from: "appimage/Oxide_1.0.2_amd64.AppImage.sig", to: "Oxide-x64.AppImage.sig" },
      { from: "deb/Oxide_1.0.2_amd64.deb", to: "Oxide-x64.deb" },
      { from: "rpm/Oxide-1.0.2-1.x86_64.rpm", to: "Oxide-x64.rpm" },
    ]);

    assert.throws(
      () => stagePlan({ platform: "windows-x64", version: "1.0.2", bundleFiles: [] }),
      /Oxide_1\.0\.2_x64-setup\.exe/,
    );
  });

  test("build.yml packages macOS with hash-checked dmgbuild and verifies the updater signature in CI and release", () => {
    const build = readFileSync(fileURLToPath(new URL("../../.github/workflows/build.yml", import.meta.url)), "utf8");
    assert.match(build, /--require-hashes[\s\S]*macos-requirements\.txt/);
    assert.match(build, /tools\/packaging\/macos\.mjs/);
    assert.match(build, /tools\/ci\/cli\.mjs keygen/);
    assert.match(build, /tools\/ci\/cli\.mjs sign-updater/);
    assert.match(build, /tools\/ci\/cli\.mjs stage/);
    assert.match(build, /staged\/\*/);
  });
});

describe("CI Rust and packaging caches", () => {
  const readRepo = (rel) => readFileSync(fileURLToPath(new URL(`../../${rel}`, import.meta.url)), "utf8");

  test("setup-rust scopes caches per lane and OS/platform via shared-key", () => {
    const action = readRepo(".github/actions/setup-rust/action.yml");
    assert.match(action, /cache-key:/);
    assert.match(action, /shared-key:\s*\$\{\{\s*inputs\.cache-key\s*\}\}/);
    assert.match(action, /save-if:\s*\$\{\{\s*inputs\.save-cache\s*\}\}/);
  });

  test("ci.yml rust lane keys caches by matrix label and saves only on main", () => {
    const ci = readRepo(".github/workflows/ci.yml");
    const rustJob = ci.slice(ci.indexOf("\n  rust:"), ci.indexOf("\n  supply-chain:"));
    assert.match(rustJob, /cache-key:\s*rust-\$\{\{\s*matrix\.label\s*\}\}/);
    assert.match(rustJob, /save-cache:\s*\$\{\{\s*github\.ref == 'refs\/heads\/main'\s*\}\}/);
  });

  test("build.yml keys caches by platform, saves on main CI pushes only, and disables cache on release", () => {
    const build = readRepo(".github/workflows/build.yml");
    assert.match(build, /cache-key:\s*bundle-\$\{\{\s*inputs\.platform\s*\}\}/);
    assert.match(build, /save-cache:\s*\$\{\{\s*!inputs\.release && github\.ref == 'refs\/heads\/main'\s*\}\}/);
    assert.match(build, /use-cache:\s*\$\{\{\s*!inputs\.release\s*\}\}/);
  });

  test("cachePrunePlan keeps the newest cache per slot on main and deletes superseded or legacy Rust caches", () => {
    assert.deepEqual(RUST_CACHE_SLOTS, [
      "rust-macos",
      "rust-windows",
      "rust-linux",
      "bundle-macos-aarch64",
      "bundle-windows-x64",
      "bundle-windows-aarch64",
      "bundle-linux-x64",
      "bundle-linux-aarch64",
    ]);

    const caches = [
      { id: 1, key: "v0-rust-rust-linux-linux-abc", ref: "refs/heads/main", created_at: "2026-12-01T00:00:00Z", size_in_bytes: 1000 },
      { id: 2, key: "v0-rust-rust-linux-linux-def", ref: "refs/heads/main", created_at: "2026-12-02T00:00:00Z", size_in_bytes: 1200 },
      { id: 3, key: "v0-rust-bundle-linux-x64-linux-111", ref: "refs/heads/main", created_at: "2026-12-02T01:00:00Z", size_in_bytes: 900 },
      { id: 4, key: "v0-rust-Linux-legacy-key", ref: "refs/heads/main", created_at: "2026-12-01T00:00:00Z", size_in_bytes: 1500 },
      { id: 5, key: "v0-rust-rust-linux-linux-pr", ref: "refs/pull/42/merge", created_at: "2026-12-02T02:00:00Z", size_in_bytes: 1000 },
      { id: 6, key: "node-modules-unrelated", ref: "refs/heads/main", created_at: "2026-12-01T00:00:00Z", size_in_bytes: 500 },
    ];

    const plan = cachePrunePlan(caches);
    assert.deepEqual(plan.keep.map((c) => c.id), [2, 3]);
    assert.deepEqual(plan.delete.map((c) => c.id), [1, 4]);
    assert.equal(plan.totalKeptBytes, 2100);
    assert.equal(plan.totalDeletedBytes, 2500);
  });

  test("ci.yml prunes superseded main caches after gate with minimal actions:write permission", () => {
    const ci = readRepo(".github/workflows/ci.yml");
    const prune = ci.slice(ci.indexOf("\n  prune-caches:"));
    assert.ok(ci.includes("\n  prune-caches:"), "ci.yml defines prune-caches job");
    assert.match(prune, /needs:\s*\[?gate\]?/);
    assert.match(prune, /if:\s*always\(\)\s*&&\s*github\.ref == 'refs\/heads\/main'/);
    assert.match(prune, /actions:\s*write/);
    assert.match(prune, /cli\.mjs prune-caches/);
    assert.match(prune, /gh api -X DELETE/);
    // Only prune-caches holds actions: write in ci.yml.
    const beforePrune = ci.slice(0, ci.indexOf("\n  prune-caches:"));
    assert.doesNotMatch(beforePrune, /actions:\s*write/);
  });

  test("docs/devops.md documents the Rust and bundle caching strategy and 10 GB budget", () => {
    const devops = readRepo("docs/devops.md");
    assert.match(devops, /10\s*GB/);
    assert.match(devops, /prune-caches/);
    assert.match(devops, /actions:\s*write/);
  });
});

describe("startup check policy", () => {
  const repoFile = (rel) => readFileSync(fileURLToPath(new URL(`../../${rel}`, import.meta.url)), "utf8");

  test("install-linux-deps installs xvfb and mesa-vulkan-drivers on Linux for headless startup checks", () => {
    const action = repoFile(".github/actions/install-linux-deps/action.yml");
    assert.match(action, /\bxvfb\b/);
    assert.match(action, /\bmesa-vulkan-drivers\b/);
  });

  test("ci.yml runs startup-check on the debug binary across macOS, Windows, and Linux", () => {
    const ci = repoFile(".github/workflows/ci.yml");
    assert.match(ci, /cargo build --locked -p oxide-app/);
    assert.match(ci, /tools\/ci\/startup-check\.mjs --os "\$\{\{ matrix\.label \}\}"/);
  });

  test("build.yml runs startup-check on the packaged macOS, Linux, and Windows apps", () => {
    const build = repoFile(".github/workflows/build.yml");
    assert.match(build, /tar -xzf target\/release\/bundle\/macos\/Oxide\.app\.tar\.gz/);
    assert.match(build, /tools\/ci\/startup-check\.mjs --os "\$PLATFORM" --binary "\$\{app_dir\}\/Oxide\.app\/Contents\/MacOS\/oxide-app"/);
    assert.match(build, /APPIMAGE_EXTRACT_AND_RUN: "1"/);
    assert.match(build, /tools\/ci\/startup-check\.mjs --os "\$PLATFORM" --binary "\$appimage"/);
    assert.match(build, /tools\/ci\/startup-check\.mjs --os "\$PLATFORM" --binary "\$\{install_dir\}\/oxide-app\.exe"/);
  });

  test("ADR-0016 records that OXIDE_STARTUP_CHECK=1 is honoured in release builds", () => {
    const adr = repoFile("docs/adr/0016-security-boundaries.md");
    assert.match(adr, /OXIDE_STARTUP_CHECK=1/);
    assert.match(adr, /release builds/);
  });
});

describe("pipeline docs and workflow vocabulary", () => {
  const repoRoot = fileURLToPath(new URL("../..", import.meta.url));
  const readRepo = (rel) => readFileSync(join(repoRoot, rel), "utf8");
  const FORBIDDEN_PIPELINE_TERMS = [
    /\btauri\b/i,
    /\bwebview\b/i,
    /\breact\b/i,
    /\bpnpm\b/i,
    /\bjs audit\b/i,
    /\baudit-js\b/i,
    /\bstill required\b/i,
    /\bstill to come\b/i,
  ];
  const findForbiddenTerms = (text) =>
    FORBIDDEN_PIPELINE_TERMS.filter((pattern) => pattern.test(text)).map((pattern) => pattern.source);

  test("forbidden-term detector catches each legacy pipeline term", () => {
    for (const sample of [
      "Built with Tauri",
      "uses a webview",
      "React frontend",
      "run pnpm install",
      "JS audit job",
      "audit-js step",
      "packaging is still required",
      "signing is still to come",
    ]) {
      assert.ok(findForbiddenTerms(sample).length > 0, `expected detector to catch: ${sample}`);
    }
    assert.deepEqual(findForbiddenTerms("Pure-Rust GPUI pipeline with cargo-deny and startup-check"), []);
  });

  test("pipeline docs and workflows contain no Tauri, webview, React, pnpm, JS audit, or still-required packaging terms", () => {
    const workflowFiles = readdirSync(join(repoRoot, ".github/workflows"))
      .filter((name) => name.endsWith(".yml") || name.endsWith(".yaml"))
      .sort()
      .map((name) => `.github/workflows/${name}`);
    const scopedFiles = [
      "docs/devops.md",
      "CONTRIBUTING.md",
      ".github/pull_request_template.md",
      ".github/copilot-instructions.md",
      ...workflowFiles,
    ];

    for (const rel of scopedFiles) {
      const hits = findForbiddenTerms(readRepo(rel));
      assert.deepEqual(hits, [], `${rel} contains forbidden legacy vocabulary: ${hits.join(", ")}`);
    }
  });

  test("docs/devops.md documents startup-check in ci.yml and build.yml", () => {
    const devops = readRepo("docs/devops.md");
    assert.match(devops, /startup-check\.mjs/);
    assert.match(devops, /OXIDE_STARTUP_CHECK/);
  });
});

describe("oxide-remote release pipeline", () => {
  const repoRoot = fileURLToPath(new URL("../..", import.meta.url));
  const readRepo = (rel) => readFileSync(join(repoRoot, rel), "utf8");

  test("OXIDE_REMOTE_TARGETS covers linux-x86_64, linux-aarch64, macos-arm64, and macos-x86_64", () => {
    assert.deepEqual(
      OXIDE_REMOTE_TARGETS.map((entry) => entry.target),
      ["linux-x86_64", "linux-aarch64", "macos-arm64", "macos-x86_64"],
    );
    for (const entry of OXIDE_REMOTE_TARGETS) {
      assert.ok(entry.rustTarget, `${entry.target} missing rustTarget`);
      assert.ok(entry.runner, `${entry.target} missing runner`);
      assert.equal(entry.artifact, `oxide-remote-${entry.target}`);
    }
  });

  test("checkRemoteBinarySignature and verifyRemotePackages validate minisign signature, trusted comment, and sha256", async () => {
    const { createHash } = await import("node:crypto");
    const keys = generateMinisignKeypair({ password: "secret" });
    const data = Buffer.from("oxide-remote-elf-binary");
    const sha256 = createHash("sha256").update(data).digest("hex");
    const signature = signUpdaterPackage({
      secretKey: keys.secretKey,
      password: "secret",
      data,
      fileName: "oxide-remote-linux-x86_64",
      version: "1.0.6",
    });

    assert.equal(
      checkRemoteBinarySignature({
        pubkey: keys.publicKey,
        signature,
        sha256,
        data,
        target: "linux-x86_64",
        version: "1.0.6",
      }).ok,
      true,
    );
    assert.equal(
      checkRemoteBinarySignature({
        pubkey: keys.publicKey,
        signature,
        sha256: "0".repeat(64),
        data,
        target: "linux-x86_64",
        version: "1.0.6",
      }).ok,
      false,
    );
    assert.equal(
      checkRemoteBinarySignature({
        pubkey: keys.publicKey,
        signature,
        sha256,
        data,
        target: "linux-aarch64",
        version: "1.0.6",
      }).ok,
      false,
    );
    assert.equal(
      checkRemoteBinarySignature({
        pubkey: keys.publicKey,
        signature,
        sha256,
        data,
        target: "linux-x86_64",
        version: "1.0.7",
      }).ok,
      false,
    );
    assert.equal(
      verifyRemotePackages({
        pubkey: keys.publicKey,
        version: "1.0.6",
        packages: [{ target: "linux-x86_64", data, signature, sha256 }],
      }).ok,
      true,
    );
  });

  test("oxide-remote.yml, release.yml, and docs/devops.md wire oxide-remote build, minisign signing, and verification", () => {
    const oxideRemote = readRepo(".github/workflows/oxide-remote.yml");
    const release = readRepo(".github/workflows/release.yml");
    const devops = readRepo("docs/devops.md");
    assert.match(oxideRemote, /sign-remote/);
    assert.match(oxideRemote, /verify-remote/);
    for (const target of ["macos-x86_64", "macos-arm64", "linux-x86_64", "linux-aarch64"]) {
      assert.match(oxideRemote, new RegExp(`target: ${target}`));
    }
    assert.match(release, /verify-remote/);
    assert.match(release, /oxide-remote-/);
    assert.doesNotMatch(
      release,
      /gh release create[^\n]*oxide-remote/,
      "oxide-remote binaries belong on R2, not on GitHub Releases",
    );
    assert.match(devops, /oxide-remote/);
  });

  test("oxide-remote.yml triggers only on oxide-remote's own paths, never on the GPUI app or oxide-platform", () => {
    const oxideRemote = readRepo(".github/workflows/oxide-remote.yml");
    // The `paths:` filter of both the pull_request and the push trigger, as quoted list entries.
    const triggers = [...oxideRemote.matchAll(/^ {4}paths:\n((?: {6}- "[^"]+"\n)+)/gm)]
      .map(([, block]) => [...block.matchAll(/- "([^"]+)"/g)].map((match) => match[1]));
    assert.ok(triggers.length >= 2, "expected a paths filter on both the pull_request and the push trigger");
    for (const trigger of triggers) {
      // The daemon links oxide-platform, but a platform-only change must not run this release
      // build matrix: the CI `rust` lane compiles and tests the whole workspace on every crates change.
      assert.deepEqual(new Set(trigger), new Set([
        "crates/oxide-remote/**",
        "Cargo.toml",
        "Cargo.lock",
        "tools/ci/**",
        ".github/workflows/oxide-remote.yml",
      ]));
    }
  });
});
