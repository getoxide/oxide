# Side-by-side editor groups in the Code half

Status: Accepted. Date: 2026-12-21.

> Amends [ADR-0032](0032-workspace-layout-and-terminal-place.md) (allows up to two side-by-side editor groups inside the Code half).
>
> Amended by [ADR-0040](0040-no-split-button-in-the-code-tab-bar.md) (the tab bar has no split button).

The outer centre remains strictly **Terminal half** | **Code half**. Inside the **Code half**, a user may open up to **two** side-by-side **editor groups**, separated by a draggable horizontal divider with a minimum readable column width per group.

## Background

[ADR-0032](0032-workspace-layout-and-terminal-place.md) kept the outer centre strictly **Terminal half** | **Code half** and rejected arbitrary nested editor splits. Developers frequently compare or edit two files simultaneously while keeping the Terminal visible beside them (for example, a test file beside its implementation, or a schema beside its caller). Allowing a flat pair of editor groups inside the Code half delivers VS Code-style side-by-side editing without turning the window into an unbounded tiling tree.

## Decision

- **At most two groups, flat layout.** The Code half owns 1 or 2 editor groups (`left` and `right`). Arbitrary nested or vertical splits are not permitted.
- **Shared buffer backing.** Each open file path has a single buffer entry in the workbench model. When the same file path is open in both groups, both groups view and edit that shared buffer state so text, dirty indicators, LSP document state, and disk-modification checks stay synchronized without conflicting saves.
- **Independent tab strips and focus.** Each group maintains its own ordered tab list and active tab. Exactly one group is focused at a time and displays a subtle active-group indicator. New files open into the focused group.
- **Splitting, moving, and focusing.** Users can split a tab to the side via the tab-bar split button, the tab context menu (**Split Right**), dragging a tab onto the left or right edge drop zone of the editor area, or `Mod+\`. Keyboard actions switch focus between groups (`FocusNextEditorGroup`, `FocusPreviousEditorGroup`) and move the active tab to the other group (`MoveTabToOtherGroup`). All new shortcuts are scoped to the Code workspace and preserve **Terminal priority** ([ADR-0031](0031-platform-layer-and-cross-platform-parity.md)).
- **Resizable divider and auto-collapse.** A draggable horizontal divider separates the two groups, clamped to a minimum readable column width of 240 px per group; double-clicking the divider resets the split to 50/50. Closing the last tab in either group collapses that group immediately so there is never an empty group.
- **Narrow-width graceful collapse.** When the Code half narrows below two minimum-width columns (480 px), only the active group is shown without closing the hidden group's tabs; widening the Code half restores the side-by-side layout automatically.
- **Same-file `Code | Preview` split.** Dual-mode files may still display same-file **Code | Preview** inside their editor group when the Code half is maximized, without breaking the editor-group layout.

## Considered options

- **Arbitrary recursive split tree.** Rejected: adds layout complexity, nested focus ambiguity, and narrow unreadable columns without matching Oxide's calm Terminal-plus-Code design.
- **Duplicate buffer state per group.** Rejected: causes diverging edits, duplicate LSP `didOpen`/`didChange` streams, and false external-modification conflicts when saving the same file from both sides.

## Consequences

- `WorkbenchModel` owns `groups: Vec<EditorGroup>` (length 1 or 2), `active_group`, `editor_split_ratio`, and narrow-width collapse state, while keeping `tabs: Vec<EditorTab<B>>` as the single buffer store keyed by path.
- `CodeWorkbenchView` renders one group or two groups separated by `resize_handle`, with edge drop zones for tab dragging and group-scoped focus indicators.
