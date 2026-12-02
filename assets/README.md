# Assets

What the app and its tests read. The full brand kit (marks, logos, favicon, avatar, social preview) lives outside this repository.

## Icons

`icons/oxide-app-icon.svg` is the master of the app icon: a full-bleed square with no rounded corners and no margin, with `plate` and `glyph` layers. The OS applies its own mask on macOS and shows it as is on Windows and Linux, so never round it here.

`icons/oxide-app-icon-dev.svg` is the same icon with an amber hazard band along the bottom edge, for development builds (`Oxide Dev`). It never ships in a release.

`crates/oxide-app/icons/` and `crates/oxide-app/icons-dev/` hold the pre-rendered icon sizes (`32x32.png`, `64x64.png`, `128x128.png`, `128x128@2x.png`, `icon.icns`, `icon.ico`, `icon.png`). `crates/oxide-app/src/assets.rs` embeds the SVGs (from `crates/oxide-app/assets/icons/`) and `crates/oxide-app/icons-dev/128x128@2x.png` (for the macOS dev Dock icon).

## Palette

The Titanium palette, dark and light. The app's theme tokens in `crates/oxide-app/src/theme/mod.rs` and the editor and terminal themes mirror these files.

| File | Contents |
| --- | --- |
| `palette/oxide-tokens.json` | Source of truth: every colour and the typography. |
| `palette/oxide-titanium-theme.json` | The palette as a Zed-style JSON theme pack: the editor, terminal and syntax colours. |
