# Disk image window

`background.tiff` is the window background of `Oxide.dmg`: 660 × 400 pt, with a 2x image for Retina screens. The app icon sits at (180, 194) and Applications at (480, 194), both at Finder's 128 pt icon size with 13 pt labels (`dmgbuildSettings` in `tools/packaging/macos.mjs`), and the arrow between them is drawn at those positions. It is dark only at the top, where terminal cells dither into the light plate: Finder draws the icon labels in black over a background picture, in Dark Mode too, so the area under the icons stays light. The text stays above y = 340, where Finder's path bar starts when shown.

`background.svg` is its source. After changing it, render both sizes with [resvg](https://github.com/linebender/resvg), which reads the bundled JetBrains Mono, and join them. From this folder:

```sh
resvg --use-fonts-dir ../../oxide-ui/assets/fonts background.svg background.png
resvg --use-fonts-dir ../../oxide-ui/assets/fonts -z 2 background.svg background@2x.png
tiffutil -cathidpicheck background.png background@2x.png -out background.tiff
```

When creating a `.dmg` with a Finder AppleScript layout step on a runner (`CI=true`), the terminal or runner needs permission to control Finder (System Settings > Privacy & Security > Automation).
