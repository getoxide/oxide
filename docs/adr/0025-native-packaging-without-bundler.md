# Native packaging without a bundler framework

> Amends [ADR-0024](0024-native-gpui-frontend.md) (its packaging consequence) and [ADR-0021](0021-update-channels-per-platform.md) (the in-app update packages are now built by Oxide's own packaging, not the Tauri bundler).

## Background

ADR-0024 removed Tauri, which built every installer and signed the updater packages. Installs of the last Tauri release (1.0.x) update through the Tauri updater. It expects four things: an `.app` archive with `Oxide.app/` at its root (it drops the first path component), an NSIS installer that understands `/P /UPDATE /R /ARGS`, an AppImage, and minisign signatures made with the update key. `cargo-packager`, the closest replacement, falls short in five ways: it builds no `.rpm`, has no `.deb` maintainer scripts, ignores `/UPDATE` and `/ARGS` (so it duplicates shortcuts), skips the DMG layout on CI, and downloads its AppImage tools without checking them.

## Decision

- One packaging script per platform, driven by the release manifest in the policy module (`RELEASE_MANIFEST` in `tools/ci/policy.mjs`), calls each OS's own tools:
  - macOS: an assembled `.app`, and `dmgbuild` for the disk image;
  - Windows: NSIS, with a template adapted from the one that built the 1.0.x installers (its licence notice is kept);
  - Linux: `nfpm` for the `.deb` and `.rpm`, `appimagetool` for the AppImage.
- Every tool the build downloads is pinned and checked against a committed hash.
- The install identity stays what 1.0.x installed:
  - product name `Oxide`, identifier `dev.oxide.app`, executable `oxide-app` on every OS;
  - Windows: the per-user folder, the uninstall and manufacturer registry keys, and the Start-menu shortcut;
  - Linux: the package name `oxide`, and the desktop-file and icon names.
- The installer flags `/P /UPDATE /R /ARGS /NS /S` are one contract, used both by the 1.0.x updater and by Oxide's own updater.
- Updater packages are signed in Node (`tools/ci/minisign.mjs`) with the existing update key: minisign, prehashed, with a trusted comment holding the timestamp, file, and version. Each build job verifies them against the public key compiled into the app before they leave the job.

## Consequences

- Oxide owns its installer templates and their upgrades.
- Changing the install identity, or the update key, strands every install.
- The pinned packaging tools are bumped by hand, so they are listed under the pinned versions Dependabot can't bump.
