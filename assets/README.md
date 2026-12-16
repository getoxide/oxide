# Assets

What the app and its tests read. The full brand kit (marks, logos, favicon, avatar, social preview) lives outside this repository.

## Icons

`icons/oxide-app-icon.svg` is the master of the app icon: a full-bleed square with no rounded corners and no margin, with `plate` and `glyph` layers. The OS applies its own mask on macOS and shows it as is on Windows and Linux, so never round it here.

`icons/oxide-app-icon-dev.svg` is the same icon with an amber hazard band along the bottom edge, for development builds (`Oxide Dev`). It never ships in a release.

`crates/oxide-app/icons/` holds the pre-rendered release icon sizes (`32x32.png`, `64x64.png`, `128x128.png`, `128x128@2x.png`, `icon.icns`, `icon.ico`, `icon.png`). `crates/oxide-app/src/assets.rs` embeds `crates/oxide-app/icons-dev/128x128@2x.png` for the macOS dev Dock icon.

## File icons

`crates/oxide-app/assets/file-icons/material-icons.json.gz` is the [Material Icon Theme](https://github.com/material-extensions/vscode-material-icon-theme) (MIT, licence in `docs/licenses/material-icon-theme.txt`) for the Files view: its file name, extension and folder mappings (dark and light) and the SVG of every icon they use, in one gzipped JSON. `crates/oxide-app/src/editor/file_icons.rs` resolves names like VS Code and serves the SVGs as `file-icons/<icon>.svg`. To update it, unpack the npm package and run `node tools/vendor-file-icons.mjs <package dir>`.

## README

`readme/oxide.png` is the screenshot at the top of the repository README: a copy of the website's hero capture (`assets/captures/hero.png` in getoxide/website). Replace both together.

## Palette

The Titanium palette, dark and light. The app's theme tokens in `crates/oxide-app/src/theme/mod.rs` and the editor and terminal themes mirror these files.

| File | Contents |
| --- | --- |
| `palette/oxide-tokens.json` | Source of truth: every colour and the typography. |
| `palette/oxide-titanium-theme.json` | The palette as a Zed-style JSON theme pack: the editor, terminal and syntax colours. |
