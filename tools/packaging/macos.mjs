import { execFileSync } from "node:child_process";
import { chmodSync, copyFileSync, mkdirSync, mkdtempSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { APP_IDENTITY, RELEASE_MANIFEST } from "../ci/policy.mjs";

const REPO_ROOT = fileURLToPath(new URL("../../", import.meta.url));
const defaultRun = (cmd, args) => execFileSync(cmd, args, { stdio: "inherit" });

function escapeXml(value) {
  return String(value)
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;")
    .replaceAll("'", "&apos;");
}

/**
 * Renders `Contents/Info.plist` for the macOS `.app` bundle using the frozen 1.0.x identity.
 */
export function macosInfoPlist({
  version,
  name = APP_IDENTITY.name,
  identifier = APP_IDENTITY.identifier,
  executable = APP_IDENTITY.executable,
  minMacos = APP_IDENTITY.minMacos,
  iconFile = "icon.icns",
}) {
  if (!version) throw new Error("version is required for Info.plist");
  return `<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key>
  <string>en</string>
  <key>CFBundleDisplayName</key>
  <string>${escapeXml(name)}</string>
  <key>CFBundleExecutable</key>
  <string>${escapeXml(executable)}</string>
  <key>CFBundleIconFile</key>
  <string>${escapeXml(iconFile)}</string>
  <key>CFBundleIdentifier</key>
  <string>${escapeXml(identifier)}</string>
  <key>CFBundleInfoDictionaryVersion</key>
  <string>6.0</string>
  <key>CFBundleName</key>
  <string>${escapeXml(name)}</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>CFBundleShortVersionString</key>
  <string>${escapeXml(version)}</string>
  <key>CFBundleVersion</key>
  <string>${escapeXml(version)}</string>
  <key>LSMinimumSystemVersion</key>
  <string>${escapeXml(minMacos)}</string>
  <key>NSHighResolutionCapable</key>
  <true/>
</dict>
</plist>
`;
}

/**
 * Assembles `Oxide.app` from the compiled binary, icon, Info.plist, and bundled licences,
 * then signs it (ad-hoc `-` by default per ADR-0013, or Developer ID with hardened runtime).
 */
export function assembleMacosApp({
  binaryPath,
  outAppDir,
  version,
  iconPath = join(REPO_ROOT, "crates/oxide-app/icons/icon.icns"),
  licensePath = join(REPO_ROOT, "LICENSE"),
  licensesDir = join(REPO_ROOT, "docs/licenses"),
  signIdentity = "-",
  run = defaultRun,
}) {
  rmSync(outAppDir, { recursive: true, force: true });
  const contentsDir = join(outAppDir, "Contents");
  const macosDir = join(contentsDir, "MacOS");
  const resourcesDir = join(contentsDir, "Resources");
  const bundledLicensesDir = join(resourcesDir, "licenses");

  mkdirSync(macosDir, { recursive: true });
  mkdirSync(bundledLicensesDir, { recursive: true });

  const destBinary = join(macosDir, APP_IDENTITY.executable);
  copyFileSync(binaryPath, destBinary);
  chmodSync(destBinary, 0o755);

  writeFileSync(join(contentsDir, "Info.plist"), macosInfoPlist({ version }), "utf8");
  copyFileSync(iconPath, join(resourcesDir, "icon.icns"));
  copyFileSync(licensePath, join(resourcesDir, "LICENSE"));
  for (const entry of readdirSync(licensesDir, { withFileTypes: true })) {
    if (entry.isFile()) {
      copyFileSync(join(licensesDir, entry.name), join(bundledLicensesDir, entry.name));
    }
  }

  const signArgs = signIdentity === "-"
    ? ["--force", "--deep", "--sign", "-", outAppDir]
    : ["--force", "--deep", "--options", "runtime", "--sign", signIdentity, outAppDir];
  run("codesign", signArgs);
}

const pyString = (value) => `'${String(value).replaceAll("\\", "\\\\").replaceAll("'", "\\'")}'`;

/**
 * Generates a `dmgbuild` settings file matching `crates/oxide-app/dmg/README.md`.
 */
export function dmgbuildSettings({
  appPath,
  backgroundPath = join(REPO_ROOT, "crates/oxide-app/dmg/background.tiff"),
  iconPath = join(REPO_ROOT, "crates/oxide-app/icons/icon.icns"),
}) {
  return [
    "format = 'UDZO'",
    "size = None",
    `files = [${pyString(appPath)}]`,
    "symlinks = {'Applications': '/Applications'}",
    `icon = ${pyString(iconPath)}`,
    `background = ${pyString(backgroundPath)}`,
    "window_rect = ((100, 100), (660, 400))",
    "icon_size = 128",
    `icon_locations = {${pyString(`${APP_IDENTITY.name}.app`)}: (180, 165), 'Applications': (480, 165)}`,
    "show_status_bar = False",
    "show_tab_view = False",
    "show_toolbar = False",
    "show_pathbar = False",
    "show_sidebar = False",
    "",
  ].join("\n");
}

/**
 * Packages the macOS `.app` archive (`Oxide.app.tar.gz`) and disk image (`Oxide_*.dmg`)
 * at the exact paths declared by `RELEASE_MANIFEST`.
 */
export function packageMacos({
  version,
  binaryPath,
  bundleDir,
  dmgbuildBin = "dmgbuild",
  signIdentity = process.env.APPLE_SIGNING_IDENTITY || "-",
  run = defaultRun,
}) {
  const manifest = RELEASE_MANIFEST.find((entry) => entry.platform === "macos-aarch64");
  const dmgDeliverable = manifest.deliverables.find((d) => d.kind === "dmg");
  const tarDeliverable = manifest.deliverables.find((d) => d.kind === "app-archive");

  const dmgPath = resolve(bundleDir, dmgDeliverable.bundlePath(version));
  const tarPath = resolve(bundleDir, tarDeliverable.bundlePath(version));
  mkdirSync(dirname(dmgPath), { recursive: true });
  mkdirSync(dirname(tarPath), { recursive: true });

  const workDir = mkdtempSync(join(tmpdir(), "oxide-macos-bundle-"));
  try {
    const appDirName = `${APP_IDENTITY.name}.app`;
    const appDir = join(workDir, appDirName);
    assembleMacosApp({
      binaryPath: resolve(binaryPath),
      outAppDir: appDir,
      version,
      signIdentity,
      run,
    });

    rmSync(tarPath, { force: true });
    run("tar", ["-czf", tarPath, "-C", workDir, appDirName]);

    const settingsPath = join(workDir, "dmgbuild-settings.py");
    writeFileSync(settingsPath, dmgbuildSettings({ appPath: appDir }), "utf8");
    rmSync(dmgPath, { force: true });
    run(dmgbuildBin, ["-s", settingsPath, APP_IDENTITY.name, dmgPath]);

    return { dmgPath, tarPath };
  } finally {
    rmSync(workDir, { recursive: true, force: true });
  }
}

function parseArgs(argv) {
  const opts = {};
  for (let i = 0; i < argv.length; i += 2) {
    const key = argv[i]?.replace(/^--/, "");
    const value = argv[i + 1];
    if (!key || value === undefined) throw new Error(`Invalid arguments: ${argv.join(" ")}`);
    opts[key] = value;
  }
  return opts;
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  const args = parseArgs(process.argv.slice(2));
  const { dmgPath, tarPath } = packageMacos({
    version: args.version,
    binaryPath: args.binary,
    bundleDir: args["bundle-dir"],
    dmgbuildBin: args.dmgbuild || "dmgbuild",
  });
  console.log(`Packaged ${dmgPath} and ${tarPath}`);
}
