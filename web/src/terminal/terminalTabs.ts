/**
 * A Terminal: a plain shell, shown in the sidebar and the centre. Its id is its identity (its view,
 * saved Command blocks, history and session are keyed by it alone), so moving it to another Project
 * never restarts its shell.
 */
export interface TerminalTab {
  id: number;
  /** The Project the Terminal belongs to. */
  projectId: number;
  name: string;
  /** The user named it: a running program never takes the name's place. */
  customName: boolean;
  /** The command a Command block is running now, if any. */
  running: string | null;
}

/** Commands that run another one: the name shown is the program they run. */
const WRAPPERS = new Set(["sudo", "doas", "env", "command", "builtin", "exec", "nohup", "time", "nice"]);
/** The wrappers' flags that take the next word as their value (`sudo -u root`, `nice -n 5`). */
const VALUE_FLAGS: Record<string, string[]> = {
  sudo: ["-u", "-g", "-C", "-D", "-h", "-p", "-U", "-r", "-t"],
  doas: ["-u", "-C"],
  env: ["-u", "-C", "-S"],
  nice: ["-n"],
};

/**
 * The program a command line runs, for a Terminal's name: the first command before any shell
 * operator, past variable assignments and wrappers (`sudo`, `env`, …) and their flags, as a
 * basename. `null` when the line names none. Only the shell's own wrappers are skipped: no program
 * is special-cased, and the name is a label, never a status (ADR-0018).
 */
export function programName(command: string | null): string | null {
  if (!command) return null;
  const line = command.split(/\r?\n/).find((part) => part.trim()) ?? "";
  // A quoted assignment (`FOO="a b"`) is one word; a subshell or group opens on its first command.
  const segment = (line.split(/\|\||&&|[|;&]/)[0] ?? "").replace(/=("[^"]*"|'[^']*')/g, "=_").replace(/^[\s({]+/, "");
  const words = segment.trim().split(/\s+/).filter(Boolean);
  let index = 0;
  while (index < words.length) {
    const word = words[index];
    if (/^[A-Za-z_][A-Za-z0-9_]*=/.test(word)) { index++; continue; }
    if (WRAPPERS.has(word)) {
      index++;
      while (index < words.length && words[index].startsWith("-")) {
        index += VALUE_FLAGS[word]?.includes(words[index]) ? 2 : 1;
      }
      continue;
    }
    break;
  }
  const word = words[index]?.replace(/^["']|["']$/g, "");
  if (!word) return null;
  const base = word.split(/[\\/]/).filter(Boolean).pop();
  return base || null;
}

/** What the sidebar calls a Terminal: its own name, or while it runs a program, that program. */
export function terminalTitle(tab: TerminalTab): string {
  return tab.customName ? tab.name : programName(tab.running) ?? tab.name;
}

/** Every Terminal in one list, in the order they were created. */
export interface Terminals {
  tabs: TerminalTab[];
  /** Each Project's selected Terminal. */
  selected: Record<number, number>;
  /** The id the next Terminal takes: ids are never reused, so nothing saved under one is inherited. */
  nextId: number;
}

/** One Project's Terminals, in creation order, and the one it has selected. */
export interface ProjectTerminals {
  tabs: TerminalTab[];
  selectedId: number | null;
}

export const emptyTerminals: Terminals = { tabs: [], selected: {}, nextId: 1 };

export function projectTerminals(state: Terminals, projectId: number): ProjectTerminals {
  const tabs = state.tabs.filter((tab) => tab.projectId === projectId);
  const selectedId = state.selected[projectId];
  return { tabs, selectedId: tabs.some((tab) => tab.id === selectedId) ? selectedId : null };
}

const DEFAULT_NAME = /^Terminal (\d+)$/;

/** `Terminal N` with the lowest N no Terminal's name already uses, whatever its Project. */
export function nextTerminalName(tabs: readonly TerminalTab[]): string {
  const used = new Set(tabs.map((tab) => DEFAULT_NAME.exec(tab.name)?.[1]).filter(Boolean).map(Number));
  let number = 1;
  while (used.has(number)) number++;
  return `Terminal ${number}`;
}

/** Opens a terminal in the Project and selects it. Only an explicit user action calls this. */
export function openTerminal(state: Terminals, projectId: number): Terminals {
  const tab: TerminalTab = { id: state.nextId, projectId, name: nextTerminalName(state.tabs), customName: false, running: null };
  return { tabs: [...state.tabs, tab], selected: { ...state.selected, [projectId]: tab.id }, nextId: state.nextId + 1 };
}

export function selectTerminal(state: Terminals, tabId: number): Terminals {
  const tab = state.tabs.find((candidate) => candidate.id === tabId);
  if (!tab || state.selected[tab.projectId] === tabId) return state;
  return { ...state, selected: { ...state.selected, [tab.projectId]: tabId } };
}

/** Closing the selected terminal selects its neighbour in the same Project; other terminals never change. */
export function closeTerminal(state: Terminals, tabId: number): Terminals {
  const tab = state.tabs.find((candidate) => candidate.id === tabId);
  if (!tab) return state;
  const siblings = state.tabs.filter((candidate) => candidate.projectId === tab.projectId);
  const index = siblings.indexOf(tab);
  const rest = siblings.filter((candidate) => candidate.id !== tabId);
  const selected = { ...state.selected };
  if (selected[tab.projectId] === tabId) {
    const neighbour = rest[index] ?? rest[index - 1];
    if (neighbour) selected[tab.projectId] = neighbour.id;
    else delete selected[tab.projectId];
  }
  return { ...state, tabs: state.tabs.filter((candidate) => candidate.id !== tabId), selected };
}

const updateTab = (state: Terminals, tabId: number, change: Partial<TerminalTab>): Terminals =>
  ({ ...state, tabs: state.tabs.map((candidate) => candidate.id === tabId ? { ...candidate, ...change } : candidate) });

/** A blank name keeps the old one. A name the user gives stays from then on: programs never replace it. */
export function renameTerminal(state: Terminals, tabId: number, name: string): Terminals {
  const trimmed = name.trim();
  const tab = state.tabs.find((candidate) => candidate.id === tabId);
  if (!tab || !trimmed || (tab.customName && tab.name === trimmed)) return state;
  return updateTab(state, tabId, { name: trimmed, customName: true });
}

export function setRunning(state: Terminals, tabId: number, running: string | null): Terminals {
  const tab = state.tabs.find((candidate) => candidate.id === tabId);
  if (!tab || tab.running === running) return state;
  return updateTab(state, tabId, { running });
}

/** Closing a Project ends its terminals: they are forgotten, so their views unmount. */
export function closeProjectTerminals(state: Terminals, projectId: number): Terminals {
  if (!state.tabs.some((tab) => tab.projectId === projectId)) return state;
  const selected = { ...state.selected };
  delete selected[projectId];
  return { ...state, tabs: state.tabs.filter((tab) => tab.projectId !== projectId), selected };
}
