#!/usr/bin/env node
// Packages Oxide for Linux as AppImage, .deb, and .rpm using pinned, hash-checked tools.
//
//   node tools/package-linux.mjs <linux-x64|linux-aarch64> <version> [--binary <path>] [--bundle-dir <dir>]
import { execFileSync } from "node:child_process";
import { chmodSync, copyFileSync, mkdirSync, mkdtempSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { tmpdir } from "node:os";
import { fileURLToPath } from "node:url";
import {
  ICON_FILES,
  LICENSE_FILES,
  LINUX_PACKAGING_TOOLS,
  desktopEntry,
  linuxBundlePlan,
  nfpmConfig,
  verifyToolChecksum,
} from "./ci/linux-packaging.mjs";

const repoRoot = fileURLToPath(new URL("../", import.meta.url));

function parseArgs(argv) {
  const [platform, version, ...rest] = argv;
  if (!platform || !version) {
    throw new Error("Usage: node tools/package-linux.mjs <linux-x64|linux-aarch64> <version> [--binary <path>] [--bundle-dir <dir>]");
  }
  const flag = (name, fallback) => {
    const idx = rest.indexOf(name);
    return idx >= 0 && rest[idx + 1] ? rest[idx + 1] : fallback;
  };
  return {
    platform,
    version: version.replace(/^v/, ""),
    binaryPath: resolve(repoRoot, flag("--binary", "target/release/oxide-app")),
    bundleDir: resolve(repoRoot, flag("--bundle-dir", "target/release/bundle")),
  };
}

async function downloadVerified(toolName, { url, sha256 }, destPath) {
  const response = await fetch(url, { signal: AbortSignal.timeout(120_000) });
  if (!response.ok) {
    throw new Error(`Failed to download ${toolName} from ${url}: HTTP ${response.status}`);
  }
  const bytes = Buffer.from(await response.arrayBuffer());
  verifyToolChecksum(toolName, bytes, sha256);
  writeFileSync(destPath, bytes);
}

async function prepareTools(workDir, platform) {
  const nfpmSpec = LINUX_PACKAGING_TOOLS.nfpm.artifacts[platform];
  const appimageSpec = LINUX_PACKAGING_TOOLS.appimagetool.artifacts[platform];
  const runtimeSpec = LINUX_PACKAGING_TOOLS.appimageRuntime.artifacts[platform];
  if (!nfpmSpec || !appimageSpec || !runtimeSpec) throw new Error(`Unsupported Linux platform "${platform}".`);

  const nfpmArchive = join(workDir, "nfpm.tar.gz");
  const nfpmBin = join(workDir, "nfpm");
  const appimagetoolBin = join(workDir, "appimagetool");
  const runtimeBin = join(workDir, "runtime");

  await Promise.all([
    downloadVerified("nfpm", nfpmSpec, nfpmArchive),
    downloadVerified("appimagetool", appimageSpec, appimagetoolBin),
    downloadVerified("appimageRuntime", runtimeSpec, runtimeBin),
  ]);

  execFileSync("tar", ["-xzf", nfpmArchive, "-C", workDir, "nfpm"], { stdio: "inherit" });
  chmodSync(nfpmBin, 0o755);
  chmodSync(appimagetoolBin, 0o755);
  return { nfpmBin, appimagetoolBin, runtimeBin };
}

function buildAppDir(appDir, binaryPath, desktopPath) {
  mkdirSync(join(appDir, "usr/bin"), { recursive: true });
  mkdirSync(join(appDir, "usr/share/applications"), { recursive: true });
  mkdirSync(join(appDir, "usr/lib/Oxide/licenses"), { recursive: true });

  const appBinary = join(appDir, "usr/bin/oxide-app");
  copyFileSync(binaryPath, appBinary);
  chmodSync(appBinary, 0o755);
  symlinkSync("usr/bin/oxide-app", join(appDir, "AppRun"));

  copyFileSync(desktopPath, join(appDir, "Oxide.desktop"));
  copyFileSync(desktopPath, join(appDir, "usr/share/applications/Oxide.desktop"));

  for (const { src, size } of ICON_FILES) {
    const iconDir = join(appDir, `usr/share/icons/hicolor/${size}/apps`);
    mkdirSync(iconDir, { recursive: true });
    copyFileSync(join(repoRoot, src), join(iconDir, "oxide-app.png"));
  }
  copyFileSync(join(repoRoot, "crates/oxide-app/icons/128x128@2x.png"), join(appDir, "oxide-app.png"));
  symlinkSync("oxide-app.png", join(appDir, ".DirIcon"));

  for (const { src, name } of LICENSE_FILES) {
    copyFileSync(join(repoRoot, src), join(appDir, "usr/lib/Oxide/licenses", name));
  }
}

async function main() {
  const { platform, version, binaryPath, bundleDir } = parseArgs(process.argv.slice(2));
  const plan = linuxBundlePlan({ platform, version });
  const workDir = mkdtempSync(join(tmpdir(), "oxide-linux-pkg-"));

  try {
    const { nfpmBin, appimagetoolBin, runtimeBin } = await prepareTools(workDir, platform);

    const desktopPath = join(workDir, "Oxide.desktop");
    writeFileSync(desktopPath, desktopEntry(), "utf8");

    const appDir = join(workDir, "Oxide.AppDir");
    buildAppDir(appDir, binaryPath, desktopPath);

    const appimageOut = join(bundleDir, plan.appimagePath);
    const debOut = join(bundleDir, plan.debPath);
    const rpmOut = join(bundleDir, plan.rpmPath);
    mkdirSync(dirname(appimageOut), { recursive: true });
    mkdirSync(dirname(debOut), { recursive: true });
    mkdirSync(dirname(rpmOut), { recursive: true });

    execFileSync(appimagetoolBin, ["--appimage-extract-and-run", "--runtime-file", runtimeBin, appDir, appimageOut], {
      env: { ...process.env, ARCH: plan.appimageArch },
      stdio: "inherit",
    });

    for (const [format, target] of [["deb", debOut], ["rpm", rpmOut]]) {
      const cfgPath = join(workDir, `nfpm-${format}.yaml`);
      writeFileSync(
        cfgPath,
        nfpmConfig({ format, platform, version, binaryPath, desktopPath, repoRoot }),
        "utf8",
      );
      execFileSync(nfpmBin, ["package", "--packager", format, "--config", cfgPath, "--target", target], {
        stdio: "inherit",
      });
    }

    console.log(`Built Linux packages:\n- ${appimageOut}\n- ${debOut}\n- ${rpmOut}`);
  } finally {
    rmSync(workDir, { recursive: true, force: true });
  }
}

main().catch((error) => {
  console.error(error.message);
  process.exitCode = 1;
});
