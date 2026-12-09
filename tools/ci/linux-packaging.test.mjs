import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { describe, test } from "node:test";
import { LINUX_PACKAGING_TOOLS, desktopEntry, linuxBundlePlan, nfpmConfig, verifyToolChecksum } from "./linux-packaging.mjs";
import { stagePlan } from "./policy.mjs";

describe("Linux packaging tools", () => {
  test("every downloaded packaging tool is pinned to an exact version and SHA-256", () => {
    for (const tool of ["nfpm", "appimagetool", "appimageRuntime"]) {
      assert.ok(LINUX_PACKAGING_TOOLS[tool]?.version, `${tool} missing pinned version`);
      for (const platform of ["linux-x64", "linux-aarch64"]) {
        const spec = LINUX_PACKAGING_TOOLS[tool].artifacts[platform];
        assert.ok(spec?.url?.startsWith("https://"), `${tool} (${platform}) missing https url`);
        assert.match(spec?.sha256 ?? "", /^[0-9a-f]{64}$/, `${tool} (${platform}) missing 64-hex sha256`);
        assert.ok(!spec.url.includes("/latest/") && !spec.url.includes("/continuous/"), `${tool} (${platform}) uses unpinned tag`);
      }
    }
  });

  test("verifyToolChecksum accepts matching bytes and rejects tampered bytes", () => {
    const payload = Buffer.from("oxide-tool-binary");
    const digest = createHash("sha256").update(payload).digest("hex");
    assert.doesNotThrow(() => verifyToolChecksum("nfpm", payload, digest));
    assert.throws(
      () => verifyToolChecksum("nfpm", Buffer.from("tampered"), digest),
      /nfpm.*checksum/i,
    );
  });
});

describe("Linux desktop entry and nfpm configs", () => {
  test("desktopEntry keeps the 1.0.x launcher identity", () => {
    const desktop = desktopEntry();
    for (const line of [
      "[Desktop Entry]",
      "Name=Oxide",
      "Exec=oxide-app",
      "Icon=oxide-app",
      "StartupWMClass=com.getoxide.oxide",
      "Type=Application",
      "Terminal=false",
      "Categories=Development;",
    ]) {
      assert.ok(desktop.includes(line), `missing ${line}`);
    }
  });

  test("nfpmConfig keeps 1.0.x layout, maintainer scripts, and GPUI runtime dependencies for .deb and .rpm", () => {
    const deb = nfpmConfig({
      format: "deb",
      platform: "linux-x64",
      version: "1.0.2",
      binaryPath: "target/release/oxide-app",
      desktopPath: "target/release/bundle/Oxide.desktop",
    });
    assert.match(deb, /^name: oxide$/m);
    assert.match(deb, /^arch: amd64$/m);
    assert.match(deb, /^version: 1\.0\.2$/m);
    assert.match(deb, /dst: \/usr\/bin\/oxide-app/);
    assert.match(deb, /dst: \/usr\/share\/applications\/Oxide\.desktop/);
    assert.match(deb, /dst: \/usr\/share\/icons\/hicolor\/128x128\/apps\/oxide-app\.png/);
    assert.match(deb, /dst: \/usr\/lib\/Oxide\/licenses\/inter\.txt/);
    assert.match(deb, /dst: \/usr\/lib\/Oxide\/licenses\/jetbrains-mono\.txt/);
    assert.match(deb, /dst: \/usr\/share\/oxide\/repository\/oxide-repository\.gpg/);
    assert.match(deb, /postinstall: .*crates\/oxide-app\/linux\/deb\/postinst/);
    assert.match(deb, /postremove: .*crates\/oxide-app\/linux\/deb\/postrm/);
    for (const dep of ["libxkbcommon0", "libwayland-client0", "libvulkan1", "libfontconfig1", "libdbus-1-3"]) {
      assert.ok(deb.includes(dep), `.deb missing GPUI runtime dep ${dep}`);
    }
    assert.doesNotMatch(deb, /webkit|gtk/i, ".deb must not depend on webkit or GTK");

    const rpm = nfpmConfig({
      format: "rpm",
      platform: "linux-aarch64",
      version: "1.0.2",
      binaryPath: "target/release/oxide-app",
      desktopPath: "target/release/bundle/Oxide.desktop",
    });
    assert.match(rpm, /^name: oxide$/m);
    assert.match(rpm, /^arch: arm64$/m);
    assert.match(rpm, /dst: \/usr\/bin\/oxide-app/);
    assert.match(rpm, /dst: \/usr\/share\/applications\/Oxide\.desktop/);
    assert.match(rpm, /postinstall: .*crates\/oxide-app\/linux\/rpm\/post\.sh/);
    assert.match(rpm, /preremove: .*crates\/oxide-app\/linux\/rpm\/preun\.sh/);
    assert.doesNotMatch(rpm, /oxide-repository\.gpg/);
    for (const dep of ["libxkbcommon", "libwayland-client", "vulkan-loader", "fontconfig", "dbus-libs"]) {
      assert.ok(rpm.includes(dep), `.rpm missing GPUI runtime dep ${dep}`);
    }
    assert.doesNotMatch(rpm, /webkit|gtk/i, ".rpm must not depend on webkit or GTK");
  });

  test("linuxBundlePlan output paths satisfy stagePlan for linux-x64 and linux-aarch64", () => {
    for (const [platform, updaterAsset] of [
      ["linux-x64", "Oxide-x64.AppImage"],
      ["linux-aarch64", "Oxide-arm64.AppImage"],
    ]) {
      const plan = linuxBundlePlan({ platform, version: "1.0.2-rc.1" });
      const staged = stagePlan({
        platform,
        version: "1.0.2-rc.1",
        bundleFiles: [plan.appimagePath, `${plan.appimagePath}.sig`, plan.debPath, plan.rpmPath],
      });
      assert.equal(staged.updaterPackage.name, updaterAsset);
      assert.equal(staged.copies.length, 4);
    }
  });
});
