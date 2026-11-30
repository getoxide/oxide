import { expect, it } from "vitest";
import {
  closeTerminal, emptyTerminals, openTerminal, programName, renameTerminal, selectTerminal, setPlace,
  setRunning, terminalTitle, type Terminals,
} from "./terminalTabs";

const names = (state: Terminals) => state.tabs.map((tab) => tab.name);
const open = (...projects: (number | null)[]) => projects.reduce((state, projectId) => openTerminal(state, projectId), emptyTerminals);

it("names the program a command line runs, past assignments, wrappers and paths", () => {
  expect(programName("vim notes.md")).toBe("vim");
  expect(programName("sudo dnf install zapfast")).toBe("dnf");
  expect(programName("RUST_LOG=debug cargo test")).toBe("cargo");
  expect(programName("env NODE_ENV=test pnpm test")).toBe("pnpm");
  expect(programName("sudo -E nice -n 5 make")).toBe("make");
  expect(programName("sudo -u postgres psql")).toBe("psql");
  expect(programName("/usr/bin/htop")).toBe("htop");
  expect(programName("./scripts/dev.sh --watch")).toBe("dev.sh");
  expect(programName("cargo build && cargo test | tee log")).toBe("cargo");
  expect(programName("  \nnpm run dev")).toBe("npm");
  expect(programName('FOO="a b" cargo run')).toBe("cargo");
  expect(programName("(cd web && pnpm dev)")).toBe("cd");
  expect(programName("FOO=1")).toBeNull();
  expect(programName("")).toBeNull();
  expect(programName(null)).toBeNull();
});

it("shows the running program in place of the default name, and the default name again once idle", () => {
  let state = open(1);
  const tab = () => state.tabs[0];
  expect(terminalTitle(tab())).toBe("Terminal 1");
  state = setRunning(state, tab().id, "sudo dnf update");
  expect(terminalTitle(tab())).toBe("dnf");
  state = setRunning(state, tab().id, null);
  expect(terminalTitle(tab())).toBe("Terminal 1");
});

it("keeps a name given by hand while programs run", () => {
  let state = open(1);
  state = renameTerminal(state, state.tabs[0].id, " backend ");
  state = setRunning(state, state.tabs[0].id, "cargo test");
  expect(state.tabs[0]).toMatchObject({ name: "backend", customName: true });
  expect(terminalTitle(state.tabs[0])).toBe("backend");
});

it("holds every Terminal in one list in creation order, each with its own id and Project, and selects the newest", () => {
  const state = open(2, null, 2);
  expect(state.tabs.map((tab) => tab.projectId)).toEqual([2, null, 2]);
  expect(new Set(state.tabs.map((tab) => tab.id)).size).toBe(3);
  expect(state.selectedId).toBe(state.tabs[2].id);
});

it("moves a Terminal to the place Core reports, keeping its id, name and position", () => {
  let state = open(null, 1);
  const [first] = state.tabs;
  state = setPlace(state, first.id, { folder: "/alpha/src", projectId: 1, repository: null });
  expect(state.tabs[0]).toMatchObject({ id: first.id, name: "Terminal 1", projectId: 1, folder: "/alpha/src", repository: null });
  const same = setPlace(state, first.id, { folder: "/alpha/src", projectId: 1, repository: null });
  expect(same).toBe(state);
  state = setPlace(state, first.id, { folder: "/tools/repo", projectId: null, repository: "/tools/repo" });
  expect(state.tabs[0]).toMatchObject({ projectId: null, repository: "/tools/repo" });
});

it("numbers new Terminals across all Projects, reusing the lowest free number", () => {
  let state = open(1, 2);
  expect(names(state)).toEqual(["Terminal 1", "Terminal 2"]);
  state = closeTerminal(state, state.tabs[0].id);
  state = openTerminal(state, 2);
  expect(names(state)).toEqual(["Terminal 2", "Terminal 1"]);
  state = openTerminal(state, 1);
  expect(names(state)).toEqual(["Terminal 2", "Terminal 1", "Terminal 3"]);
});

it("never gives a closed Terminal's id to a new one", () => {
  let state = open(1, 1);
  const closed = state.tabs[1].id;
  state = openTerminal(closeTerminal(state, closed), 1);
  expect(state.tabs[1].id).not.toBe(closed);
  expect(state.tabs[1].name).toBe("Terminal 2");
});

it("keeps a renamed Terminal's name and skips a number a name given by hand already uses", () => {
  let state = open(1);
  state = renameTerminal(state, state.tabs[0].id, "Terminal 2");
  state = openTerminal(state, 1);
  expect(names(state)).toEqual(["Terminal 2", "Terminal 1"]);
  state = openTerminal(state, 1);
  expect(names(state)).toEqual(["Terminal 2", "Terminal 1", "Terminal 3"]);
});

it("selects the next Terminal, or else the one before, when the selected Terminal closes", () => {
  let state = open(1, 2, 1, 1);
  const [a, b, c, d] = state.tabs.map((tab) => tab.id);
  state = selectTerminal(state, c);
  state = closeTerminal(state, c);
  expect(state.selectedId).toBe(d);
  state = closeTerminal(state, d);
  expect(state.selectedId).toBe(b);
  state = closeTerminal(state, a);
  expect(state.selectedId).toBe(b);
  state = closeTerminal(state, b);
  expect(state.selectedId).toBeNull();
});
