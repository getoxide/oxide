// Every decision the CI/CD pipeline makes, as pure functions. Workflows and
// the local runner only gather inputs and act on the answers (see cli.mjs).
import { createHash, createPublicKey, verify } from "node:crypto";

const LANES = ["rust", "bundle", "supplyChain", "automation"];
const allLanes = (on) => ({
  rust: on,
  bundle: on,
  bundlePlatforms: on ? RELEASE_MANIFEST.map((entry) => entry.platform) : [],
  supplyChain: on,
  automation: on,
});
const escapeRegExp = (text) => text.replace(/[.*+?^${}()|[\]\\/]/g, "\\$&");

// The shared build workflow, called by CI for bundles and by Release.
const BUILD_WORKFLOW = ".github/workflows/build.yml";

// Each rule names the lanes a path can affect and which bundle platform groups
// ("all", "macos", "windows", "linux") it requires. A path must match at least
// one rule; `{}` marks paths that affect no lane (docs, notes).
export const PATH_RULES = [
  [/^crates\//, { lanes: ["rust"] }],
  [/^(Cargo\.toml|Cargo\.lock|rust-toolchain\.toml|\.cargo\/.*|\.config\/nextest\.toml|clippy\.toml)$/, { lanes: ["rust"] }],
  [/^\.github\/actions\/setup-rust\//, { lanes: ["rust"], bundle: ["all"] }], // the shared Rust setup: toolchain, cache, libclang
  [/^\.github\/actions\/install-linux-deps\//, { lanes: ["rust"], bundle: ["linux"] }], // Linux native libraries for GPUI and startup checks
  [/^\.node-version$/, { lanes: ["automation"] }],
  // Packaging inputs and bundled app assets.
  [/^crates\/(oxide-ui\/assets|oxide-app\/icons-dev)\//, { bundle: ["all"] }],
  [/^crates\/oxide-app\/dmg\/.*$/, { bundle: ["macos"] }],
  [/^crates\/oxide-app\/icons\/icon\.icns$/, { bundle: ["macos"] }],
  [/^crates\/oxide-app\/windows\/.*$/, { bundle: ["windows"] }],
  [/^crates\/oxide-app\/icons\/icon\.ico$/, { bundle: ["windows"] }],
  [/^crates\/oxide-app\/build\.rs$/, { bundle: ["windows"] }],
  [/^tools\/ci\/package-windows\.mjs$/, { bundle: ["windows"] }],
  [/^crates\/oxide-app\/icons\/.*\.png$/, { bundle: ["linux"] }],
  // The .deb and .rpm maintainer scripts and the key they install: bundled by release packaging, tested by
  // tools/ci/maintainer-scripts.test.mjs (the automation lane).
  [/^crates\/oxide-app\/linux\//, { lanes: ["automation"], bundle: ["linux"] }],
  [/^(tools\/package-linux\.mjs|tools\/ci\/linux-packaging\.mjs)$/, { bundle: ["linux"] }],
  [/^docs\/licenses\//, { bundle: ["macos", "linux"] }], // bundled as app resources on macOS and Linux
  [/^(Cargo\.toml|Cargo\.lock|crates\/[^/]+\/Cargo\.toml)$/, { lanes: ["supplyChain"], bundle: ["all"] }],
  [/^rust-toolchain\.toml$/, { bundle: ["all"] }],
  [/^tools\/packaging\//, { bundle: ["macos"] }],
  [new RegExp(`^${escapeRegExp(BUILD_WORKFLOW)}$`), { bundle: ["all"] }],
  [/^deny\.toml$/, { lanes: ["supplyChain"] }],
  [/^(\.github|tools)\//, { lanes: ["automation"] }],
  [/^docs\/adr\//, { lanes: ["automation"] }], // tools/checks/adr-numbers.test.mjs runs on the repository's own docs/adr/
  // Documents that tests read: docs/data.md (Rust data-dictionary tests), docs/contracts.md (Rust and
  // tools/ci/contracts.test.mjs), and the update feed reader that contracts.test.mjs parses.
  [/^docs\/(data|contracts)\.md$/, { lanes: ["rust", "automation"] }],
  [/^crates\/oxide-core\/src\/updates\/(package|signature)\.rs$/, { lanes: ["automation"] }],
  [/^(docs|assets)\//, {}],
  [/^[^/]+\.md$/, {}],
  [/^(LICENSE|llms\.txt|\.gitignore|\.gitattributes)$/, {}],
];

function expandBundleGroups(groups) {
  const selected = new Set();
  for (const group of groups) {
    for (const { platform } of RELEASE_MANIFEST) {
      if (group === "all" || platform.startsWith(`${group}-`)) selected.add(platform);
    }
  }
  return RELEASE_MANIFEST.map((entry) => entry.platform).filter((platform) => selected.has(platform));
}

// The pull request files API lists at most this many files.
const MAX_LISTED_FILES = 3000;

/**
 * Which CI lanes (and which bundle platforms) a change can affect. Fails open:
 * every lane and every shipped platform runs unless the event is a pull request
 * with a complete list of paths that every rule knows. `total` is the PR's
 * changed-file count; a shorter list was truncated (a longer one is fine:
 * renames list both paths).
 */
export function lanesFor(changedFiles, event, { total } = {}) {
  if (event !== "pull_request" || !Array.isArray(changedFiles) || changedFiles.length === 0) return allLanes(true);
  if (changedFiles.length >= MAX_LISTED_FILES || total > changedFiles.length) return allLanes(true);
  const result = allLanes(false);
  const bundleGroups = new Set();
  for (const path of changedFiles) {
    const matched = PATH_RULES.filter(([pattern]) => pattern.test(path));
    if (matched.length === 0) return allLanes(true);
    for (const [, rule] of matched) {
      for (const lane of rule.lanes ?? []) result[lane] = true;
      for (const group of rule.bundle ?? []) bundleGroups.add(group);
    }
  }
  result.bundlePlatforms = expandBundleGroups(bundleGroups);
  result.bundle = result.bundlePlatforms.length > 0;
  return result;
}

// The lane each CI job belongs to. Jobs not listed here must always run.
const JOB_LANES = {
  "rust-fmt": "rust", rust: "rust", "supply-chain": "supplyChain", automation: "automation", bundle: "bundle",
};
const PULL_REQUEST_ONLY_JOBS = new Set(["pr-title"]);

function mayBeSkipped(job, lanes, event) {
  if (PULL_REQUEST_ONLY_JOBS.has(job)) return event !== "pull_request";
  // A lane counts as off only when it was explicitly turned off.
  const lane = lanes?.[JOB_LANES[job]];
  return job in JOB_LANES && (lane === false || lane === "false");
}

/**
 * The single required check. `jobResults` maps job ids to a result, or to the
 * workflow's `needs` entries; `lanes` may be booleans or step-output strings.
 * A job passes only if it succeeded, or was skipped because its lane was off or
 * its event doesn't apply.
 */
export function evaluateGate(jobResults, lanes, event) {
  const jobs = Object.entries(jobResults ?? {}).map(([job, value]) => [job, typeof value === "string" ? value : value?.result]);
  if (jobs.length === 0) return { ok: false, message: "No job results reached the gate." };
  const problems = [];
  for (const [job, result] of jobs) {
    if (result === "success") continue;
    if (result === "skipped" && mayBeSkipped(job, lanes, event)) continue;
    if (result === "skipped") problems.push(`${job} was skipped although it had to run`);
    else problems.push(`${job} ${{ failure: "failed", cancelled: "was cancelled" }[result] ?? `ended with ${result ?? "no result"}`}`);
  }
  if (problems.length > 0) return { ok: false, message: `Gate failed: ${problems.join("; ")}.` };
  const skipped = jobs.filter(([, result]) => result === "skipped").map(([job]) => job);
  return { ok: true, message: `Gate passed: ${jobs.length - skipped.length} jobs succeeded${skipped.length ? `, skipped as not affected: ${skipped.join(", ")}` : ""}.` };
}

// The git-workflow branch types, plus the other Conventional Commit types we use.
const TITLE_TYPES = ["feat", "fix", "docs", "chore", "refactor", "test", "research", "perf", "build", "ci", "revert"];
const CONVENTIONAL = /^(?<type>[a-z]+)(?:\((?<scope>[^()\s][^()]*)\))?(?<breaking>!)?: (?<description>\S.*)$/;

function parseTitle(title) {
  const match = String(title ?? "").trim().match(CONVENTIONAL);
  return match && TITLE_TYPES.includes(match.groups.type) ? match.groups : undefined;
}

/** The squash title becomes the main commit and its release-notes line. */
export function checkPrTitle(title) {
  if (parseTitle(title)) return { ok: true, message: `PR title is a valid Conventional Commit: ${title}` };
  return {
    ok: false,
    message: `PR title "${title ?? ""}" is not a Conventional Commit. Use "<type>(<scope>): <description>", where the scope is optional, ` +
      `"!" before the colon marks a breaking change, and <type> is one of: ${TITLE_TYPES.join(", ")}. ` +
      `Example: "fix(terminal): keep input focus after a resize".`,
  };
}

// Windows checkouts may convert line endings; parse both the same way.
const lf = (text) => String(text ?? "").replace(/\r\n/g, "\n");
// A release is X.Y.Z, or X.Y.Z-rc.N for a release candidate.
const VERSION = String.raw`\d+\.\d+\.\d+(?:-rc\.\d+)?`;
const RELEASE_VERSION = new RegExp(`^${VERSION}$`);
const TAG = new RegExp(`^v(${VERSION})$`);
// Groups: everything before the value, the value, the closing quote.
const WORKSPACE_PACKAGE = /^(\[workspace\.package\]\r?\n(?:(?!\[).*\n)*?version\s*=\s*")([^"]*)(")/m;

// The version lives in Cargo.toml; the tag must agree.
const VERSION_FILES = {
  cargoToml: { path: "Cargo.toml", read: (text) => text.match(WORKSPACE_PACKAGE)?.[2] },
};

function declaredVersion(key, text) {
  try { return VERSION_FILES[key].read(text); } catch { return undefined; }
}

/** A release tag must equal the version of the workspace Cargo.toml. */
export function checkReleaseVersion({ tag, cargoToml }) {
  const tagVersion = String(tag ?? "").match(TAG)?.[1];
  if (!tagVersion) return { ok: false, message: `Tag "${tag ?? ""}" is not of the form vX.Y.Z or vX.Y.Z-rc.N.` };
  const version = declaredVersion("cargoToml", cargoToml);
  if (version !== tagVersion) {
    return {
      ok: false,
      message: `Tag ${tag} does not match the declared version: Cargo.toml ${version ?? "(unreadable)"}. Run "node tools/ci/cli.mjs bump ${tagVersion}" in a PR into main before tagging.`,
    };
  }
  return { ok: true, message: `Tag ${tag} matches Cargo.toml.` };
}

/**
 * The release's pre-release flag must agree with its tag: flagged if and only if the tag has a "-" suffix.
 * The APT and DNF repositories and the stable feed trust the flag (GitHub's "latest" skips pre-releases), and
 * the package scripts trust the tag, so a hand-set flag would break one of them.
 */
export function checkPrerelease({ tag, prerelease }) {
  const flag = String(prerelease ?? "").toLowerCase();
  if (flag !== "true" && flag !== "false") return { ok: false, message: `The pre-release flag of release ${tag ?? ""} is "${prerelease ?? ""}", not true or false.` };
  const flagged = flag === "true";
  const suffixed = String(tag ?? "").includes("-");
  if (flagged === suffixed) return { ok: true, message: `Release ${tag} is ${flagged ? "" : "not "}marked as a pre-release, as its tag says.` };
  return {
    ok: false,
    message: suffixed
      ? `Release ${tag} has a pre-release tag (a "-" suffix) but is not marked as a pre-release. Nothing was written. Re-draft it with the pre-release box ticked, or tag a stable version.`
      : `Release ${tag} is a stable tag but is marked as a pre-release, so GitHub's "latest" skips it and the repositories and feeds would never serve it. Nothing was written. Untick "Set as a pre-release" on the release (a stable release is never one).`,
  };
}

function setJsonVersion(text, version, file) {
  // Edit the text, not a re-serialised object, so hand formatting survives.
  const updated = text.replace(/^(\s*"version"\s*:\s*")[^"]*(")/m, `$1${version}$2`);
  if (JSON.parse(updated).version !== version) throw new Error(`Cannot find the top-level version in ${file}.`);
  return updated;
}

/**
 * Bump the release version in every place it is declared. `members` are the
 * workspace package names whose `Cargo.lock` entries carry that version.
 */
export function bumpVersion({ cargoToml, cargoLock }, version, { members }) {
  const next = String(version).replace(/^v/, "");
  if (!RELEASE_VERSION.test(next)) throw new Error(`"${version}" is not a version of the form X.Y.Z or X.Y.Z-rc.N.`);
  if (!WORKSPACE_PACKAGE.test(cargoToml)) throw new Error("Cannot find the version in [workspace.package] of Cargo.toml.");
  const bumped = {
    cargoToml: cargoToml.replace(WORKSPACE_PACKAGE, `$1${next}$3`),
    cargoLock,
  };
  for (const name of members) {
    // Workspace packages are the lock entries without a `source` line.
    const entry = new RegExp(`(\\[\\[package\\]\\]\\r?\\nname = "${name}"\\r?\\nversion = ")[^"]*("\\r?\\n(?!source = ))`);
    if (!entry.test(bumped.cargoLock)) throw new Error(`Cannot find the workspace package ${name} in Cargo.lock.`);
    bumped.cargoLock = bumped.cargoLock.replace(entry, `$1${next}$2`);
  }
  return bumped;
}

const NOTE_SECTIONS = ["Breaking changes", "Features", "Fixes", "Dependencies", "Documentation", "Other"];

function noteSection(parsed, body) {
  if (parsed?.breaking || /^BREAKING[ -]CHANGE:/m.test(lf(body))) return "Breaking changes";
  if (!parsed) return "Other";
  const { type, scope } = parsed;
  if (["chore", "build"].includes(type) && ["deps", "deps-dev"].includes(scope)) return "Dependencies";
  return { feat: "Features", fix: "Fixes", docs: "Documentation" }[type] ?? "Other";
}

/**
 * The tag release notes start from. `earlierTags` are the `v*` tags before
 * `tag`, newest first. A stable release skips the candidates before it.
 */
export function previousReleaseTag(tag, earlierTags) {
  const stable = !tag.includes("-");
  return earlierTags.find((earlier) => TAG.test(earlier) && (!stable || !earlier.includes("-")));
}

/**
 * Draft release notes from the squash-merged titles since the previous tag.
 * `commits` are `{ subject, body }`, newest or oldest first as given.
 */
export function releaseNotes(commits, { repository, previousTag, tag }) {
  const sections = Object.fromEntries(NOTE_SECTIONS.map((name) => [name, []]));
  for (const { subject, body } of commits) {
    const [, title, pr] = String(subject).trim().match(/^(.*?)(?:\s*\(#(\d+)\))?$/);
    const parsed = parseTitle(title);
    if (parsed?.type === "chore" && parsed.scope === "release") continue;
    const section = noteSection(parsed, body);
    const text = !parsed || section === "Other" ? title : `${parsed.scope ? `**${parsed.scope}:** ` : ""}${parsed.description}`;
    sections[section].push(`- ${text}${pr ? ` ([#${pr}](https://github.com/${repository}/pull/${pr}))` : ""}`);
  }
  const changelog = previousTag
    ? `**Full changelog:** https://github.com/${repository}/compare/${previousTag}...${tag}`
    : `**Full history:** https://github.com/${repository}/commits/${tag}`;
  const filled = NOTE_SECTIONS.filter((name) => sections[name].length > 0);
  if (filled.length === 0) return `No changes${previousTag ? ` since ${previousTag}` : ""}.\n\n${changelog}\n`;
  return `${filled.map((name) => `### ${name}\n\n${sections[name].join("\n")}\n`).join("\n")}\n${changelog}\n`;
}

/** Frozen 1.0.x application identity shared by all native installers (ADR-0025). */
export const APP_IDENTITY = {
  name: "Oxide",
  identifier: "dev.oxide.app",
  executable: "oxide-app",
  minMacos: "11.0",
};

/**
 * The one release manifest for every shipped platform: runner, Rust target, how to launch the built app,
 * each deliverable (release name, kind, bundle source), and the updater package + feed key.
 * The staging step, Downloads table, `latest.json`, signature checks, and build matrix all derive from this.
 */
export const RELEASE_MANIFEST = [
  {
    platform: "macos-aarch64",
    label: "macos",
    runner: "macos-26",
    target: "aarch64-apple-darwin",
    launch: { executable: "Oxide.app/Contents/MacOS/oxide-app", binary: "oxide-app" },
    updater: { key: "darwin-aarch64", asset: "Oxide.app.tar.gz", r2Asset: () => "Oxide.app.tar.gz" },
    deliverables: [
      {
        name: "Oxide.dmg",
        r2Name: (version) => `Oxide_${version}_aarch64.dmg`,
        kind: "dmg",
        platform: "macOS (Apple Silicon)",
        format: "Disk image",
        bundlePath: (version) => `dmg/Oxide_${version}_aarch64.dmg`,
      },
      {
        name: "Oxide.app.tar.gz",
        r2Name: () => "Oxide.app.tar.gz",
        kind: "app-archive",
        updaterOnly: true,
        bundlePath: () => "macos/Oxide.app.tar.gz",
      },
    ],
  },
  {
    platform: "windows-x64",
    label: "windows",
    runner: "windows-2025",
    target: "x86_64-pc-windows-msvc",
    launch: { executable: "oxide-app.exe", binary: "oxide-app.exe" },
    updater: { key: "windows-x86_64", asset: "Oxide-x64.exe", r2Asset: (version) => `Oxide_${version}_x64-setup.exe` },
    deliverables: [
      {
        name: "Oxide-x64.exe",
        r2Name: (version) => `Oxide_${version}_x64-setup.exe`,
        kind: "nsis",
        platform: "Windows (Intel/AMD, 64-bit)",
        format: "Installer",
        bundlePath: (version) => `nsis/Oxide_${version}_x64-setup.exe`,
      },
    ],
  },
  {
    platform: "windows-aarch64",
    label: "windows-arm64",
    runner: "windows-11-arm",
    target: "aarch64-pc-windows-msvc",
    launch: { executable: "oxide-app.exe", binary: "oxide-app.exe" },
    updater: { key: "windows-aarch64", asset: "Oxide-arm64.exe", r2Asset: (version) => `Oxide_${version}_arm64-setup.exe` },
    deliverables: [
      {
        name: "Oxide-arm64.exe",
        r2Name: (version) => `Oxide_${version}_arm64-setup.exe`,
        kind: "nsis",
        platform: "Windows (Arm)",
        format: "Installer",
        bundlePath: (version) => `nsis/Oxide_${version}_arm64-setup.exe`,
      },
    ],
  },
  {
    platform: "linux-x64",
    label: "linux",
    runner: "ubuntu-22.04",
    target: "x86_64-unknown-linux-gnu",
    launch: { executable: "oxide-app", binary: "oxide-app" },
    updater: { key: "linux-x86_64", asset: "Oxide-x64.AppImage", r2Asset: (version) => `Oxide_${version}_amd64.AppImage` },
    deliverables: [
      {
        name: "Oxide-x64.AppImage",
        r2Name: (version) => `Oxide_${version}_amd64.AppImage`,
        kind: "appimage",
        platform: "Linux (Intel/AMD, 64-bit)",
        format: "AppImage, runs on any distribution",
        bundleDir: "appimage",
        bundleExt: ".AppImage",
      },
      {
        name: "Oxide-x64.deb",
        r2Name: (version) => `Oxide_${version}_amd64.deb`,
        kind: "deb",
        platform: "Linux (Intel/AMD, 64-bit): Debian, Ubuntu",
        format: ".deb package",
        bundleDir: "deb",
        bundleExt: ".deb",
      },
      {
        name: "Oxide-x64.rpm",
        r2Name: (version) => `Oxide-${version.replace(/-/, "~")}-1.x86_64.rpm`,
        kind: "rpm",
        platform: "Linux (Intel/AMD, 64-bit): Fedora, RHEL, openSUSE",
        format: ".rpm package",
        bundleDir: "rpm",
        bundleExt: ".rpm",
      },
    ],
  },
  {
    platform: "linux-aarch64",
    label: "linux-arm64",
    runner: "ubuntu-22.04-arm",
    target: "aarch64-unknown-linux-gnu",
    launch: { executable: "oxide-app", binary: "oxide-app" },
    updater: { key: "linux-aarch64", asset: "Oxide-arm64.AppImage", r2Asset: (version) => `Oxide_${version}_aarch64.AppImage` },
    deliverables: [
      {
        name: "Oxide-arm64.AppImage",
        r2Name: (version) => `Oxide_${version}_aarch64.AppImage`,
        kind: "appimage",
        platform: "Linux (Arm)",
        format: "AppImage, runs on any distribution",
        bundleDir: "appimage",
        bundleExt: ".AppImage",
      },
      {
        name: "Oxide-arm64.deb",
        r2Name: (version) => `Oxide_${version}_arm64.deb`,
        kind: "deb",
        platform: "Linux (Arm): Debian, Ubuntu",
        format: ".deb package",
        bundleDir: "deb",
        bundleExt: ".deb",
      },
      {
        name: "Oxide-arm64.rpm",
        r2Name: (version) => `Oxide-${version.replace(/-/, "~")}-1.aarch64.rpm`,
        kind: "rpm",
        platform: "Linux (Arm): Fedora, RHEL, openSUSE",
        format: ".rpm package",
        bundleDir: "rpm",
        bundleExt: ".rpm",
      },
    ],
  },
];

export const UPDATE_SECRETS = ["OXIDE_UPDATE_SIGNING_KEY", "OXIDE_UPDATE_SIGNING_KEY_PASSWORD"];

const INSTALLER_KIND_ORDER = ["dmg", "nsis", "appimage", "deb", "rpm"];

/**
 * Every installer a release ships, under the name users download, and what it is for in plain words.
 * Derived from `RELEASE_MANIFEST` in kind order so the Downloads table groups formats cleanly.
 */
export const INSTALLERS = INSTALLER_KIND_ORDER.flatMap((kind) =>
  RELEASE_MANIFEST.flatMap((entry) =>
    entry.deliverables
      .filter((d) => !d.updaterOnly && d.kind === kind)
      .map(({ name, platform, format }) => ({ name, platform, kind: format })),
  ),
);

/** A "Downloads" section that tells which file is for which platform. Unknown files are left out. */
export function downloadsSection(artifactNames) {
  const rows = INSTALLERS.filter(({ name }) => artifactNames.includes(name))
    .map(({ name, platform, kind }) => `| ${platform} | ${kind} | \`${name}\` |`);
  if (rows.length === 0) return "";
  return `### Downloads\n\n| Platform | Format | File |\n| --- | --- | --- |\n${rows.join("\n")}\n`;
}

/**
 * The in-app update packages (ADR-0021), derived from `RELEASE_MANIFEST`.
 */
export const UPDATER_PLATFORMS = RELEASE_MANIFEST.map((entry) => entry.updater);

const UPDATER_ONLY_DELIVERABLES = new Set(
  RELEASE_MANIFEST.flatMap((entry) => entry.deliverables.filter((d) => d.updaterOnly).map((d) => d.name)),
);

/** The build matrix entries derived from `RELEASE_MANIFEST`. */
export function buildMatrix() {
  return RELEASE_MANIFEST.map(({ platform, label, runner, target }) => ({ platform, label, runner, target }));
}

/**
 * Resolves the bundle files of one platform into the exact `{ from, to }` copies for staging,
 * including the `.sig` file of the platform's updater package.
 */
export function stagePlan({ platform, version, bundleFiles }) {
  const entry = RELEASE_MANIFEST.find((candidate) => candidate.platform === platform);
  if (!entry) throw new Error(`Unknown platform "${platform}".`);
  const files = bundleFiles.map((file) => file.replace(/\\/g, "/"));
  const resolveSource = (deliverable) => {
    if (deliverable.bundlePath) {
      const expected = deliverable.bundlePath(version);
      if (!files.includes(expected)) throw new Error(`Expected ${expected} in bundle output for ${platform}.`);
      return expected;
    }
    const prefix = `${deliverable.bundleDir}/`;
    const matches = files.filter((f) => f.startsWith(prefix) && f.endsWith(deliverable.bundleExt));
    if (matches.length !== 1) {
      throw new Error(`Expected exactly one ${prefix}*${deliverable.bundleExt} for ${platform}, found: ${matches.join(", ") || "none"}.`);
    }
    return matches[0];
  };

  const copies = [];
  let updaterPackage;
  for (const deliverable of entry.deliverables) {
    const from = resolveSource(deliverable);
    copies.push({ from, to: deliverable.name });
    if (deliverable.name === entry.updater.asset) {
      const sigFrom = `${from}.sig`;
      if (!files.includes(sigFrom)) throw new Error(`Expected ${sigFrom} next to ${from} for ${platform}.`);
      const sigTo = `${deliverable.name}.sig`;
      copies.push({ from: sigFrom, to: sigTo });
      updaterPackage = { from, name: deliverable.name, sigFrom, sigTo };
    }
  }
  return { copies, updaterPackage };
}

/** Dedicated R2 bucket domain serving release installers and `releases/latest.json`. */
export const DOWNLOAD_SITE = "https://dl.getoxide.dev/";

/** Where a release's assets are served on Cloudflare R2 (`dl.getoxide.dev/releases/<tag>/`). */
export function r2ReleaseBase(tag) {
  return `${DOWNLOAD_SITE}releases/${tag}/`;
}

/** Secrets required in the `release` environment to upload to R2. */
export const R2_SECRETS = [
  "R2_ACCESS_KEY_ID",
  "R2_SECRET_ACCESS_KEY",
  "R2_ENDPOINT",
  "R2_BUCKET",
];

/** Maps each deliverable of `tag` from its staged name to its R2 filename. */
export function r2Deliverables(tag) {
  const version = String(tag ?? "").match(TAG)?.[1];
  if (!version) throw new Error(`The tag "${tag}" is not a release tag (vX.Y.Z).`);
  return RELEASE_MANIFEST.flatMap((entry) =>
    entry.deliverables.map((d) => ({
      stagedName: d.name,
      r2Name: d.r2Name(version),
      updaterOnly: Boolean(d.updaterOnly),
    })),
  );
}

/**
 * Generates `releases/latest.json` for `getoxide/website` (stable releases only).
 * `sizes` maps each R2 installer filename to its exact byte size.
 */
export function buildWebsiteManifest({ tag, sizes }) {
  const version = String(tag ?? "").match(TAG)?.[1];
  if (!version) throw new Error(`The tag "${tag}" is not a release tag (vX.Y.Z).`);
  if (version.includes("-")) throw new Error(`Refusing to build releases/latest.json for pre-release "${tag}".`);
  const base = r2ReleaseBase(tag);
  const assets = {};
  for (const { r2Name, updaterOnly } of r2Deliverables(tag)) {
    if (updaterOnly) continue;
    const size = sizes?.[r2Name];
    if (!Number.isSafeInteger(size) || size <= 0) {
      throw new Error(`Missing or invalid byte size for ${r2Name}.`);
    }
    assets[r2Name] = { url: `${base}${r2Name}`, size };
  }
  return { tag, assets };
}

/**
 * Returns R2 object keys under `releases/v.../` belonging to older releases than `tag`.
 * Refuses to run for pre-releases and never touches `releases/latest.json` or `releases/<tag>/`.
 */
export function r2StaleReleaseKeys({ tag, keys }) {
  const version = String(tag ?? "").match(TAG)?.[1];
  if (!version) throw new Error(`The tag "${tag}" is not a release tag (vX.Y.Z).`);
  if (version.includes("-")) throw new Error(`Refusing to clean up R2 releases for pre-release "${tag}".`);
  const currentPrefix = `releases/${tag}/`;
  return (keys ?? []).filter((key) => /^releases\/v[^/]+\//.test(key) && !key.startsWith(currentPrefix));
}

/**
 * The `latest.json` of a release. `signatures` maps each package name to the contents of its
 * `.sig` file. A missing or blank signature throws: an unsigned package would be refused by every install.
 */
export function buildUpdateFeed({ tag, repository, signatures, pubDate }) {
  const version = String(tag ?? "").match(TAG)?.[1];
  if (!version) throw new Error(`The tag "${tag}" is not a release tag (vX.Y.Z).`);
  const platforms = {};
  for (const { key, asset: name, r2Asset } of UPDATER_PLATFORMS) {
    const signature = String(signatures?.[name] ?? "").trim();
    if (!signature) throw new Error(`The signature of ${name} is missing or empty.`);
    platforms[key] = { url: `${r2ReleaseBase(tag)}${r2Asset(version)}`, signature };
  }
  return { version, notes: `https://github.com/${repository}/releases/tag/${tag}`, pub_date: pubDate, platforms };
}

/**
 * Extracts `UPDATE_PUBKEY_LINE` from `crates/oxide-core/src/updates/signature.rs`, wraps it in the base64
 * minisign public-key format, and computes its uppercase 16-hex key ID.
 */
export function extractUpdatePublicKey(updatesRs) {
  const pubkeyLine = String(updatesRs ?? "").match(/const UPDATE_PUBKEY_LINE:\s*&str\s*=\s*"([^"]+)"/)?.[1];
  if (!pubkeyLine) throw new Error("Cannot find UPDATE_PUBKEY_LINE in crates/oxide-core/src/updates/signature.rs.");
  const keyBytes = Buffer.from(pubkeyLine, "base64");
  if (keyBytes.length !== 42 || keyBytes.subarray(0, 2).toString("latin1") !== "Ed") {
    throw new Error("UPDATE_PUBKEY_LINE in crates/oxide-core/src/updates/signature.rs is not a valid minisign Ed25519 public key.");
  }
  const keyId = Buffer.from(keyBytes.subarray(2, 10)).reverse().toString("hex").toUpperCase();
  const pubkey = Buffer.from(`untrusted comment: minisign public key: ${keyId}\n${pubkeyLine}\n`, "utf8").toString("base64");
  return { pubkey, pubkeyLine, keyId };
}

/**
 * Verifies every updater package `{ name, data, signature }` against `pubkey`.
 * Fails naming every package whose signature does not verify.
 */
export function verifyUpdaterPackages({ pubkey, packages }) {
  const failures = [];
  for (const { name, data, signature } of packages) {
    const check = checkUpdaterSignature({ pubkey, signature, data, name });
    if (!check.ok) failures.push(check.message);
  }
  if (failures.length > 0) return { ok: false, message: failures.join("\n") };
  return { ok: true, message: `Verified ${packages.length} updater package(s).` };
}

/**
 * Whether `signature` (a package's `.sig` minisign file) is a valid minisign
 * signature of `data` by `pubkey` (`UPDATE_PUBKEY_LINE` in `crates/oxide-core/src/updates/signature.rs`), checked the way the
 * in-app updater checks it: the package signature and the signature over its trusted comment. A release
 * signed with any other key would be refused by every install, so the feed is never written for it.
 */
export function checkUpdaterSignature({ pubkey, signature, data, name }) {
  const refuse = (why) => ({ ok: false, message: `The updater signature of ${name} ${why}` });
  // Each file is base64 of the minisign text; its second line is base64 of the binary key or signature.
  const lines = (base64) => Buffer.from(String(base64 ?? "").trim(), "base64").toString("utf8").split("\n");
  const key = Buffer.from(lines(pubkey)[1] ?? "", "base64");
  const [, packed = "", trusted = "", global = ""] = lines(signature);
  const sig = Buffer.from(packed, "base64");
  const globalSig = Buffer.from(global, "base64");
  if (key.length !== 42 || key.subarray(0, 2).toString("latin1") !== "Ed") return refuse("cannot be checked: the public key is malformed.");
  const algorithm = sig.subarray(0, 2).toString("latin1");
  if (sig.length !== 74 || !["Ed", "ED"].includes(algorithm) || !trusted.startsWith("trusted comment: ") || globalSig.length !== 64) {
    return refuse("is malformed.");
  }
  const keyId = (bytes) => Buffer.from(bytes.subarray(2, 10)).reverse().toString("hex").toUpperCase();
  if (!key.subarray(2, 10).equals(sig.subarray(2, 10))) {
    return refuse(`was made by key ${keyId(sig)}, not by the app's updater key ${keyId(key)}.`);
  }
  const publicKey = createPublicKey({ key: { kty: "OKP", crv: "Ed25519", x: key.subarray(10).toString("base64url") }, format: "jwk" });
  const message = algorithm === "ED" ? createHash("blake2b512").update(data).digest() : data;
  if (!verify(null, message, publicKey, sig.subarray(10))) return refuse("does not match the package.");
  const comment = Buffer.from(trusted.slice("trusted comment: ".length), "utf8");
  if (!verify(null, Buffer.concat([sig.subarray(10), comment]), publicKey, globalSig)) return refuse("has a changed trusted comment.");
  return { ok: true, message: `The updater signature of ${name} matches the app's updater key ${keyId(key)}.` };
}

/** Whether a release asset exists only for the updater, so notes and the Downloads table leave it out. */
export function isUpdaterOnlyAsset(name) {
  return /\.sig$/.test(name) || UPDATER_ONLY_DELIVERABLES.has(name) || name === "latest.json";
}

/** The `sha256sum` listing of a release without the updater-only assets, for the notes. */
export function releaseChecksums(listing) {
  /** The file name of a `sha256sum` line: the last field, without the binary-mode asterisk. */
  const assetOf = (line) => line.trim().split(/\s+\*?/).pop();
  return lf(listing).split("\n")
    .filter((line) => line.trim() && !isUpdaterOnlyAsset(assetOf(line)) && !isRepositoryAsset(assetOf(line)))
    .map((line) => `${line}\n`).join("");
}

/** Every package URL in a feed, for the reachability check. */
export function feedUrls(feed) {
  return Object.values(feed?.platforms ?? {}).map((entry) => entry.url);
}

/** Compares two `vX.Y.Z[-pre.N]` tags by semver order (negative if a < b). */
function compareReleaseTags(a, b) {
  const parse = (tag) => {
    const match = String(tag ?? "").match(/^v(\d+)\.(\d+)\.(\d+)(?:-([0-9A-Za-z.-]+))?$/);
    if (!match) return undefined;
    return { core: [Number(match[1]), Number(match[2]), Number(match[3])], pre: match[4] };
  };
  const left = parse(a);
  const right = parse(b);
  if (!left || !right) return 0;
  for (let i = 0; i < 3; i += 1) {
    if (left.core[i] !== right.core[i]) return left.core[i] - right.core[i];
  }
  if (!left.pre && !right.pre) return 0;
  if (!left.pre) return 1;
  if (!right.pre) return -1;
  const lp = left.pre.split(".");
  const rp = right.pre.split(".");
  for (let i = 0; i < Math.max(lp.length, rp.length); i += 1) {
    if (lp[i] === undefined) return -1;
    if (rp[i] === undefined) return 1;
    const ln = /^\d+$/.test(lp[i]);
    const rn = /^\d+$/.test(rp[i]);
    if (ln && rn && Number(lp[i]) !== Number(rp[i])) return Number(lp[i]) - Number(rp[i]);
    if (ln !== rn) return ln ? -1 : 1;
    if (lp[i] !== rp[i]) return lp[i] < rp[i] ? -1 : 1;
  }
  return 0;
}

/**
 * Picks the `latest.json` asset URL of the newest non-draft release by semver `tag_name`
 * from a GitHub releases API response.
 */
export function prereleaseFeedUrl(releases) {
  if (!Array.isArray(releases)) return undefined;
  let best;
  for (const release of releases) {
    if (release?.draft) continue;
    if (!TAG.test(String(release?.tag_name ?? ""))) continue;
    const asset = (release.assets ?? []).find((candidate) => candidate?.name === "latest.json" && candidate?.browser_download_url);
    if (!asset) continue;
    if (!best || compareReleaseTags(release.tag_name, best.tag) > 0) {
      best = { tag: release.tag_name, url: asset.browser_download_url };
    }
  }
  return best?.url;
}

function feedProblems(feed, label, { tag }) {
  if (!feed || typeof feed !== "object") return [`the ${label} is missing or not JSON`];
  const problems = [];
  const entries = Object.entries(feed.platforms ?? {});
  if (entries.length === 0) problems.push(`the ${label} has no platforms`);
  for (const [key, entry] of entries) {
    if (!String(entry?.signature ?? "").trim()) problems.push(`the ${label} has no signature for ${key}`);
    if (!String(entry?.url ?? "").startsWith(r2ReleaseBase(tag))) problems.push(`the ${label} points ${key} outside ${tag}'s assets`);
  }
  return problems;
}

/**
 * The post-publish check of both feeds. The stable feed names the published release only when
 * it is stable, and must never name a pre-release.
 */
export function checkPublishedFeeds({ tag, stable, prerelease }) {
  const version = String(tag ?? "").match(TAG)?.[1];
  if (!version) return { ok: false, message: `The tag "${tag}" is not a release tag.` };
  const isStable = !version.includes("-");
  const problems = [];
  if (isStable) {
    if (stable?.version !== version) problems.push(`the stable feed names ${stable?.version ?? "nothing"}, not ${version}`);
    problems.push(...feedProblems(stable, "stable feed", { tag }));
  } else if (stable?.version === version) {
    problems.push(`the stable feed names the pre-release ${version}`);
  }
  if (prerelease !== undefined) {
    if (prerelease?.version !== version) problems.push(`the pre-release feed names ${prerelease?.version ?? "nothing"}, not ${version}`);
    problems.push(...feedProblems(prerelease, "pre-release feed", { tag }));
  }
  if (problems.length > 0) return { ok: false, message: `Feeds are wrong for ${tag}: ${problems.join("; ")}.` };
  return { ok: true, message: `Feeds are right for ${tag}.` };
}

/**
 * The Linux package repositories (ADR-0021). APT is a flat repository made of release assets; DNF
 * keeps only its metadata on the update site, and its packages are the release's own assets.
 * One OpenPGP key signs the APT `InRelease`, every `.rpm` and the DNF `repomd.xml`.
 */
export const REPOSITORY_SECRETS = ["OXIDE_REPOSITORY_SIGNING_KEY", "OXIDE_REPOSITORY_SIGNING_KEY_PASSPHRASE"];
/** The signed APT index, as release assets. One index lists the amd64 and arm64 packages. */
export const APT_REPOSITORY_FILES = ["InRelease", "Release", "Packages"];
/** The public half of the repository key (binary for apt's `signed-by`, armored for rpm and dnf). */
export const REPOSITORY_KEY_FILES = ["oxide-repository.gpg", "oxide-repository.asc"];
const REPOSITORY_ARCHES = [
  { asset: "x64", deb: "amd64", rpm: "x86_64" },
  { asset: "arm64", deb: "arm64", rpm: "aarch64" },
];

/**
 * What a release contributes to the repositories. Throws when a package is missing: a repository
 * that lacks an architecture would make that architecture's `apt upgrade` silently stop.
 * Pre-releases are signed too (a draft's assets rehearse the repositories) but never reach DNF:
 * GitHub's "latest" link already keeps them out of APT, and `dnf.publish` keeps them off the update site.
 */
export function repositoryPlan({ tag, assetNames }) {
  const version = String(tag ?? "").match(TAG)?.[1];
  if (!version) throw new Error(`The tag "${tag}" is not a release tag (vX.Y.Z).`);
  const rpmVersion = version.replace(/-/, "~");
  const pick = (extension, field) => REPOSITORY_ARCHES.map((arch) => {
    const name = extension === "deb"
      ? `Oxide_${version}_${arch.deb}.deb`
      : `Oxide-${rpmVersion}-1.${arch.rpm}.rpm`;
    if (!assetNames.includes(name)) throw new Error(`The release has no ${name}; the repositories need one .${extension} per architecture.`);
    return { name, arch: arch[field] };
  });
  const stable = !version.includes("-");
  return {
    version,
    stable,
    debs: pick("deb", "deb"),
    rpms: pick("rpm", "rpm"),
    aptFiles: [...APT_REPOSITORY_FILES, ...REPOSITORY_KEY_FILES],
    dnf: { publish: stable, baseUrl: r2ReleaseBase(tag), sitePath: "rpm" },
  };
}

/** The DNF metadata archive attached to every release so the update site can be rebuilt at any time. */
export const DNF_SITE_ASSET = "dnf-site.tar.gz";

/** Whether a release asset exists only for the repositories, so the notes' checksum list leaves it out. */
export function isRepositoryAsset(name) {
  return APT_REPOSITORY_FILES.includes(name) || REPOSITORY_KEY_FILES.includes(name) || name === DNF_SITE_ASSET;
}

/**
 * The APT `Release` file of the flat repository. It pins `Packages` by hash and size, and the
 * signed `InRelease` carries it, so a tampered index or package is refused. `date` is RFC 2822 in UTC.
 */
export function aptReleaseFile({ packagesText, date }) {
  const bytes = Buffer.from(packagesText, "utf8");
  return [
    "Origin: Oxide",
    "Label: Oxide",
    "Suite: stable",
    `Date: ${date}`,
    `Architectures: ${REPOSITORY_ARCHES.map(({ deb }) => deb).join(" ")}`,
    "Description: Oxide Linux packages",
    "SHA256:",
    ` ${sha256(bytes)} ${bytes.length} Packages`,
    "",
  ].join("\n");
}

/** The update site on Oxide's domain (Cloudflare Workers Static Assets), serving DNF metadata and redirects. */
export const UPDATE_SITE = "https://updates.getoxide.dev/";

/** Where the documented setup, and the packages' maintainer scripts, put Oxide's APT source, its key and the DNF repo file. */
export const APT_SOURCE_PATH = "/etc/apt/sources.list.d/oxide.list";
export const APT_KEYRING_PATH = "/usr/share/keyrings/oxide.gpg";
export const DNF_REPO_PATH = "/etc/yum.repos.d/oxide.repo";

/** The flat APT repository on Oxide's update domain (redirects to the latest release's assets). */
const APT_SITE = `${UPDATE_SITE}apt/`;

/** The one line of the APT source: the flat repository of the latest release, signed by the Oxide keyring only. */
export function aptSourceFile() {
  return `deb [signed-by=${APT_KEYRING_PATH}] ${APT_SITE} ./\n`;
}

/** The `.repo` file users add to `/etc/yum.repos.d/`: both package and metadata signatures are checked. */
export function dnfRepoFile() {
  return [
    "[oxide]",
    "name=Oxide",
    `baseurl=${UPDATE_SITE}rpm/`,
    "enabled=1",
    "gpgcheck=1",
    "repo_gpgcheck=1",
    `gpgkey=${UPDATE_SITE}rpm/${REPOSITORY_KEY_FILES[1]}`,
    "metadata_expire=6h",
    "skip_if_unavailable=1",
    "",
  ].join("\n");
}

const sha256 = (text) => createHash("sha256").update(text).digest("hex");

/** Index entries of an APT `Packages` file: one stanza per package. */
function aptStanzas(text) {
  return lf(text).split(/\n\s*\n/).filter((block) => block.trim()).map((block) => Object.fromEntries(
    block.split("\n").map((line) => line.match(/^([\w-]+):\s*(.*)$/)).filter(Boolean).map(([, key, value]) => [key, value.trim()]),
  ));
}

/**
 * The post-publish check of the APT index: `Release` pins `Packages`, and `Packages` names the
 * package of each architecture with the hash of the file users download. (The `InRelease`
 * signature is checked with gpgv in the workflow.) `hashes` maps asset names to their SHA-256.
 */
export function checkAptRepository({ plan, releaseText, packagesText, hashes }) {
  const problems = [];
  const pinned = lf(releaseText).match(/^ ([0-9a-f]{64}) (\d+) Packages$/m);
  if (!pinned || pinned[1] !== sha256(Buffer.from(packagesText, "utf8")) || Number(pinned[2]) !== Buffer.byteLength(packagesText, "utf8")) {
    problems.push("the Release file does not pin this Packages file");
  }
  const stanzas = aptStanzas(packagesText);
  for (const { name, arch } of plan.debs) {
    const entry = stanzas.find((stanza) => stanza.Architecture === arch);
    if (!entry) problems.push(`Packages has no ${arch} package`);
    else if (entry.Package !== "oxide") problems.push(`the ${arch} package is named ${entry.Package}, not oxide`);
    else if (entry.Filename?.replace(/^\.\//, "") !== name) problems.push(`the ${arch} package points at ${entry.Filename}, not ${name}`);
    else if (entry.SHA256 !== hashes?.[name]) problems.push(`the hash of ${name} in Packages is not the published file's`);
  }
  if (problems.length > 0) return { ok: false, message: `The APT repository of v${plan.version} is wrong: ${problems.join("; ")}.` };
  return { ok: true, message: `The APT repository of v${plan.version} pins its index and lists amd64 and arm64.` };
}

/**
 * The post-publish check of the DNF metadata: `repomd.xml` pins `primary.xml.gz` (`primarySha256` is
 * the hash of the file fetched), and `primary` points each package at the release's own asset with its hash.
 * (The `repomd.xml` signature is checked with gpg in the workflow.)
 */
export function checkDnfRepository({ plan, repomd, primaryXml, primarySha256, hashes }) {
  const problems = [];
  const primaryData = String(repomd).match(/<data type="primary">[\s\S]*?<\/data>/)?.[0];
  const pinnedHash = primaryData?.match(/<checksum type="sha256">([^<]+)<\/checksum>/)?.[1];
  if (!pinnedHash || pinnedHash !== primarySha256) problems.push("repomd.xml does not pin this primary file");
  const entries = [...String(primaryXml).matchAll(/<package type="rpm">[\s\S]*?<\/package>/g)].map(([block]) => ({
    arch: block.match(/<arch>([^<]*)<\/arch>/)?.[1],
    sha: block.match(/<checksum type="sha256"[^>]*>([^<]*)<\/checksum>/)?.[1],
    base: block.match(/<location[^>]*xml:base="([^"]*)"/)?.[1],
    href: block.match(/<location[^>]*href="([^"]*)"/)?.[1],
    name: block.match(/<name>([^<]*)<\/name>/)?.[1],
  }));
  for (const { name, arch } of plan.rpms) {
    const entry = entries.find((candidate) => candidate.href === name && candidate.arch === arch);
    if (!entry) problems.push(`primary has no ${arch} package at ${name}`);
    else if (entry.name !== "oxide") problems.push(`${name} is named ${entry.name}, not oxide`);
    else if (entry.base !== plan.dnf.baseUrl) problems.push(`${name} is located at ${entry.base ?? "no base"}, not the release's assets`);
    else if (entry.sha !== hashes?.[name]) problems.push(`the hash of ${name} in primary is not the published file's`);
  }
  if (problems.length > 0) return { ok: false, message: `The DNF repository of v${plan.version} is wrong: ${problems.join("; ")}.` };
  return { ok: true, message: `The DNF repository of v${plan.version} pins its primary file and points both architectures at the release's assets.` };
}

/** The names among `names` that `env` does not set to a non-blank value. */
export function missingSecrets(env, names) {
  return names.filter((name) => !String(env?.[name] ?? "").trim());
}

/**
 * The names among `names` whose presence flag `HAS_<name>` is not exactly "true". The build jobs test a
 * secret with the expression `secrets.X != ''`, so no key's value ever reaches their environment.
 */
export function missingPresent(env, names) {
  return names.filter((name) => env?.[`HAS_${name}`] !== "true");
}

// Packages that break when moved alone.
const MANUAL_GROUPS = new Set(["gpui-kit"]);
const MANUAL_CRATE_PATTERN = /^gpui($|[-_])/;

function parseVersion(version) {
  const match = String(version ?? "").match(/^v?(\d+)\.(\d+)\.\d+/);
  return match ? { major: Number(match[1]), minor: Number(match[2]) } : undefined;
}

// Why an update needs a human, or undefined when it is low-risk.
function riskOf({ dependencyName: name, updateType, prevVersion, newVersion, dependencyGroup }) {
  if (MANUAL_GROUPS.has(dependencyGroup)) return `${name} is in the ${dependencyGroup} group`;
  if (MANUAL_CRATE_PATTERN.test(String(name ?? ""))) return `${name} is a GPUI crate`;
  const previous = parseVersion(prevVersion);
  if (!previous || !parseVersion(newVersion)) return `${name} has unreadable versions (${prevVersion ?? "?"} → ${newVersion ?? "?"})`;
  switch (updateType) {
    case "version-update:semver-patch":
      return previous.major === 0 && previous.minor === 0 ? `${name} ${prevVersion} is 0.0.x, so a patch may break` : undefined;
    case "version-update:semver-minor":
      return previous.major === 0 ? `${name} ${prevVersion} is 0.x, so a minor may break` : undefined;
    case "version-update:semver-major":
      return `${name} is a major update`;
    default:
      return `${name} has an unknown update type "${updateType ?? ""}"`;
  }
}

/**
 * Whether a Dependabot PR may auto-merge once the gate passes. The input is
 * dependabot/fetch-metadata's `updated-dependencies-json`.
 */
export function dependabotDecision(updatedDependencies) {
  if (!Array.isArray(updatedDependencies) || updatedDependencies.length === 0) {
    return { decision: "manual", reason: "no updated dependencies could be read" };
  }
  const risks = updatedDependencies.map(riskOf).filter(Boolean);
  if (risks.length > 0) return { decision: "manual", reason: risks.join("; ") };
  return { decision: "auto", reason: "every update is a patch, or a minor of a package at 1.0 or later" };
}

// Node platform names and how the plan names them.
const OS_NAMES = { darwin: "macOS", win32: "Windows", linux: "Linux" };
const EVERY_OS = Object.keys(OS_NAMES);
/** The Rust target the local Windows check compiles for. */
export const WINDOWS_TARGET = "x86_64-pc-windows-msvc";
const CI_JOB_ONLY = (job, what) => `CI only: the ${job} job ${what}`;

/**
 * The advisory scans: run daily by advisories.yml (which tracks findings in an
 * issue) and as a gate before a release builds. Not PR checks: a new advisory
 * against an untouched dependency would block unrelated work.
 */
export const ADVISORY_SCANS = [
  { id: "cargo-deny-advisories", command: ["cargo", "deny", "--locked", "check", "advisories"] },
];

// What the PR lanes run, in the order the local runner runs it. A check with
// `ci` instead of a command needs a tool or context that only CI has.
const CHECKS = [
  { id: "rust-fmt", tiers: ["fast", "pr"], platforms: EVERY_OS, command: ["cargo", "fmt", "--all", "--check"] },
  // ADR-0016: Git and gh start only in the hardened builders. Pure Node, so it is cheap enough for `fast`.
  { id: "process-builders", tiers: ["fast", "pr"], platforms: EVERY_OS, command: ["node", "tools/checks/process-builders.mjs"] },
  // ADR-0019: OS-specific code lives in crates/oxide-platform. Pure Node, so it is cheap enough for `fast`.
  { id: "platform-layer", tiers: ["fast", "pr"], platforms: EVERY_OS, command: ["node", "tools/checks/platform-layer.mjs"] },
  // ADR-0036: crate dependencies point one way. Reads the manifests with `cargo metadata --no-deps`, so it is cheap enough for `fast`.
  { id: "crate-dependencies", tiers: ["fast", "pr"], platforms: EVERY_OS, command: ["node", "tools/checks/crate-dependencies.mjs"] },
  // docs/adr/README.md: ADR numbers are unique. Pure Node, so it is cheap enough for `fast`.
  { id: "adr-numbers", tiers: ["fast", "pr"], platforms: EVERY_OS, command: ["node", "tools/checks/adr-numbers.mjs"] },
  // ADR-0016: Maintainer scripts run as root; pure Node test, cheap enough for `fast` (`pr` runs it via `tooling-tests`).
  { id: "maintainer-scripts", tiers: ["fast"], platforms: EVERY_OS, command: ["node", "--test", "tools/ci/maintainer-scripts.test.mjs"] },
  { id: "tooling-tests", tiers: ["pr"], platforms: EVERY_OS, command: ["node", "--test", "tools/**/*.test.mjs"] },
  { id: "clippy", tiers: ["pr"], platforms: EVERY_OS, command: ["cargo", "clippy", "--locked", "--workspace", "--all-targets", "--", "-D", "warnings"] },
  { id: "rust-test", tiers: ["pr"], platforms: EVERY_OS, command: ["cargo", "nextest", "run", "--locked", "--workspace"] },
  { id: "release-build", tiers: ["pr"], platforms: EVERY_OS, command: ["cargo", "build", "--release", "--locked", "-p", "oxide-app"] },
  { id: "cargo-deny", tiers: ["pr"], platforms: EVERY_OS, ci: CI_JOB_ONLY("supply-chain", "installs cargo-deny and checks bans, licences and sources") },
  { id: "dependency-review", tiers: ["pr"], platforms: EVERY_OS, ci: CI_JOB_ONLY("supply-chain", "asks GitHub to review dependencies the PR adds") },
  { id: "actionlint", tiers: ["pr"], platforms: EVERY_OS, ci: CI_JOB_ONLY("automation", "installs actionlint") },
  { id: "zizmor", tiers: ["pr"], platforms: EVERY_OS, ci: CI_JOB_ONLY("automation", "installs zizmor") },
  { id: "schemas", tiers: ["pr"], platforms: EVERY_OS, ci: CI_JOB_ONLY("automation", "installs check-jsonschema") },
  { id: "pr-title", tiers: ["pr"], platforms: EVERY_OS, ci: CI_JOB_ONLY("pr-title", "checks the pull request title") },
  // Local only (`node tools/check.mjs windows`): the CI Windows lane runs the real Clippy. This
  // cross-compiles on macOS and Linux with cargo-xwin, which fetches the Windows SDK headers that
  // C dependencies such as `ring` need.
  {
    id: "windows-clippy",
    tiers: ["windows"],
    platforms: ["darwin", "linux"],
    command: ["cargo", "xwin", "clippy", "--locked", "--target", WINDOWS_TARGET, "--workspace", "--all-targets", "--", "-D", "warnings"],
  },
];

function skipReason(check, platform) {
  if (check.ci) return check.ci;
  if (check.platforms.includes(platform)) return undefined;
  const where = check.platforms.map((name) => OS_NAMES[name]).join(" and ");
  return `runs only on ${where}`;
}

/**
 * The commands the PR lanes run on this OS, in order, and what the local
 * runner can't run here and why. `fast` is the pre-commit subset; `windows` is the Windows
 * cross-check for contributors on another OS.
 */
export function localPlan(platform, tier = "pr") {
  if (!Object.hasOwn(OS_NAMES, platform)) throw new Error(`Unsupported platform "${platform}".`);
  if (!["fast", "pr", "windows"].includes(tier)) throw new Error(`Unknown tier "${tier}": use fast, pr or windows.`);
  const plan = { run: [], skipped: [] };
  for (const check of CHECKS.filter(({ tiers }) => tiers.includes(tier))) {
    const reason = skipReason(check, platform);
    if (reason) plan.skipped.push({ id: check.id, reason });
    else plan.run.push({ id: check.id, command: check.command });
  }
  return plan;
}

/** A command as one line to copy into a shell. Quoting keeps glob patterns for the program to expand. */
export function commandLine(command) {
  return command.map((part) => (/[\s*?]/.test(part) ? `"${part}"` : part)).join(" ");
}

/** Expected Rust cache slots (one per lane and OS/platform) on main. */
export const RUST_CACHE_SLOTS = [
  "rust-macos",
  "rust-windows",
  "rust-linux",
  ...RELEASE_MANIFEST.map((entry) => `bundle-${entry.platform}`),
];

/**
 * Plan which GitHub Actions caches on `refs/heads/main` to keep and which to
 * delete so total repository cache usage stays within GitHub's 10 GB budget.
 * Keeps the newest cache per `RUST_CACHE_SLOTS` entry and marks superseded or
 * legacy `v0-rust-` caches on `main` for deletion.
 */
export function cachePrunePlan(caches) {
  const bySlot = new Map(RUST_CACHE_SLOTS.map((slot) => [slot, []]));
  const del = [];
  for (const cache of caches ?? []) {
    if (!cache || typeof cache.key !== "string" || !cache.key.startsWith("v0-rust-")) continue;
    if (cache.ref && cache.ref !== "refs/heads/main") continue;
    const slot = RUST_CACHE_SLOTS.find(
      (candidate) => cache.key.startsWith(`v0-rust-${candidate}-`) || cache.key === `v0-rust-${candidate}`,
    );
    if (!slot) del.push(cache);
    else bySlot.get(slot).push(cache);
  }
  const keep = [];
  for (const entries of bySlot.values()) {
    entries.sort((a, b) => String(b.created_at ?? "").localeCompare(String(a.created_at ?? "")) || (b.id ?? 0) - (a.id ?? 0));
    if (entries.length > 0) keep.push(entries[0]);
    del.push(...entries.slice(1));
  }
  keep.sort((a, b) => (a.id ?? 0) - (b.id ?? 0));
  del.sort((a, b) => (a.id ?? 0) - (b.id ?? 0));
  const sumBytes = (list) => list.reduce((total, item) => total + (Number(item.size_in_bytes) || 0), 0);
  return {
    keep,
    delete: del,
    totalKeptBytes: sumBytes(keep),
    totalDeletedBytes: sumBytes(del),
  };
}

/** Supported remote server targets for `oxide-remote` (mirrors `RemoteTarget` in `crates/oxide-core/src/remote_daemon.rs`). */
export const OXIDE_REMOTE_TARGETS = [
  { target: "linux-x86_64", rustTarget: "x86_64-unknown-linux-gnu", runner: "ubuntu-22.04", artifact: "oxide-remote-linux-x86_64" },
  { target: "linux-aarch64", rustTarget: "aarch64-unknown-linux-gnu", runner: "ubuntu-22.04-arm", artifact: "oxide-remote-linux-aarch64" },
  { target: "macos-arm64", rustTarget: "aarch64-apple-darwin", runner: "macos-26", artifact: "oxide-remote-macos-arm64" },
  { target: "macos-x86_64", rustTarget: "x86_64-apple-darwin", runner: "macos-26", artifact: "oxide-remote-macos-x86_64" },
];

/**
 * Verifies an `oxide-remote` binary against its `.minisig` signature, `.sha256` digest,
 * expected target, and expected version, matching `verify_remote_binary_with_key`.
 */
export function checkRemoteBinarySignature({ pubkey, signature, sha256, data, target, version }) {
  const entry = OXIDE_REMOTE_TARGETS.find((candidate) => candidate.target === target);
  if (!entry) return { ok: false, message: `Unknown oxide-remote target "${target}".` };
  const actualSha = createHash("sha256").update(data).digest("hex");
  if (actualSha !== String(sha256 ?? "").trim().toLowerCase()) {
    return { ok: false, message: `${entry.artifact} SHA-256 mismatch: expected ${String(sha256 ?? "").trim()}, got ${actualSha}.` };
  }
  const sigCheck = checkUpdaterSignature({ pubkey, signature, data, name: entry.artifact });
  if (!sigCheck.ok) return sigCheck;

  const lines = Buffer.from(String(signature ?? "").trim(), "base64").toString("utf8").split("\n");
  const trusted = lines[2] ?? "";
  const comment = trusted.slice("trusted comment: ".length);
  const fields = Object.fromEntries(
    comment.split("\t").map((part) => {
      const idx = part.indexOf(":");
      return idx >= 0 ? [part.slice(0, idx), part.slice(idx + 1).trim()] : ["", ""];
    }),
  );
  if (fields.file !== entry.artifact) {
    return { ok: false, message: `${entry.artifact} signature artifact "${fields.file ?? ""}" does not match "${entry.artifact}".` };
  }
  if (fields.version !== version) {
    return { ok: false, message: `${entry.artifact} signature version "${fields.version ?? ""}" does not match "${version}".` };
  }
  return { ok: true, message: `Verified ${entry.artifact} (${version}, sha256 ${actualSha.slice(0, 12)}...).` };
}

/** Verifies every `{ target, data, signature, sha256 }` `oxide-remote` deliverable against `pubkey` and `version`. */
export function verifyRemotePackages({ pubkey, version, packages }) {
  const failures = [];
  for (const pkg of packages) {
    const check = checkRemoteBinarySignature({ pubkey, version, ...pkg });
    if (!check.ok) failures.push(check.message);
  }
  if (failures.length > 0) return { ok: false, message: failures.join("\n") };
  return { ok: true, message: `Verified ${packages.length} oxide-remote binary package(s).` };
}
