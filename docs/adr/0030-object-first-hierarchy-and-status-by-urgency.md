# Object-first hierarchy and status by urgency

Status: Accepted. Date: 2026-12-10.

> Amends [ADR-0020](0020-files-in-the-sidebar-and-a-split-centre.md) (opening a file splits the centre 40/60 in favour of code, not 50/50).
> Amends [ADR-0026](0026-files-follow-the-terminal-in-a-split-sidebar.md) (until the divider is dragged, the Terminals view takes the height its rows need, up to 60%, and a double click restores that).

## Context

A UX audit of the running app (#770) found the same pattern on almost every screen: something secondary (a full-width button, a status card, navigation chrome) outweighs the object the user came for (the title, the command, the code, the discussion). Screens also invented their own spacing, type sizes, radii and button heights, so no two screens shared a rhythm.

## Decision

Every screen follows seven rules, checked in the running app:

1. **The object before the frame.** Object views share one header: a quiet navigation row, the object's title as an 18 px semibold heading that wraps, one status/meta row.
2. **Status weighs as much as its urgency.** "All fine" is one line; colour and expanded rows only for what needs action; finished objects (merged, closed) show no readiness.
3. **Content before metadata.** Properties are compact rows; body and conversation follow the header.
4. **Space goes to the Terminal.** The right panel and chrome give way before the Terminal half does: the right panel opens at about 400 px, and below a 1200 px window the sidebar and the right panel are not shown together (the one opened last wins). Opening a file splits Terminal and Code 40/60. With no Terminal open, the centre offers Home and the known Projects, and is the window's only empty message.
5. **One primary button per region**, at natural width, for the region's commit (Merge, Comment, Create, Save). Close and New … are not primary.
6. **Lists as lists.** Compact rows with fixed columns; status is written, not only coloured.
7. **One structure for similar objects.** Issue and pull request detail and their New forms share a skeleton; the Terminal half and Code half share a header line.

Spacing uses 2/4/8/12/16/24/32 px, text 12/14/16/18/20 px, radii 4/6/8 px (plus fully round), toolbar buttons 24 px (20 px only in dense Code workspace bars). The values are named tokens in `crates/oxide-app/src/theme/scale.rs`, given in rem so they follow the UI font size (the pixel values hold at the default size). A fast check, `tools/checks/ui-scale.mjs`, keeps new code on the scale against a baseline (`tools/checks/ui-scale-baseline.json`) that only shrinks: each slice that recomposes a screen removes that screen from the baseline.

## Consequences

New UI is reviewed against these rules alongside the GPUI Kit Design Guides. Values off the scale need a reason. The check reads literal lengths only (`px(..)`, `rems(..)` and GPUI shorthands such as `.gap_1p5()`); a length computed at run time is left to review.
