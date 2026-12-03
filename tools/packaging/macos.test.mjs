import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdtempSync, mkdirSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, test } from "node:test";
import { fileURLToPath } from "node:url";
import { assembleMacosApp, dmgbuildSettings, macosInfoPlist, packageMacos } from "./macos.mjs";

describe("macosInfoPlist", () => {
  test("renders 1.0.x bundle identity, workspace version, icon, and minimum macOS 11", () => {
    const plist = macosInfoPlist({ version: "1.0.2" });
    assert.match(plist, /<key>CFBundleName<\/key>\s*<string>Oxide<\/string>/);
    assert.match(plist, /<key>CFBundleDisplayName<\/key>\s*<string>Oxide<\/string>/);
    assert.match(plist, /<key>CFBundleIdentifier<\/key>\s*<string>dev\.oxide\.app<\/string>/);
    assert.match(plist, /<key>CFBundleExecutable<\/key>\s*<string>oxide-app<\/string>/);
    assert.match(plist, /<key>CFBundleShortVersionString<\/key>\s*<string>1\.0\.2<\/string>/);
    assert.match(plist, /<key>CFBundleVersion<\/key>\s*<string>1\.0\.2<\/string>/);
    assert.match(plist, /<key>LSMinimumSystemVersion<\/key>\s*<string>11\.0<\/string>/);
    assert.match(plist, /<key>CFBundleIconFile<\/key>\s*<string>icon\.icns<\/string>/);
    assert.match(plist, /<key>CFBundlePackageType<\/key>\s*<string>APPL<\/string>/);
    assert.match(plist, /<key>NSHighResolutionCapable<\/key>\s*<true\/>/);
  });
});

describe("assembleMacosApp", () => {
  test("assembles Oxide.app with binary, Info.plist, icon, bundled licences, and ad-hoc codesign", () => {
    const dir = mkdtempSync(join(tmpdir(), "oxide-macos-app-"));
    try {
      const binaryPath = join(dir, "oxide-app");
      writeFileSync(binaryPath, "fake-mach-o");
      const outAppDir = join(dir, "Oxide.app");
      const calls = [];
      const run = (cmd, args) => calls.push({ cmd, args });

      assembleMacosApp({
        binaryPath,
        outAppDir,
        version: "1.0.2",
        run,
      });

      const exePath = join(outAppDir, "Contents/MacOS/oxide-app");
      assert.equal(readFileSync(exePath, "utf8"), "fake-mach-o");
      assert.ok((statSync(exePath).mode & 0o111) !== 0, "executable bit must be set");

      const plist = readFileSync(join(outAppDir, "Contents/Info.plist"), "utf8");
      assert.match(plist, /<key>CFBundleIdentifier<\/key>\s*<string>dev\.oxide\.app<\/string>/);
      assert.match(plist, /<key>CFBundleShortVersionString<\/key>\s*<string>1\.0\.2<\/string>/);

      assert.ok(statSync(join(outAppDir, "Contents/Resources/icon.icns")).size > 0);
      assert.ok(statSync(join(outAppDir, "Contents/Resources/LICENSE")).size > 0);
      assert.ok(statSync(join(outAppDir, "Contents/Resources/licenses/inter.txt")).size > 0);
      assert.ok(statSync(join(outAppDir, "Contents/Resources/licenses/jetbrains-mono.txt")).size > 0);

      assert.deepEqual(calls, [
        { cmd: "codesign", args: ["--force", "--deep", "--sign", "-", outAppDir] },
      ]);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });
});

describe("dmgbuildSettings", () => {
  test("configures drag-to-Applications layout matching crates/oxide-app/dmg/README.md", () => {
    const py = dmgbuildSettings({
      appPath: "/tmp/Oxide.app",
      backgroundPath: "/repo/crates/oxide-app/dmg/background.tiff",
      iconPath: "/repo/crates/oxide-app/icons/icon.icns",
    });
    assert.match(py, /window_rect\s*=\s*\(\(100,\s*100\),\s*\(660,\s*400\)\)/);
    assert.match(py, /icon_size\s*=\s*128/);
    assert.match(py, /'Oxide\.app':\s*\(180,\s*165\)/);
    assert.match(py, /'Applications':\s*\(480,\s*165\)/);
    assert.match(py, /symlinks\s*=\s*\{'Applications':\s*'\/Applications'\}/);
    assert.match(py, /background\s*=\s*'.*background\.tiff'/);
    assert.match(py, /icon\s*=\s*'.*icon\.icns'/);
    assert.match(py, /files\s*=\s*\['\/tmp\/Oxide\.app'\]/);
  });
});

describe("packageMacos", () => {
  test("builds manifest paths and puts Oxide.app at the root of Oxide.app.tar.gz", () => {
    const dir = mkdtempSync(join(tmpdir(), "oxide-macos-pkg-"));
    try {
      const binaryPath = join(dir, "oxide-app");
      writeFileSync(binaryPath, "fake-mach-o");
      const bundleDir = join(dir, "bundle");
      const recorded = [];

      const run = (cmd, args) => {
        if (cmd === "tar") {
          execFileSync(cmd, args);
          return;
        }
        recorded.push({ cmd, args });
      };

      const result = packageMacos({
        version: "1.0.2",
        binaryPath,
        bundleDir,
        dmgbuildBin: "dmgbuild",
        run,
      });

      assert.equal(result.dmgPath, join(bundleDir, "dmg/Oxide_1.0.2_aarch64.dmg"));
      assert.equal(result.tarPath, join(bundleDir, "macos/Oxide.app.tar.gz"));

      const entries = execFileSync("tar", ["-tzf", result.tarPath], { encoding: "utf8" })
        .split(/\r?\n/)
        .filter(Boolean);
      assert.ok(entries.some((e) => e === "Oxide.app/Contents/Info.plist"), "Oxide.app must be at archive root");
      assert.ok(entries.some((e) => e === "Oxide.app/Contents/MacOS/oxide-app"), "binary must be inside Oxide.app");
      assert.ok(entries.every((e) => e.startsWith("Oxide.app/")), `unexpected root entry in tar: ${entries.join(", ")}`);

      assert.equal(recorded[0].cmd, "codesign");
      assert.equal(recorded[1].cmd, "dmgbuild");
      assert.equal(recorded[1].args[0], "-s");
      assert.equal(recorded[1].args[2], "Oxide");
      assert.equal(recorded[1].args[3], result.dmgPath);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });
});

describe("macos-requirements.txt", () => {
  test("pins dmgbuild and every transitive dependency with exact version and sha256 hash", () => {
    const reqPath = fileURLToPath(new URL("./macos-requirements.txt", import.meta.url));
    const lines = readFileSync(reqPath, "utf8")
      .split(/\r?\n/)
      .map((l) => l.trim())
      .filter((l) => l && !l.startsWith("#"));
    const joined = lines.join(" ").replace(/\\\s+/g, " ");
    for (const pkg of ["dmgbuild", "ds_store", "mac_alias"]) {
      const re = new RegExp(`${pkg}==\\d+(?:\\.\\d+)+\\s+--hash=sha256:[0-9a-f]{64}`);
      assert.match(joined, re, `${pkg} must have an exact == version pin and --hash=sha256`);
    }
  });
});
