# No split button in the Code tab bar

Status: Accepted. Date: 2026-12-22.

> Amends [ADR-0039](0039-side-by-side-editor-groups.md) (the tab bar no longer has a button that splits the editor).

The tab bar of the **Code half** has no button for opening a second **editor group**. A tab is split to the side with `Mod+\`, with **Split Right** in the tab's context menu, or by dragging the tab onto the left or right edge of the editor area.

## Background

[ADR-0039](0039-side-by-side-editor-groups.md) listed a tab-bar split button among the ways to split. It sat beside the **Code | Preview | Split** switch, where two controls named "split" did different things: the switch shows one file's code and preview side by side, the button opened a second editor group. The button's icon was also never bundled, so it drew as an empty gap.

## Decision

- The split button is removed from the main tab bar and from each editor group's tab bar.
- The shortcut, the context menu item and the drag to an edge stay as ADR-0039 describes them, and so does everything else in it.

## Considered options

- **Bundle the missing icon and keep the button.** Rejected: the two "split" controls would still sit side by side.
- **Rename the switch's Split mode.** Rejected: the two controls would still sit side by side, and opening a second group already has three other ways in.

## Consequences

- Splitting the editor is found through the tab's context menu or the shortcut list, not from the tab bar.
