// Packages the Windows NSIS installer from the built `oxide-app.exe` using pinned, hash-checked
// NSIS and `nsis_tauri_utils` archives.
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { existsSync, mkdirSync, readdirSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { RELEASE_MANIFEST } from "./policy.mjs";

const repoRoot = fileURLToPath(new URL("../..", import.meta.url));

export const WINDOWS_PACKAGING_TOOLS = {
  nsis: {
    version: "3.11",
    url: "https://github.com/tauri-apps/binary-releases/releases/download/nsis-3.11/nsis-3.11.zip",
    sha256: "c7d27f780ddb6cffb4730138cd1591e841f4b7edb155856901cdf5f214394fa1",
  },
  nsisTauriUtils: {
    version: "0.6.1",
    url: "https://github.com/tauri-apps/nsis-tauri-utils/releases/download/nsis_tauri_utils-v0.6.1/nsis_tauri_utils.zip",
    sha256: "83aede92017ac290a7f2bd606b01950cab2c0e88093d5f2dc9d2ae83bd94db96",
  },
};

export function verifySha256(buffer, expectedSha256, label) {
  const actual = createHash("sha256").update(buffer).digest("hex");
  if (actual !== expectedSha256.toLowerCase()) {
    throw new Error(`SHA-256 mismatch for ${label}: expected ${expectedSha256}, got ${actual}.`);
  }
  return actual;
}

export function viVersion(version) {
  const core = String(version).split("-", 1)[0];
  const parts = core.split(".").slice(0, 3);
  while (parts.length < 3) parts.push("0");
  return `${parts.join(".")}.0`;
}

export function windowsBundleOutPath({ platform, version, bundleDir }) {
  const entry = RELEASE_MANIFEST.find((candidate) => candidate.platform === platform);
  if (!entry) throw new Error(`Unknown platform "${platform}".`);
  const nsis = entry.deliverables.find((d) => d.kind === "nsis");
  if (!nsis) throw new Error(`Platform "${platform}" has no NSIS deliverable.`);
  return join(bundleDir, nsis.bundlePath(version));
}

async function downloadAndVerify(tool, zipPath, label) {
  const response = await fetch(tool.url);
  if (!response.ok) {
    throw new Error(`Failed to download ${label} from ${tool.url}: HTTP ${response.status}`);
  }
  const buffer = Buffer.from(await response.arrayBuffer());
  verifySha256(buffer, tool.sha256, label);
  mkdirSync(dirname(zipPath), { recursive: true });
  writeFileSync(zipPath, buffer);
}

function extractZip(zipPath, destDir) {
  mkdirSync(destDir, { recursive: true });
  if (process.platform === "win32") {
    execFileSync(
      "powershell.exe",
      [
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        `Expand-Archive -LiteralPath '${zipPath.replace(/'/g, "''")}' -DestinationPath '${destDir.replace(/'/g, "''")}' -Force`,
      ],
      { stdio: "inherit" },
    );
  } else {
    execFileSync("unzip", ["-qo", zipPath, "-d", destDir], { stdio: "inherit" });
  }
}

function findNsisRoot(extractDir) {
  if (existsSync(join(extractDir, "makensis.exe"))) return extractDir;
  for (const entry of readdirSync(extractDir, { withFileTypes: true })) {
    if (entry.isDirectory()) {
      const candidate = join(extractDir, entry.name);
      if (existsSync(join(candidate, "makensis.exe"))) return candidate;
    }
  }
  throw new Error(`makensis.exe not found under ${extractDir}`);
}

async function main() {
  const [platform, version, binaryArg, bundleDirArg] = process.argv.slice(2);
  if (!platform || !version || !binaryArg || !bundleDirArg) {
    console.error("Usage: node tools/ci/package-windows.mjs <platform> <version> <binaryPath> <bundleDir>");
    process.exit(2);
  }

  const binaryPath = resolve(binaryArg);
  const bundleDir = resolve(bundleDirArg);
  const outPath = resolve(windowsBundleOutPath({ platform, version, bundleDir }));
  mkdirSync(dirname(outPath), { recursive: true });

  const workDir = join(process.env.RUNNER_TEMP || tmpdir(), "oxide-nsis");
  const nsisZip = join(workDir, `nsis-${WINDOWS_PACKAGING_TOOLS.nsis.version}.zip`);
  const utilsZip = join(workDir, `nsis_tauri_utils-${WINDOWS_PACKAGING_TOOLS.nsisTauriUtils.version}.zip`);
  const nsisExtract = join(workDir, "nsis");

  await downloadAndVerify(WINDOWS_PACKAGING_TOOLS.nsis, nsisZip, `nsis-${WINDOWS_PACKAGING_TOOLS.nsis.version}.zip`);
  await downloadAndVerify(
    WINDOWS_PACKAGING_TOOLS.nsisTauriUtils,
    utilsZip,
    `nsis_tauri_utils-${WINDOWS_PACKAGING_TOOLS.nsisTauriUtils.version}.zip`,
  );

  extractZip(nsisZip, nsisExtract);
  const nsisRoot = findNsisRoot(nsisExtract);
  extractZip(utilsZip, nsisRoot);

  const makensis = join(nsisRoot, "makensis.exe");
  const nsiScript = join(repoRoot, "crates/oxide-app/windows/installer.nsi");
  const iconPath = join(repoRoot, "crates/oxide-app/icons/icon.ico");

  execFileSync(
    makensis,
    [
      `/DPRODUCTNAME=Oxide`,
      `/DMANUFACTURER=Oxide`,
      `/DMAINBINARYNAME=oxide-app.exe`,
      `/DVERSION=${version}`,
      `/DVI_VERSION=${viVersion(version)}`,
      `/DOUTFILE=${outPath}`,
      `/DBINARYPATH=${binaryPath}`,
      `/DICONPATH=${iconPath}`,
      nsiScript,
    ],
    { stdio: "inherit" },
  );
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  main().catch((err) => {
    console.error(err);
    process.exit(1);
  });
}
