// Thin wrapper over policy.mjs: read files and environment variables, print
// the decision, write step outputs, exit non-zero on a failed check.
//
//   node tools/ci/cli.mjs lanes <changed-files.txt>    env GITHUB_EVENT_NAME, CHANGED_FILES_TOTAL
//   node tools/ci/cli.mjs gate                          env NEEDS_JSON (toJSON(needs)), GITHUB_EVENT_NAME
//   node tools/ci/cli.mjs pr-title                      env PR_TITLE
//   node tools/ci/cli.mjs release-version <tag>
//   node tools/ci/cli.mjs check-prerelease <tag> <true|false>   fails when the release's pre-release flag disagrees with its tag
//   node tools/ci/cli.mjs release-notes <tag> [<previous-tag>]
//   node tools/ci/cli.mjs downloads <dir>               prints the Downloads table for the installers in <dir>
//   node tools/ci/cli.mjs require-secrets [--present] <NAME>...   fails naming each secret the environment leaves unset or empty
//                                                       (--present: reads HAS_<NAME>=true|false flags instead of values)
//   node tools/ci/cli.mjs matrix                        prints the build matrix JSON from RELEASE_MANIFEST
//   node tools/ci/cli.mjs keygen                        prints a throwaway minisign keypair as JSON
//   node tools/ci/cli.mjs sign-updater <file> <version> [out.sig]   signs an updater package in Node
//   node tools/ci/cli.mjs stage <platform> <version> <bundle-dir> <staged-dir> [--pubkey <b64>]   stages deliverables and verifies updater signature
//   node tools/ci/cli.mjs updater-feed <tag> <dir>      prints latest.json from the packages' .sig files in <dir>; fails unless
//                                                       each .sig verifies its package against the app's updater pubkey
//   node tools/ci/cli.mjs r2-stage <tag> <in-dir> <out-dir>   copies deliverables from staged names to R2 versioned names
//   node tools/ci/cli.mjs website-manifest <tag> <dir>  prints releases/latest.json for getoxide/website from <dir>
//   node tools/ci/cli.mjs r2-stale-keys <tag> <list.json>     prints Delete JSON for older R2 releases/v*/ objects
//   node tools/ci/cli.mjs release-checksums <file>      prints a sha256sum listing without the updater-only assets
//   node tools/ci/cli.mjs feed-urls <feed.json>         prints every package URL of a feed
//   node tools/ci/cli.mjs prerelease-feed-url <releases.json>   prints latest.json URL of the newest non-draft release
//   node tools/ci/cli.mjs check-feeds <tag> <stable.json> [<prerelease.json>]
//   node tools/ci/cli.mjs repository-plan <tag> <dir>   fails unless <dir> has every package; writes publish=<DNF metadata goes to the site>
//   node tools/ci/cli.mjs apt-release <Packages>        prints the APT Release file for a Packages index
//   node tools/ci/cli.mjs dnf-repo-file                 prints the .repo file users add for DNF
//   node tools/ci/cli.mjs check-apt <tag> <dir>         <dir> has Release, Packages and the published .deb files
//   node tools/ci/cli.mjs check-dnf <tag> <dir>         <dir> has repomd.xml, the primary file and the published .rpm files
//   node tools/ci/cli.mjs dependabot                    env DEPENDENCIES_JSON
//   node tools/ci/cli.mjs prune-caches <caches.json>    prints IDs of superseded main Rust caches to delete
//   node tools/ci/cli.mjs bump <version>                writes Cargo.toml and Cargo.lock
//
// Untrusted values (titles, file lists) arrive through files and environment
// variables, never through workflow expressions in a shell script.
import { execFileSync } from "node:child_process";
import { appendFileSync, copyFileSync, existsSync, mkdirSync, readdirSync, readFileSync, statSync, writeFileSync } from "node:fs";
import { createHash } from "node:crypto";
import { basename, join, relative } from "node:path";
import { gunzipSync } from "node:zlib";
import { fileURLToPath } from "node:url";
import { generateMinisignKeypair, signUpdaterPackage } from "./minisign.mjs";
import {
  bumpVersion, checkPrTitle, checkPrerelease, checkReleaseVersion, dependabotDecision, evaluateGate, lanesFor,
  aptReleaseFile, buildWebsiteManifest, checkAptRepository, checkDnfRepository, dnfRepoFile, downloadsSection, prereleaseFeedUrl, previousReleaseTag, r2Deliverables, r2StaleReleaseKeys, releaseNotes, repositoryPlan, UPDATER_PLATFORMS, buildMatrix, buildUpdateFeed, checkPublishedFeeds, extractUpdatePublicKey, feedUrls, missingPresent, missingSecrets, releaseChecksums, stagePlan, verifyUpdaterPackages,
  cachePrunePlan, OXIDE_REMOTE_TARGETS, verifyRemotePackages,
} from "./policy.mjs";

const repoRoot = fileURLToPath(new URL("../../", import.meta.url));
const read = (path) => readFileSync(join(repoRoot, path), "utf8");
const MANIFESTS = {
  cargoToml: "Cargo.toml", cargoLock: "Cargo.lock",
};

const readIn = (dir, name) => readFileSync(join(dir, name), "utf8");
/** The repository the workflow runs for; Oxide itself when run by hand. */
const repo = () => process.env.GITHUB_REPOSITORY ?? "getoxide/oxide";
const sha256File = (path) => createHash("sha256").update(readFileSync(path)).digest("hex");

function output(values) {
  if (!process.env.GITHUB_OUTPUT) return;
  appendFileSync(process.env.GITHUB_OUTPUT, Object.entries(values).map(([key, value]) => `${key}=${String(value).replace(/\r?\n|\r/g, " ")}\n`).join(""));
}

function report({ ok, message }) {
  if (ok) console.log(message);
  else console.error(process.env.GITHUB_ACTIONS === "true" ? `::error::${message}` : message);
  process.exitCode = ok ? 0 : 1;
}

function git(...args) {
  return execFileSync("git", args, { cwd: repoRoot, encoding: "utf8" });
}

function earlierTags(tag) {
  try { return git("tag", "--list", "v*", "--merged", `${tag}^`, "--sort=-v:refname").split(/\r?\n/).filter(Boolean); } catch { return []; }
}

function workspaceMembers() {
  const members = read("Cargo.toml").match(/^members\s*=\s*\[([^\]]*)\]/m)?.[1].match(/"[^"]+"/g) ?? [];
  return members.map((member) => read(`${member.slice(1, -1)}/Cargo.toml`).match(/^name\s*=\s*"([^"]+)"/m)[1]);
}

const commands = {
  lanes([listFile]) {
    const files = listFile && existsSync(listFile)
      ? readFileSync(listFile, "utf8").split(/\r?\n/).map((line) => line.trim()).filter(Boolean)
      : undefined;
    const total = Number.parseInt(process.env.CHANGED_FILES_TOTAL ?? "", 10);
    const lanes = lanesFor(files, process.env.GITHUB_EVENT_NAME, Number.isNaN(total) ? {} : { total });
    const selected = new Set(lanes.bundlePlatforms);
    const bundleMatrix = buildMatrix().filter(({ platform }) => selected.has(platform));
    console.log([
      `rust: ${lanes.rust ? "on" : "off"}`,
      `bundle: ${lanes.bundle ? lanes.bundlePlatforms.join(", ") : "off"}`,
      `supplyChain: ${lanes.supplyChain ? "on" : "off"}`,
      `automation: ${lanes.automation ? "on" : "off"}`,
    ].join("\n"));
    output({
      rust: lanes.rust,
      bundle: lanes.bundle,
      bundlePlatforms: JSON.stringify(lanes.bundlePlatforms),
      bundleMatrix: JSON.stringify(bundleMatrix),
      supplyChain: lanes.supplyChain,
      automation: lanes.automation,
    });
  },
  gate() {
    const needs = JSON.parse(process.env.NEEDS_JSON || "{}");
    report(evaluateGate(needs, needs.changes?.outputs, process.env.GITHUB_EVENT_NAME));
  },
  "pr-title"() {
    report(checkPrTitle(process.env.PR_TITLE));
  },
  "release-version"([tag]) {
    report(checkReleaseVersion({ tag, cargoToml: read(MANIFESTS.cargoToml) }));
  },
  "check-prerelease"([tag, prerelease]) {
    report(checkPrerelease({ tag, prerelease }));
  },
  "release-notes"([tag, previous = previousReleaseTag(tag, earlierTags(tag))]) {
    const range = previous ? `${previous}..${tag}` : tag;
    const commits = git("log", "--format=%s%x1f%b%x1e", range).split("\x1e").map((entry) => entry.trim()).filter(Boolean)
      .map((entry) => { const [subject, body = ""] = entry.split("\x1f"); return { subject, body }; });
    process.stdout.write(releaseNotes(commits, { repository: repo(), previousTag: previous, tag }));
  },
  downloads([dir]) {
    process.stdout.write(downloadsSection(readdirSync(dir)));
  },
  "require-secrets"(args) {
    // With --present the environment carries HAS_<NAME>=true|false flags (from `secrets.X != ''`), never a value.
    const present = args[0] === "--present";
    const names = present ? args.slice(1) : args;
    const missing = (present ? missingPresent : missingSecrets)(process.env, names);
    report(missing.length > 0
      ? { ok: false, message: `The release environment has no value for: ${missing.join(", ")}. Add ${missing.length > 1 ? "them" : "it"} as secret${missing.length > 1 ? "s" : ""} of the \`release\` environment before tagging.` }
      : { ok: true, message: `The release environment has ${names.join(", ")}.` });
  },
  matrix() {
    process.stdout.write(`${JSON.stringify(buildMatrix())}\n`);
  },
  keygen() {
    process.stdout.write(`${JSON.stringify(generateMinisignKeypair())}\n`);
  },
  "sign-updater"([file, version, outFile = `${file}.sig`]) {
    const secretKey = process.env.OXIDE_UPDATE_SIGNING_KEY;
    const password = process.env.OXIDE_UPDATE_SIGNING_KEY_PASSWORD;
    if (!secretKey) throw new Error("OXIDE_UPDATE_SIGNING_KEY is required.");
    const signature = signUpdaterPackage({
      secretKey,
      password,
      data: readFileSync(file),
      fileName: basename(file),
      version,
    });
    writeFileSync(outFile, signature, "utf8");
  },
  "sign-remote"([file, target, version, outDir = "."]) {
    const entry = OXIDE_REMOTE_TARGETS.find((candidate) => candidate.target === target);
    if (!entry) throw new Error(`Unknown oxide-remote target "${target}".`);
    const secretKey = process.env.OXIDE_UPDATE_SIGNING_KEY;
    const password = process.env.OXIDE_UPDATE_SIGNING_KEY_PASSWORD;
    if (!secretKey) throw new Error("OXIDE_UPDATE_SIGNING_KEY is required.");
    const data = readFileSync(file);
    const sha256 = createHash("sha256").update(data).digest("hex");
    const signature = signUpdaterPackage({
      secretKey,
      password,
      data,
      fileName: entry.artifact,
      version,
    });
    mkdirSync(outDir, { recursive: true });
    copyFileSync(file, join(outDir, entry.artifact));
    writeFileSync(join(outDir, `${entry.artifact}.minisig`), signature, "utf8");
    writeFileSync(join(outDir, `${entry.artifact}.sha256`), `${sha256}\n`, "utf8");
  },
  "verify-remote"([dir, version, ...rest]) {
    const pubkeyFlagIdx = rest.indexOf("--pubkey");
    const pubkey = pubkeyFlagIdx >= 0
      ? rest[pubkeyFlagIdx + 1]
      : extractUpdatePublicKey(read("crates/oxide-core/src/updates/signature.rs")).pubkey;
    const targetsFlagIdx = rest.indexOf("--targets");
    const selectedTargets = targetsFlagIdx >= 0
      ? rest[targetsFlagIdx + 1].split(",").filter(Boolean)
      : OXIDE_REMOTE_TARGETS.map((t) => t.target);
    const packages = selectedTargets.map((target) => {
      const entry = OXIDE_REMOTE_TARGETS.find((candidate) => candidate.target === target);
      if (!entry) throw new Error(`Unknown oxide-remote target "${target}".`);
      const binPath = join(dir, entry.artifact);
      const sigPath = join(dir, `${entry.artifact}.minisig`);
      const shaPath = join(dir, `${entry.artifact}.sha256`);
      if (!existsSync(binPath)) throw new Error(`Missing ${entry.artifact} in ${dir}.`);
      if (!existsSync(sigPath)) throw new Error(`Missing ${entry.artifact}.minisig in ${dir}.`);
      if (!existsSync(shaPath)) throw new Error(`Missing ${entry.artifact}.sha256 in ${dir}.`);
      return {
        target,
        data: readFileSync(binPath),
        signature: readFileSync(sigPath, "utf8"),
        sha256: readFileSync(shaPath, "utf8"),
      };
    });
    const check = verifyRemotePackages({ pubkey, version, packages });
    if (!check.ok) throw new Error(check.message);
    console.log(check.message);
  },
  stage([platform, version, bundleDir, stagedDir, ...rest]) {
    const pubkeyFlagIdx = rest.indexOf("--pubkey");
    const pubkey = pubkeyFlagIdx >= 0
      ? rest[pubkeyFlagIdx + 1]
      : extractUpdatePublicKey(read("crates/oxide-core/src/updates/signature.rs")).pubkey;
    const walk = (dir) => {
      if (!existsSync(dir)) return [];
      const entries = [];
      for (const entry of readdirSync(dir, { withFileTypes: true })) {
        const full = join(dir, entry.name);
        if (entry.isDirectory()) entries.push(...walk(full));
        else entries.push(relative(bundleDir, full).replace(/\\/g, "/"));
      }
      return entries;
    };
    const { copies, updaterPackage } = stagePlan({ platform, version, bundleFiles: walk(bundleDir) });
    mkdirSync(stagedDir, { recursive: true });
    for (const { from, to } of copies) copyFileSync(join(bundleDir, from), join(stagedDir, to));
    const check = verifyUpdaterPackages({
      pubkey,
      packages: [{
        name: updaterPackage.name,
        data: readFileSync(join(stagedDir, updaterPackage.name)),
        signature: readFileSync(join(stagedDir, updaterPackage.sigTo), "utf8"),
      }],
    });
    if (!check.ok) throw new Error(check.message);
    console.log(check.message);
  },
  "updater-feed"([tag, dir]) {
    const signatures = {};
    const { pubkey } = extractUpdatePublicKey(read("crates/oxide-core/src/updates/signature.rs"));
    const packages = [];
    for (const { asset: name } of UPDATER_PLATFORMS) {
      const path = join(dir, `${name}.sig`);
      if (!existsSync(path)) continue;
      signatures[name] = readFileSync(path, "utf8");
      // A package signed by another key than the one compiled into the app would be refused by every install.
      const packagePath = join(dir, name);
      if (!existsSync(packagePath)) throw new Error(`${name} is missing next to its signature.`);
      packages.push({ name, data: readFileSync(packagePath), signature: signatures[name] });
    }
    const check = verifyUpdaterPackages({ pubkey, packages });
    if (!check.ok) throw new Error(check.message);
    const pubDate = new Date().toISOString().replace(/\.\d+Z$/, "Z");
    process.stdout.write(`${JSON.stringify(buildUpdateFeed({ tag, repository: repo(), signatures, pubDate }), null, 2)}\n`);
  },
  "r2-stage"([tag, inDir, outDir]) {
    mkdirSync(outDir, { recursive: true });
    for (const { stagedName, r2Name } of r2Deliverables(tag)) {
      const from = existsSync(join(inDir, r2Name)) ? join(inDir, r2Name) : join(inDir, stagedName);
      if (existsSync(from)) copyFileSync(from, join(outDir, r2Name));
    }
    for (const name of readdirSync(inDir)) {
      if (name.startsWith("oxide-remote-")) {
        copyFileSync(join(inDir, name), join(outDir, name));
      }
    }
  },
  "website-manifest"([tag, dir]) {
    const sizes = {};
    for (const { r2Name, updaterOnly } of r2Deliverables(tag)) {
      if (updaterOnly) continue;
      const path = join(dir, r2Name);
      if (!existsSync(path)) throw new Error(`Missing installer ${r2Name} in ${dir}.`);
      sizes[r2Name] = statSync(path).size;
    }
    process.stdout.write(`${JSON.stringify(buildWebsiteManifest({ tag, sizes }), null, 2)}\n`);
  },
  "r2-stale-keys"([tag, listFile]) {
    const data = JSON.parse(readFileSync(listFile, "utf8"));
    const keys = (data?.Contents ?? []).map((entry) => entry?.Key).filter(Boolean);
    const stale = r2StaleReleaseKeys({ tag, keys });
    for (const key of stale) console.log(key);
  },
  "release-checksums"([file]) {
    process.stdout.write(releaseChecksums(readFileSync(file, "utf8")));
  },
  "feed-urls"([file]) {
    console.log(feedUrls(JSON.parse(readFileSync(file, "utf8"))).join("\n"));
  },
  "prerelease-feed-url"([file]) {
    const url = prereleaseFeedUrl(JSON.parse(readFileSync(file, "utf8")));
    if (url) process.stdout.write(url);
  },
  "check-feeds"([tag, stableFile, prereleaseFile]) {
    const parse = (file) => { try { return JSON.parse(readFileSync(file, "utf8")); } catch { return undefined; } };
    const prerelease = prereleaseFile ? parse(prereleaseFile) : undefined;
    report(checkPublishedFeeds({ tag, stable: parse(stableFile), prerelease, repository: repo() }));
  },
  "repository-plan"([tag, dir]) {
    const plan = repositoryPlan({ tag, repository: repo(), assetNames: readdirSync(dir) });
    console.log(JSON.stringify(plan, null, 2));
    output({ publish: plan.dnf.publish, stable: plan.stable, baseUrl: plan.dnf.baseUrl });
  },
  "apt-release"([packagesFile]) {
    process.stdout.write(aptReleaseFile({ packagesText: readFileSync(packagesFile, "utf8"), date: new Date().toUTCString().replace("GMT", "UTC") }));
  },
  "dnf-repo-file"() {
    process.stdout.write(dnfRepoFile());
  },
  "check-apt"([tag, dir]) {
    const plan = repositoryPlan({ tag, repository: repo(), assetNames: readdirSync(dir) });
    const hashes = Object.fromEntries(plan.debs.map(({ name }) => [name, sha256File(join(dir, name))]));
    report(checkAptRepository({ plan, releaseText: readIn(dir, "Release"), packagesText: readIn(dir, "Packages"), hashes }));
  },
  "check-dnf"([tag, dir]) {
    const plan = repositoryPlan({ tag, repository: repo(), assetNames: readdirSync(dir) });
    const hashes = Object.fromEntries(plan.rpms.map(({ name }) => [name, sha256File(join(dir, name))]));
    const repomd = readIn(dir, "repomd.xml");
    const primary = basename(repomd.match(/<data type="primary">[\s\S]*?<location href="([^"]+)"/)?.[1] ?? "");
    if (!primary) { report({ ok: false, message: "repomd.xml names no primary file." }); return; }
    const primaryBytes = readFileSync(join(dir, primary));
    const primaryXml = gunzipSync(primaryBytes).toString("utf8");
    report(checkDnfRepository({ plan, repomd, primaryXml, primarySha256: createHash("sha256").update(primaryBytes).digest("hex"), hashes }));
  },
  dependabot() {
    let dependencies;
    try { dependencies = JSON.parse(process.env.DEPENDENCIES_JSON || "[]"); } catch { dependencies = undefined; }
    const { decision, reason } = dependabotDecision(dependencies);
    console.log(`${decision}: ${reason}`);
    output({ decision, reason });
  },
  "prune-caches"([cachesFile]) {
    const raw = JSON.parse(readFileSync(cachesFile, "utf8"));
    const caches = Array.isArray(raw) ? raw : (raw.actions_caches ?? []);
    const plan = cachePrunePlan(caches);
    for (const cache of plan.delete) console.log(cache.id);
    console.error(`Keeping ${plan.keep.length} cache(s) (${plan.totalKeptBytes} bytes); deleting ${plan.delete.length} cache(s) (${plan.totalDeletedBytes} bytes).`);
  },
  bump([version]) {
    const current = Object.fromEntries(Object.entries(MANIFESTS).map(([key, path]) => [key, read(path)]));
    const bumped = bumpVersion(current, version ?? "", { members: workspaceMembers() });
    for (const [key, path] of Object.entries(MANIFESTS)) {
      if (bumped[key] !== current[key]) writeFileSync(join(repoRoot, path), bumped[key]);
    }
    const next = version.replace(/^v/, "");
    console.log(`Version ${next} written to ${Object.values(MANIFESTS).join(", ")}.`);
    console.log(`Open a PR titled "chore(release): v${next}"; once its main run passes the gate, tag that commit v${next}.`);
  },
};

const [name, ...args] = process.argv.slice(2);
if (!commands[name]) {
  console.error(`Usage: node tools/ci/cli.mjs <${Object.keys(commands).join("|")}> [arguments]`);
  process.exitCode = 2;
} else {
  try {
    commands[name](args);
  } catch (error) {
    console.error(error.message);
    process.exitCode = 1;
  }
}
