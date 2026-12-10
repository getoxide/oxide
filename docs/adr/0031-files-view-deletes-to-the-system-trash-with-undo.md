# The Files view deletes to the system Trash, with Undo

Status: Accepted. Date: 2026-12-10.

## Context

Delete in the Files view removed files permanently on the first click (#770, UX-002).

## Decision

Delete moves the item to the operating system's Trash (Recycle Bin on Windows) at once, through a platform contract (`oxide_platform::fs::move_to_trash` and `restore_from_trash`), and shows a notification with Undo. Undo moves the item back from the location the OS reports for the trashed item, and refuses, leaving both in place, when something now sits at the original path. If an OS cannot report or restore that location, Undo on that OS is not offered and the item stays recoverable from the system Trash. Oxide never deletes permanently from the Files view; a failure to trash is reported and leaves the item where it was. The one exception is the user's own choice on Windows: for an item the Recycle Bin cannot take (a network share, an item too large for it), the system asks before it deletes permanently (`FOF_WANTNUKEWARNING`), and declining leaves the item in place. Without that flag Windows would delete such an item silently.

Per OS:

- **macOS**: `NSFileManager trashItemAtURL:resultingItemURL:error:` (Finder's own call) reports where the item went. Undo is offered.
- **Linux**: the freedesktop.org Trash specification 1.0, as plain file operations: the home Trash when the item is on its volume, else `$topdir/.Trash-$uid`. The item moves to `files/` beside a `.trashinfo` record, which Undo removes. Undo is offered.
- **Windows**: `SHFileOperationW` with `FOF_ALLOWUNDO` recycles but does not report where the recycled item went. Undo is not offered; the item is restored from the Recycle Bin.

## Consequences

A platform contract with an implementation per OS (ADR-0019, ADR-0022). Trash and restore are tested on temporary folders on macOS and Linux against the real Trash; Windows is checked by `node tools/check.mjs windows` and in the running app. Offering Undo on Windows would need the Shell's Recycle Bin folder enumeration to find the recycled item, a possible later change.
