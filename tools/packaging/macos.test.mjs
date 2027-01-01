import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdtempSync, mkdirSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, test } from "node:test";
import { fileURLToPath } from "node:url";
import { assembleMacosApp, dmgbuildSettings, macosInfoPlist, notaryOptionsFromEnv, packageMacos } from "./macos.mjs";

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

describe("assembleMacosApp with a Developer ID", () => {
  test("signs with the hardened runtime and a secure timestamp, without --deep", () => {
    const dir = mkdtempSync(join(tmpdir(), "oxide-macos-devid-"));
    try {
      const binaryPath = join(dir, "oxide-app");
      writeFileSync(binaryPath, "fake-mach-o");
      const outAppDir = join(dir, "Oxide.app");
      const calls = [];

      assembleMacosApp({
        binaryPath,
        outAppDir,
        version: "1.0.2",
        signIdentity: "Developer ID Application: Example (TEAMID1234)",
        run: (cmd, args) => calls.push({ cmd, args }),
      });

      assert.deepEqual(calls, [
        {
          cmd: "codesign",
          args: [
            "--force",
            "--options",
            "runtime",
            "--timestamp",
            "--sign",
            "Developer ID Application: Example (TEAMID1234)",
            outAppDir,
          ],
        },
      ]);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });
});

describe("notaryOptionsFromEnv", () => {
  test("needs the key file, the key id and the issuer, and is null without any of them", () => {
    const env = { APPLE_API_KEY_PATH: "/tmp/AuthKey_ABC.p8", APPLE_API_KEY: "ABC", APPLE_API_ISSUER: "issuer-id" };
    assert.deepEqual(notaryOptionsFromEnv(env), { keyPath: "/tmp/AuthKey_ABC.p8", keyId: "ABC", issuer: "issuer-id" });
    for (const missing of Object.keys(env)) {
      const partial = { ...env };
      delete partial[missing];
      assert.equal(notaryOptionsFromEnv(partial), null, `without ${missing}`);
    }
    assert.equal(notaryOptionsFromEnv({}), null);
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
    assert.match(py, /text_size\s*=\s*13/);
    assert.match(py, /'Oxide\.app':\s*\(180,\s*194\)/);
    assert.match(py, /'Applications':\s*\(480,\s*194\)/);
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
      const tarCalls = [];

      const run = (cmd, args, env) => {
        if (cmd === "tar") {
          tarCalls.push({ args, env });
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

      assert.equal(tarCalls.length, 1);
      assert.equal(
        tarCalls[0].env?.COPYFILE_DISABLE,
        "1",
        "tar must run with COPYFILE_DISABLE=1 so AppleDouble ._* files stay out of the update archive",
      );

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

describe("packageMacos with a Developer ID", () => {
  const identity = "Developer ID Application: Example (TEAMID1234)";
  const notary = { keyPath: "/tmp/AuthKey_ABC.p8", keyId: "ABC", issuer: "issuer-id" };

  function packageWith(options) {
    const dir = mkdtempSync(join(tmpdir(), "oxide-macos-notary-"));
    try {
      const binaryPath = join(dir, "oxide-app");
      writeFileSync(binaryPath, "fake-mach-o");
      const calls = [];
      const run = (cmd, args) => {
        if (cmd === "tar") execFileSync(cmd, args);
        else calls.push({ cmd, args });
      };
      const result = packageMacos({
        version: "1.0.2",
        binaryPath,
        bundleDir: join(dir, "bundle"),
        dmgbuildBin: "dmgbuild",
        signIdentity: identity,
        run,
        ...options,
      });
      return { calls, result };
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  }

  test("notarizes and staples the app before the archive and disk image, then the disk image", () => {
    const { calls, result } = packageWith({ notary });
    assert.deepEqual(
      calls.map(({ cmd, args }) => [cmd, ...(cmd === "xcrun" ? args.slice(0, 2) : [])].join(" ")),
      [
        "codesign",
        "codesign",
        "ditto",
        "xcrun notarytool submit",
        "xcrun stapler staple",
        "spctl",
        "dmgbuild",
        "codesign",
        "xcrun notarytool submit",
        "xcrun stapler staple",
        "spctl",
      ],
    );

    const submit = calls[3].args;
    assert.ok(submit[2].endsWith("Oxide-notarize.zip"), "the app goes up as a zip");
    assert.deepEqual(submit.slice(3), ["--key", notary.keyPath, "--key-id", "ABC", "--issuer", "issuer-id", "--wait"]);
    assert.deepEqual(calls[7].args, ["--force", "--timestamp", "--sign", identity, result.dmgPath]);
    assert.equal(calls[8].args[2], result.dmgPath);
    assert.deepEqual(calls[9].args, ["stapler", "staple", result.dmgPath]);
  });

  test("signs without notarizing when the API key is missing", () => {
    const { calls } = packageWith({ notary: null });
    assert.deepEqual(
      calls.map((call) => call.cmd),
      ["codesign", "codesign", "dmgbuild", "codesign"],
    );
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
