import { expect, it } from "vitest";
import type { Project } from "../bindings";
import { sidebarEntries, type SidebarEntry } from "./sidebarEntries";
import { emptyTerminals, openTerminal, setPlace, type TerminalTab } from "./terminalTabs";

const project = (id: number, name: string): Project => ({ id, name, path: `/${name}`, hidden: false, missing: false });
const alpha = project(1, "alpha");
const beta = project(2, "beta");
const projects = [alpha, beta];

/** Terminals opened in this order, each in the Project given (`null`: none). */
const terminals = (...places: (number | null)[]): TerminalTab[] =>
  places.reduce((state, projectId) => openTerminal(state, projectId), emptyTerminals).tabs;

/** Each entry as a short string: `alpha[1,3]` a group, `alpha:1` a single row, `~:2` a projectless row. */
const shape = (entries: SidebarEntry[]) => entries.map((entry) =>
  entry.kind === "group"
    ? `${entry.project.name}[${entry.tabs.map((tab) => tab.id).join(",")}]`
    : `${entry.project?.name ?? "~"}:${entry.tab.id}`);

it("shows a Project's only Terminal as one row carrying the Project", () => {
  expect(shape(sidebarEntries(terminals(1), projects))).toEqual(["alpha:1"]);
});

it("gathers two or more Terminals of a Project into one group", () => {
  expect(shape(sidebarEntries(terminals(1, 1), projects))).toEqual(["alpha[1,2]"]);
});

it("shows a Terminal outside every Project as its own row with no Project", () => {
  expect(shape(sidebarEntries(terminals(null, null), projects))).toEqual(["~:1", "~:2"]);
});

it("keeps creation order and puts a group where its oldest Terminal is", () => {
  expect(shape(sidebarEntries(terminals(null, 2, 1, 2, null, 1), projects)))
    .toEqual(["~:1", "beta[2,4]", "alpha[3,6]", "~:5"]);
});

it("regroups as Terminals change place, back to a single row when a group is down to one", () => {
  let state = [null, 1, null].reduce((s, projectId) => openTerminal(s, projectId), emptyTerminals);
  expect(shape(sidebarEntries(state.tabs, projects))).toEqual(["~:1", "alpha:2", "~:3"]);
  state = setPlace(state, 1, { folder: "/alpha/src", projectId: 1, repository: null });
  expect(shape(sidebarEntries(state.tabs, projects))).toEqual(["alpha[1,2]", "~:3"]);
  state = setPlace(state, 1, { folder: "/tmp", projectId: null, repository: null });
  expect(shape(sidebarEntries(state.tabs, projects))).toEqual(["~:1", "alpha:2", "~:3"]);
});

it("shows a Terminal whose Project is unknown or hidden as projectless", () => {
  const hidden = { ...beta, hidden: true };
  expect(shape(sidebarEntries(terminals(2, 3), [alpha, hidden]))).toEqual(["~:1", "~:2"]);
});
