// @vitest-environment jsdom
import { beforeEach, expect, it } from "vitest";
import {
  changeDirectoryLine, forgetTerminalSession, readSession, readTerminalSession, restoreSessionEnabled,
  setRestoreSession, terminalKey, writeSession, writeTerminalSession, SESSION_BLOCKS, SESSION_OUTPUT,
} from "./session";
import { emptyTerminals } from "../terminal/terminalTabs";

beforeEach(() => localStorage.clear());
/** The keys a Terminal's blocks, folder and history are saved under. */
const savedTerminalKeys = () => Object.keys(localStorage).filter((key) => /^oxide:terminal-(session|history):/.test(key)).sort();
const block = (command: string, output = "out") => ({ command, output, exitCode: 0, at: 1, completedAt: 2 });

it("is on by default and restores the Terminals, open Code workspaces and halves", () => {
  expect(restoreSessionEnabled()).toBe(true);
  writeSession({
    terminals: {
      tabs: [
        { id: 4, projectId: 2, folder: "/beta", repository: null, name: "server", customName: true, running: "npm run dev" },
        { id: 7, projectId: null, folder: "/home/me", repository: null, name: "Terminal 1", customName: false, running: "vim" },
      ],
      selectedId: 7, nextId: 8,
    },
    code: [1], lastHalf: { 1: "code" }, folded: [],
  });
  expect(readSession()).toEqual({
    terminals: {
      tabs: [
        { id: 4, projectId: 2, folder: null, repository: null, name: "server", customName: true, running: null },
        { id: 7, projectId: null, folder: null, repository: null, name: "Terminal 1", customName: false, running: null },
      ],
      selectedId: 7, nextId: 8,
    },
    code: [1], lastHalf: { 1: "code" }, folded: [],
  });
});

const legacySnapshot = {
  terminals: {
    1: { tabs: [{ id: 1, name: "Terminal 1", customName: false }, { id: 3, name: "api", customName: true }], selectedId: 3, nextId: 4 },
    2: { tabs: [{ id: 1, name: "Terminal 1", customName: false }], selectedId: 1, nextId: 2 },
  },
  code: [2], lastHalf: { 2: "code" },
};

it("converts a session saved per Project into one list, keeping names, the first Project's selection and the halves", () => {
  localStorage.setItem("oxide:session:v1", JSON.stringify(legacySnapshot));
  const expected = {
    terminals: {
      tabs: [
        { id: 1, projectId: 1, folder: null, repository: null, name: "Terminal 1", customName: false, running: null },
        { id: 2, projectId: 1, folder: null, repository: null, name: "api", customName: true, running: null },
        { id: 3, projectId: 2, folder: null, repository: null, name: "Terminal 1", customName: false, running: null },
      ],
      selectedId: 2, nextId: 4,
    },
    code: [2], lastHalf: { 2: "code" }, folded: [],
  };
  // Each Project's selected Terminal, so the one of the Project selected last can be chosen instead.
  expect(readSession()).toEqual({ ...expected, previousSelection: { 1: 2, 2: 3 } });
  // Converted once: the old snapshot is gone and the next launch reads the new one.
  expect(localStorage.getItem("oxide:session:v1")).toBeNull();
  expect(readSession()).toEqual(expected);
});

it("leaves no saved data under the previous version's keys after converting its session, even of Terminals it dropped", () => {
  localStorage.setItem("oxide:session:v1", JSON.stringify(legacySnapshot));
  localStorage.setItem("oxide:terminal-session:7:1", JSON.stringify({ cwd: "/gone", blocks: [] }));
  localStorage.setItem("oxide:terminal-history:7:1", JSON.stringify([]));
  readSession();
  expect(savedTerminalKeys().filter((key) => key.includes(":", "oxide:terminal-session:".length))).toEqual([]);
});

it("forgets the saved data of a malformed previous session", () => {
  localStorage.setItem("oxide:session:v1", JSON.stringify({ terminals: "x" }));
  localStorage.setItem("oxide:terminal-session:1:1", JSON.stringify({ cwd: "/alpha", blocks: [] }));
  localStorage.setItem("oxide:terminal-history:1:1", JSON.stringify([]));
  expect(readSession()).toBeNull();
  expect(savedTerminalKeys()).toEqual([]);
});

it("counts a saved session with no Terminal as nothing to restore", () => {
  writeSession({ terminals: { tabs: [], selectedId: null, nextId: 5 }, code: [1], lastHalf: {}, folded: [] });
  expect(readSession()).toBeNull();
});

it("forgets what Terminals saved under their ids when there is nothing to restore, since ids start again at 1", () => {
  localStorage.setItem("oxide:terminal-session:1", JSON.stringify({ cwd: "/alpha", blocks: [] }));
  localStorage.setItem("oxide:terminal-history:1", JSON.stringify([{ command: "ls", at: 1 }]));
  expect(readSession()).toBeNull();
  expect(savedTerminalKeys()).toEqual([]);
  localStorage.setItem("oxide:terminal-history:1", JSON.stringify([{ command: "ls", at: 1 }]));
  setRestoreSession(false);
  expect(savedTerminalKeys()).toEqual([]);
  localStorage.setItem("oxide:terminal-history:1", JSON.stringify([{ command: "ls", at: 1 }]));
  expect(readSession()).toBeNull();
  expect(savedTerminalKeys()).toEqual([]);
});

it("forgets a closed Terminal's history with its blocks", () => {
  writeTerminalSession(terminalKey(2), { cwd: null, blocks: [block("ls")] });
  localStorage.setItem("oxide:terminal-history:2", JSON.stringify([{ command: "ls", at: 1 }]));
  forgetTerminalSession(terminalKey(2));
  expect(savedTerminalKeys()).toEqual([]);
});

it("moves each Terminal's saved blocks, folder and history from its Project-and-Terminal key to its own id", () => {
  localStorage.setItem("oxide:session:v1", JSON.stringify(legacySnapshot));
  localStorage.setItem("oxide:terminal-session:1:3", JSON.stringify({ cwd: "/alpha/web", blocks: [block("npm run dev")] }));
  localStorage.setItem("oxide:terminal-session:2:1", JSON.stringify({ cwd: "/beta", blocks: [block("ls")] }));
  localStorage.setItem("oxide:terminal-history:2:1", JSON.stringify([{ command: "ls", at: 1 }]));
  readSession();
  expect(readTerminalSession(terminalKey(2))).toEqual({ cwd: "/alpha/web", blocks: [block("npm run dev")] });
  expect(readTerminalSession(terminalKey(3))).toEqual({ cwd: "/beta", blocks: [block("ls")] });
  expect(readTerminalSession(terminalKey(1))).toBeNull();
  expect(JSON.parse(localStorage.getItem(`oxide:terminal-history:${terminalKey(3)}`)!)).toEqual([{ command: "ls", at: 1 }]);
  for (const key of ["oxide:terminal-session:1:3", "oxide:terminal-session:2:1", "oxide:terminal-history:2:1"])
    expect(localStorage.getItem(key)).toBeNull();
});

it("tells a name given by hand from the default one in a snapshot saved before the flag", () => {
  localStorage.setItem("oxide:session:v1", JSON.stringify({ terminals: { 1: { tabs: [{ id: 1, name: "Terminal 1" }, { id: 2, name: "backend" }], nextId: 3, selectedId: 1 } }, code: [], lastHalf: {} }));
  expect(readSession()!.terminals.tabs.map((tab) => tab.customName)).toEqual([false, true]);
});

it("keeps a Terminal's folder and only its recent blocks, each with the tail of its output", () => {
  const blocks = Array.from({ length: SESSION_BLOCKS + 3 }, (_, i) => block(`echo ${i}`, "x".repeat(SESSION_OUTPUT + 10)));
  writeTerminalSession("1:1", { cwd: "/project/src", blocks });
  const session = readTerminalSession("1:1")!;
  expect(session.cwd).toBe("/project/src");
  expect(session.blocks.map((b) => b.command)).toEqual(blocks.slice(-SESSION_BLOCKS).map((b) => b.command));
  expect(session.blocks[0].output).toHaveLength(SESSION_OUTPUT);
  forgetTerminalSession("1:1");
  expect(readTerminalSession("1:1")).toBeNull();
});

it("keeps the folded groups of Projects that still have a Terminal, and none of a Project without one", () => {
  writeSession({
    terminals: {
      tabs: [
        { id: 1, projectId: 2, folder: null, repository: null, name: "Terminal 1", customName: false, running: null },
        { id: 2, projectId: 2, folder: null, repository: null, name: "Terminal 2", customName: false, running: null },
        { id: 3, projectId: null, folder: null, repository: null, name: "Terminal 3", customName: false, running: null },
      ],
      selectedId: 3, nextId: 4,
    },
    code: [], lastHalf: {}, folded: [2, 5],
  });
  expect(readSession()?.folded).toEqual([2]);
});

it("drops folded groups that are not Projects with a Terminal from a hand-edited snapshot", () => {
  localStorage.setItem("oxide:session:v2", JSON.stringify({
    terminals: { tabs: [{ id: 1, projectId: 4, name: "a" }], selectedId: 1, nextId: 2 },
    code: [], lastHalf: {}, folded: [4, 4, "4", 7, -1],
  }));
  expect(readSession()?.folded).toEqual([4]);
});

it("forgets everything when turned off, and saves nothing while off", () => {
  writeSession({ terminals: emptyTerminals, code: [], lastHalf: {}, folded: [] });
  localStorage.setItem("oxide:session:v1", JSON.stringify(legacySnapshot));
  writeTerminalSession("1:1", { cwd: null, blocks: [block("ls")] });
  setRestoreSession(false);
  expect(localStorage.getItem("oxide:session:v1")).toBeNull();
  expect(localStorage.getItem("oxide:session:v2")).toBeNull();
  expect(localStorage.getItem("oxide:terminal-session:1:1")).toBeNull();
  writeTerminalSession("1:1", { cwd: null, blocks: [block("ls")] });
  expect(localStorage.getItem("oxide:terminal-session:1:1")).toBeNull();
  setRestoreSession(true);
  expect(readSession()).toBeNull();
});

it("ignores a hand-edited or corrupt snapshot", () => {
  localStorage.setItem("oxide:session:v2", JSON.stringify({
    terminals: {
      tabs: [{ id: 9, projectId: 1, name: "" }, { id: 2, projectId: 1, name: "ok" }, { id: 2, projectId: 1, name: "twin" }, { id: 3, projectId: "x", name: "a" }, { id: 12, projectId: 1, name: "late" }, "x"],
      selectedId: 9, nextId: 10,
    },
    code: ["a", 2], lastHalf: { 2: "nope" },
  }));
  expect(readSession()).toEqual({
    terminals: { tabs: [{ id: 2, projectId: 1, folder: null, repository: null, name: "ok", customName: true, running: null }], selectedId: null, nextId: 10 },
    code: [2], lastHalf: {}, folded: [],
  });
});

it("ignores a hand-edited or corrupt snapshot from the previous version", () => {
  localStorage.setItem("oxide:session:v1", JSON.stringify({ terminals: { x: 1, 2: { tabs: [{ id: 9, name: "" }, { id: 1, name: "ok" }], nextId: 2, selectedId: 7 } }, code: ["a", 2], lastHalf: { 2: "nope" } }));
  expect(readSession()).toEqual({
    terminals: { tabs: [{ id: 1, projectId: 2, folder: null, repository: null, name: "ok", customName: true, running: null }], selectedId: 1, nextId: 2 },
    code: [2], lastHalf: {}, folded: [], previousSelection: {},
  });
});

it("quotes the folder for the shell", () => {
  expect(changeDirectoryLine("/a/it's", false)).toBe(" cd -- '/a/it'\\''s' 2>/dev/null\n");
  expect(changeDirectoryLine("C:\\it's", true)).toBe(" Set-Location -LiteralPath 'C:\\it''s'\r");
});
