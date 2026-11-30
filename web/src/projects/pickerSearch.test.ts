import { describe, expect, it } from "vitest";
import { matchActions, moveHighlight, pickerRows, type PickerRow } from "./pickerSearch";

const project = (id: number, name: string, extra: object = {}) => ({
  id,
  name,
  path: `/code/${name}`,
  hidden: false,
  lastUsed: null as string | null,
  missing: false,
  ...extra,
});

/** Each row as the picker names it: `~` for Home, else the Project's id. */
const ids = (rows: PickerRow[]) => rows.map((row) => (row.kind === "home" ? "~" : row.project.id));

describe("pickerRows", () => {
  const projects = [
    project(1, "zeta", { lastUsed: "2026-11-01T10:00:00.000Z" }),
    project(2, "beta"),
    project(3, "Alpha"),
    project(4, "omega", { lastUsed: "2026-11-20T10:00:00.000Z" }),
    project(5, "old", { hidden: true, lastUsed: "2026-11-29T10:00:00.000Z" }),
    project(6, "gone", { missing: true }),
  ];

  it("lists Home, then used Projects newest first, then never-used Projects alphabetically", () => {
    expect(ids(pickerRows(projects, ""))).toEqual(["~", 4, 1, 3, 2]);
  });
  it("lists only Home when no Project is known", () => {
    expect(ids(pickerRows([], ""))).toEqual(["~"]);
  });
  it("never offers hidden or missing Projects", () => {
    expect(ids(pickerRows(projects, "old"))).toEqual([]);
    expect(ids(pickerRows(projects, "gone"))).toEqual([]);
  });
  it("filters by name case-insensitively, best match first, then by last use", () => {
    expect(ids(pickerRows(projects, "ETA"))).toEqual([1, 2]);
    expect(ids(pickerRows([project(1, "my-ox"), project(2, "ox")], "ox"))).toEqual([2, 1]);
    expect(ids(pickerRows([project(1, "ox-a"), project(2, "ox-b", { lastUsed: "2026-01-01T00:00:00.000Z" })], "ox"))).toEqual([2, 1]);
  });
  it("matches letters in order, and falls back to the path", () => {
    expect(ids(pickerRows([project(1, "oxide"), project(2, "oxygen-docs")], "oxd"))).toEqual([1, 2]);
    expect(ids(pickerRows([project(1, "oxide", { path: "/work/acme/oxide" })], "acme"))).toEqual([1]);
  });
  it("keeps Home when the query matches it", () => {
    expect(ids(pickerRows(projects, "hom"))).toEqual(["~"]);
    expect(ids(pickerRows(projects, "~"))).toEqual(["~"]);
  });
});

describe("matchActions", () => {
  it("offers every action for an empty query", () => {
    expect(matchActions("").map((a) => a.id)).toEqual([
      "add-folder",
      "new-project",
      "clone-url",
      "clone-github",
    ]);
  });
  it("filters by label", () => {
    expect(matchActions("github").map((a) => a.id)).toEqual(["clone-github"]);
    expect(matchActions("zzz")).toEqual([]);
  });
});

describe("moveHighlight", () => {
  it("wraps around in both directions", () => {
    expect(moveHighlight(0, 3, 1)).toBe(1);
    expect(moveHighlight(2, 3, 1)).toBe(0);
    expect(moveHighlight(0, 3, -1)).toBe(2);
  });
  it("stays at 0 when there is nothing to highlight", () => {
    expect(moveHighlight(0, 0, 1)).toBe(0);
  });
});
