# Disk image window

`background.tiff` is the window background of `Oxide.dmg`: 660 × 400 pt, with a 2x image for Retina screens. The app icon sits at (180, 165) and Applications at (480, 165), both at Finder's 128 pt icon size, and the arrow between them is drawn at those positions. It is light because Finder draws the icon labels in black over a background picture, in Dark Mode too, and its text stays above y = 340, where Finder's path bar starts when shown.

`background.svg` is its source. After changing it, render both sizes (any browser at 1x and 2x, 660 × 400) and join them:

```sh
tiffutil -cathidpicheck background.png background@2x.png -out background.tiff
```

When creating a `.dmg` with a Finder AppleScript layout step on a runner (`CI=true`), the terminal or runner needs permission to control Finder (System Settings > Privacy & Security > Automation).
