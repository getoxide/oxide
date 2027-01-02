import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import { describe, test } from "node:test";
import { fileURLToPath } from "node:url";

const repoFile = (path) => readFileSync(fileURLToPath(new URL(`../../${path}`, import.meta.url)), "utf8");
const repoExists = (path) => existsSync(fileURLToPath(new URL(`../../${path}`, import.meta.url)));

describe("Windows exe identity", () => {
  test("oxide-app embeds icon and version info (Oxide + release version) on Windows without colliding with gpui-fast manifest", () => {
    const cargoToml = repoFile("crates/oxide-app/Cargo.toml");
    assert.match(cargoToml, /\[build-dependencies\][\s\S]*embed-resource\s*=/);

    assert.ok(repoExists("crates/oxide-app/build.rs"), "crates/oxide-app/build.rs must exist");
    const buildRs = repoFile("crates/oxide-app/build.rs");
    assert.match(buildRs, /CARGO_CFG_TARGET_OS/);
    assert.match(buildRs, /embed_resource::compile/);
    assert.match(buildRs, /\/MANIFEST:NO/);
    assert.doesNotMatch(buildRs, /#\[cfg\(/, "build.rs must not use #[cfg(...)] so platform-layer check passes");

    assert.ok(repoExists("crates/oxide-app/windows/oxide.rc"), "crates/oxide-app/windows/oxide.rc must exist");
    const rc = repoFile("crates/oxide-app/windows/oxide.rc");
    assert.match(rc, /1\s+ICON\s+"[^"]*icon\.ico"/);
    assert.doesNotMatch(rc, /1\s+24\s+/, "gpui-fast already embeds RT_MANIFEST (1 24); a second one causes CVT1100");
    assert.match(rc, /VERSIONINFO/);
    assert.match(rc, /"ProductName",\s*"Oxide"/);
    assert.match(rc, /"FileDescription",\s*"Oxide"/);
    assert.match(rc, /"OriginalFilename",\s*"oxide-app\.exe"/);
    assert.match(rc, /"ProductVersion"/);
    assert.match(rc, /"FileVersion"/);
  });
});

describe("Windows NSIS installer template", () => {
  test("preserves 1.0.x install identity, Tauri licence notice, and /P /UPDATE /R /ARGS /NS /S contract", () => {
    assert.ok(repoExists("crates/oxide-app/windows/installer.nsi"), "crates/oxide-app/windows/installer.nsi must exist");
    const nsi = repoFile("crates/oxide-app/windows/installer.nsi");

    // Licence notice kept per ADR-0025
    assert.match(nsi, /Tauri Programme within The Commons Conservancy/);
    assert.match(nsi, /Apache-2\.0/);
    assert.match(nsi, /MIT/);

    // 1.0.x install identity
    assert.match(nsi, /!define\s+PRODUCTNAME\s+"Oxide"/);
    assert.match(nsi, /!define\s+MAINBINARYNAME\s+"oxide-app\.exe"/);
    assert.match(nsi, /\$LOCALAPPDATA\\\$\{PRODUCTNAME\}|\$LOCALAPPDATA\\Oxide/);
    assert.match(nsi, /Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\\$\{PRODUCTNAME\}/);
    assert.match(nsi, /Software\\\$\{MANUFACTURER\}\\\$\{PRODUCTNAME\}/);
    assert.match(nsi, /\$SMPROGRAMS\\\$\{PRODUCTNAME\}\.lnk/);
    assert.match(nsi, /\$DESKTOP\\\$\{PRODUCTNAME\}\.lnk/);
    assert.match(nsi, /uninstall\.exe/);

    // Flag contract: /P /UPDATE /R /ARGS /NS /S
    for (const flag of ["/P", "/UPDATE", "/R", "/ARGS", "/NS"]) {
      assert.ok(nsi.includes(`"${flag}"`) || nsi.includes(`"${flag}=`), `installer.nsi must handle ${flag}`);
    }
    assert.match(nsi, /IfSilent/);

    // Update mode neither uninstalls nor recreates shortcuts
    assert.match(nsi, /\$UpdateMode\s*==\s*0/);
    // Restart on /R with /ARGS
    assert.match(nsi, /\$RestartAfterUpdate\s*==\s*1/);
    assert.match(nsi, /\$INSTDIR\\\$\{MAINBINARYNAME\}/);
    // Process handling via nsis_tauri_utils with bounded poll loop before forced termination
    assert.match(nsi, /nsis_tauri_utils::FindProcess/);
    assert.match(nsi, /nsis_tauri_utils::KillProcess/);
    assert.match(nsi, /\$\{DoWhile\}\s+\$R0\s*==\s*0/);
    assert.match(nsi, /\$R2\s*>=\s*25/);
    // Bounded retry loop when replacing the executable in case of transient file locks
    assert.match(nsi, /ClearErrors[\s\S]*File\s+"\/oname=\$\{MAINBINARYNAME\}"[\s\S]*\$\{IfNot\}\s+\$\{Errors\}/);
    assert.match(nsi, /\$R2\s*>=\s*20/);
    // Under /P /UPDATE /R a transient lock must set ${Errors} for the retry loop instead of
    // raising a blocking modal: the binary replacement and the uninstaller write stay inside
    // SetOverwrite try ... SetOverwrite on
    assert.match(
      nsi,
      /SetOverwrite\s+try[\s\S]*File\s+"\/oname=\$\{MAINBINARYNAME\}"[\s\S]*WriteUninstaller[\s\S]*SetOverwrite\s+on/,
    );
  });
});

describe("Windows packaging script & workflow", () => {
  test("NSIS and nsis_tauri_utils are pinned with URLs and SHA-256 hashes, and hash verification rejects tampering", async () => {
    assert.ok(repoExists("tools/ci/package-windows.mjs"), "tools/ci/package-windows.mjs must exist");
    const mod = await import("./package-windows.mjs");

    for (const [key, tool] of Object.entries(mod.WINDOWS_PACKAGING_TOOLS)) {
      assert.match(tool.url, /^https:\/\/github\.com\/tauri-apps\//, `${key} URL must be pinned to GitHub release`);
      assert.match(tool.sha256, /^[0-9a-f]{64}$/, `${key} sha256 must be a 64-char hex digest`);
    }
    assert.ok(mod.WINDOWS_PACKAGING_TOOLS.nsis, "nsis must be pinned");
    assert.ok(mod.WINDOWS_PACKAGING_TOOLS.nsisTauriUtils, "nsisTauriUtils must be pinned");

    assert.equal(mod.viVersion("1.0.2"), "1.0.2.0");
    assert.equal(mod.viVersion("1.2.3-rc.1"), "1.2.3.0");

    assert.throws(
      () => mod.verifySha256(Buffer.from("tampered"), "0".repeat(64), "nsis-3.11.zip"),
      /nsis-3\.11\.zip/,
    );
  });

  test("windowsBundleOutPath derives exact bundle paths from RELEASE_MANIFEST", async () => {
    const mod = await import("./package-windows.mjs");
    assert.equal(
      mod.windowsBundleOutPath({ platform: "windows-x64", version: "1.0.2", bundleDir: "target/release/bundle" }).replace(/\\/g, "/"),
      "target/release/bundle/nsis/Oxide_1.0.2_x64-setup.exe",
    );
    assert.equal(
      mod.windowsBundleOutPath({ platform: "windows-aarch64", version: "1.0.2", bundleDir: "target/release/bundle" }).replace(/\\/g, "/"),
      "target/release/bundle/nsis/Oxide_1.0.2_arm64-setup.exe",
    );
  });

  test("build.yml packages Windows NSIS installers and signs updater packages on release", () => {
    const build = repoFile(".github/workflows/build.yml");
    assert.match(build, /package-windows\.mjs/);
    assert.match(build, /sign-updater/);
    assert.match(build, /OXIDE_UPDATE_SIGNING_KEY:\s*\$\{\{\s*secrets\.OXIDE_UPDATE_SIGNING_KEY\s*\}\}/);
  });
});
