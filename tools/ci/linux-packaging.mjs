// Pure configuration and verification helpers for Linux native packaging (AppImage, .deb, .rpm).
import { createHash } from "node:crypto";

/**
 * Pinned Linux packaging tools downloaded on CI runners and verified by SHA-256 (ADR-0025).
 * Bump by hand and update `docs/devops.md` when changing versions.
 */
export const LINUX_PACKAGING_TOOLS = {
  nfpm: {
    version: "2.49.0",
    artifacts: {
      "linux-x64": {
        url: "https://github.com/goreleaser/nfpm/releases/download/v2.49.0/nfpm_2.49.0_Linux_x86_64.tar.gz",
        sha256: "2afaa5ffb5e3493402e31e7c67a5a1fb42133e3f66fc315ca0051934125561c7",
      },
      "linux-aarch64": {
        url: "https://github.com/goreleaser/nfpm/releases/download/v2.49.0/nfpm_2.49.0_Linux_arm64.tar.gz",
        sha256: "d4eee71839e92c68cbd3b101640bad32d2856fc551acae0635be9118e48c9d9c",
      },
    },
  },
  appimagetool: {
    version: "1.9.1",
    artifacts: {
      "linux-x64": {
        url: "https://github.com/AppImage/appimagetool/releases/download/1.9.1/appimagetool-x86_64.AppImage",
        sha256: "ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0",
      },
      "linux-aarch64": {
        url: "https://github.com/AppImage/appimagetool/releases/download/1.9.1/appimagetool-aarch64.AppImage",
        sha256: "f0837e7448a0c1e4e650a93bb3e85802546e60654ef287576f46c71c126a9158",
      },
    },
  },
  appimageRuntime: {
    version: "20251108",
    artifacts: {
      "linux-x64": {
        url: "https://github.com/AppImage/type2-runtime/releases/download/20251108/runtime-x86_64",
        sha256: "2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d",
      },
      "linux-aarch64": {
        url: "https://github.com/AppImage/type2-runtime/releases/download/20251108/runtime-aarch64",
        sha256: "00cbdfcf917cc6c0ff6d3347d59e0ca1f7f45a6df1a428a0d6d8a78664d87444",
      },
    },
  },
};

/** Verifies downloaded tool bytes against a committed SHA-256 hex digest. */
export function verifyToolChecksum(toolName, bytes, expectedSha256) {
  const actual = createHash("sha256").update(bytes).digest("hex");
  if (actual !== expectedSha256.toLowerCase()) {
    throw new Error(`${toolName} checksum mismatch: expected ${expectedSha256}, got ${actual}.`);
  }
}

const ARCH_BY_PLATFORM = {
  "linux-x64": { deb: "amd64", rpm: "x86_64", appimage: "x86_64" },
  "linux-aarch64": { deb: "arm64", rpm: "aarch64", appimage: "aarch64" },
};

export const ICON_FILES = [
  { src: "crates/oxide-app/icons/32x32.png", size: "32x32" },
  { src: "crates/oxide-app/icons/64x64.png", size: "64x64" },
  { src: "crates/oxide-app/icons/128x128.png", size: "128x128" },
  { src: "crates/oxide-app/icons/128x128@2x.png", size: "256x256" },
  { src: "crates/oxide-app/icons/icon.png", size: "512x512" },
];

export const LICENSE_FILES = [
  { src: "docs/licenses/inter.txt", name: "inter.txt" },
  { src: "docs/licenses/jetbrains-mono.txt", name: "jetbrains-mono.txt" },
];

const PACKAGE_DEPENDS = {
  deb: [
    "libxkbcommon0",
    "libxkbcommon-x11-0",
    "libwayland-client0",
    "libxcb1",
    "libx11-6",
    "libvulkan1",
    "libfontconfig1",
    "libdbus-1-3",
    "libasound2",
  ],
  rpm: [
    "libxkbcommon",
    "libxkbcommon-x11",
    "wayland-libs",
    "libxcb",
    "libX11",
    "vulkan-loader",
    "fontconfig",
    "dbus-libs",
    "alsa-lib",
  ],
};

/** Returns the XDG desktop entry for Oxide, matching the 1.0.x launcher identity. */
export function desktopEntry() {
  return [
    "[Desktop Entry]",
    "Categories=Development;",
    "Comment=A terminal app that knows your GitHub Projects",
    "Exec=oxide-app",
    "Icon=oxide-app",
    "Name=Oxide",
    "StartupWMClass=oxide-app",
    "Terminal=false",
    "Type=Application",
    "",
  ].join("\n");
}

/**
 * Generates an nfpm YAML configuration for `.deb` or `.rpm`, keeping the 1.0.x layout,
 * maintainer scripts, and GPUI runtime library dependencies.
 */
export function nfpmConfig({ format, platform, version, binaryPath, desktopPath, repoRoot = "." }) {
  const archInfo = ARCH_BY_PLATFORM[platform];
  if (!archInfo) throw new Error(`Unsupported Linux platform "${platform}".`);
  if (format !== "deb" && format !== "rpm") throw new Error(`Unsupported nfpm format "${format}".`);

  const joinRoot = (rel) => (repoRoot === "." ? rel : `${repoRoot.replace(/\/$/, "")}/${rel}`);
  const contents = [
    { src: binaryPath, dst: "/usr/bin/oxide-app", mode: "0755" },
    { src: desktopPath, dst: "/usr/share/applications/Oxide.desktop", mode: "0644" },
    ...ICON_FILES.map(({ src, size }) => ({
      src: joinRoot(src),
      dst: `/usr/share/icons/hicolor/${size}/apps/oxide-app.png`,
      mode: "0644",
    })),
    ...LICENSE_FILES.map(({ src, name }) => ({
      src: joinRoot(src),
      dst: `/usr/lib/Oxide/licenses/${name}`,
      mode: "0644",
    })),
  ];

  if (format === "deb") {
    contents.push({
      src: joinRoot("crates/oxide-app/linux/repository/oxide-repository.gpg"),
      dst: "/usr/share/oxide/repository/oxide-repository.gpg",
      mode: "0644",
    });
  }

  const scripts = format === "deb"
    ? [
        `  postinstall: ${joinRoot("crates/oxide-app/linux/deb/postinst")}`,
        `  postremove: ${joinRoot("crates/oxide-app/linux/deb/postrm")}`,
      ]
    : [
        `  postinstall: ${joinRoot("crates/oxide-app/linux/rpm/post.sh")}`,
        `  preremove: ${joinRoot("crates/oxide-app/linux/rpm/preun.sh")}`,
      ];

  const lines = [
    "name: oxide",
    `arch: ${archInfo.deb}`,
    "platform: linux",
    `version: ${version}`,
    "section: devel",
    "priority: optional",
    "maintainer: Oxide <hello@getoxide.dev>",
    "vendor: Oxide",
    "homepage: https://getoxide.dev",
    "license: MIT",
    "description: |",
    "  A terminal app that knows your GitHub Projects",
    "  Oxide opens your Projects and as many clean terminals as you like in their folders, with each Project's GitHub Issues, pull requests and files at hand.",
    "depends:",
    ...PACKAGE_DEPENDS[format].map((dep) => `  - ${dep}`),
    "contents:",
    ...contents.flatMap(({ src, dst, mode }) => [
      `  - src: ${src}`,
      `    dst: ${dst}`,
      "    file_info:",
      `      mode: ${mode}`,
    ]),
    "scripts:",
    ...scripts,
    "",
  ];

  return lines.join("\n");
}

/** Returns the relative bundle paths and architecture names for a Linux platform and version. */
export function linuxBundlePlan({ platform, version }) {
  const archInfo = ARCH_BY_PLATFORM[platform];
  if (!archInfo) throw new Error(`Unsupported Linux platform "${platform}".`);
  const rpmVersion = String(version).replace(/-/g, "~");
  return {
    debArch: archInfo.deb,
    rpmArch: archInfo.rpm,
    appimageArch: archInfo.appimage,
    appimagePath: `appimage/Oxide_${version}_${archInfo.deb}.AppImage`,
    debPath: `deb/Oxide_${version}_${archInfo.deb}.deb`,
    rpmPath: `rpm/Oxide-${rpmVersion}-1.${archInfo.rpm}.rpm`,
  };
}
