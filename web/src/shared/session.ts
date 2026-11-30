import { readJson, removeKey, removeKeysWithPrefix, storageKeys, writeJson } from "./storage";
import type { Half } from "./splitLayout";
import type { TerminalTab, Terminals } from "../terminal/terminalTabs";

/**
 * Session restore: with the setting on, Oxide reopens what was open when it quit. The Terminals
 * come back with their names, their folder and their recent Command blocks (in
 * new shells: programs that were running are not), regrouped by the Project their folder is in,
 * the folded groups, and the Code workspaces with their files.
 * Everything lives in the webview's storage, like the rest of the layout.
 */
export interface SessionSnapshot {
  terminals: Terminals;
  /** Projects whose Code workspace had files open. */
  code: number[];
  lastHalf: Record<number, Half>;
  /** Projects whose group is folded in the Terminals view. */
  folded: number[];
  /**
   * Only right after converting the previous version's session: the Terminal each Project had
   * selected, by Project, so the one of the Project selected last (which Core remembers) can be
   * chosen. Never saved.
   */
  previousSelection?: Record<number, number>;
}

/** What one Terminal brings back: the folder its shell was in and its last Command blocks. */
export interface TerminalSessionBlock {
  command: string;
  output: string;
  exitCode: number | null;
  at: number;
  completedAt: number;
}
export interface TerminalSession {
  cwd: string | null;
  blocks: TerminalSessionBlock[];
}

/** Recent blocks kept per Terminal, and the tail of output kept per block. */
export const SESSION_BLOCKS = 10;
export const SESSION_OUTPUT = 16 * 1024;
const TERMINAL_PREFIXES = [storageKeys.terminalSession(""), storageKeys.terminalHistory("")];

/** Forgets the blocks, folder and history every Terminal saved. */
function forgetEveryTerminal(): void {
  for (const prefix of TERMINAL_PREFIXES) removeKeysWithPrefix(prefix);
}

export function restoreSessionEnabled(): boolean {
  return readJson(storageKeys.restoreSession) !== false;
}

/** Turning it off also forgets what was saved, so nothing old comes back when it is turned on. */
export function setRestoreSession(enabled: boolean): void {
  writeJson(storageKeys.restoreSession, enabled);
  if (!enabled) {
    removeKey(storageKeys.session);
    removeKey(storageKeys.legacySession);
    forgetEveryTerminal();
  }
}

const isRecord = (value: unknown): value is Record<string, unknown> =>
  typeof value === "object" && value !== null && !Array.isArray(value);
const isId = (value: unknown): value is number => Number.isInteger(value) && (value as number) > 0;

/** The folded groups worth keeping: each Project once, and only while one of the Terminals is in it. */
function foldedGroups(value: unknown, tabs: readonly TerminalTab[]): number[] {
  if (!Array.isArray(value)) return [];
  return [...new Set(value.filter(isId))].filter((id) => tabs.some((tab) => tab.projectId === id));
}

/** The key a Terminal's saved blocks, folder and history live under: its id alone. */
export const terminalKey = (terminalId: number): string => String(terminalId);

const tabName = (value: string) => value.slice(0, 200);

function readHalves(value: Record<string, unknown>): Pick<SessionSnapshot, "code" | "lastHalf"> {
  const code = Array.isArray(value.code) ? value.code.filter(isId) : [];
  const lastHalf: Record<number, Half> = {};
  if (isRecord(value.lastHalf))
    for (const [key, half] of Object.entries(value.lastHalf))
      if (isId(Number(key)) && (half === "terminal" || half === "code")) lastHalf[Number(key)] = half;
  return { code, lastHalf };
}

function readTerminals(value: unknown): Terminals | null {
  if (!isRecord(value) || !Array.isArray(value.tabs) || !isId(value.nextId)) return null;
  const nextId = value.nextId;
  const tabs: TerminalTab[] = [];
  for (const tab of value.tabs) {
    if (!isRecord(tab) || !isId(tab.id) || tab.id >= nextId || !(tab.projectId === null || isId(tab.projectId))) continue;
    if (typeof tab.name !== "string" || tab.name.trim() === "" || tabs.some((other) => other.id === tab.id)) continue;
    tabs.push({
      id: tab.id, projectId: tab.projectId, folder: null, repository: null,
      name: tabName(tab.name), customName: tab.customName !== false, running: null,
    });
  }
  const selectedId = tabs.some((tab) => tab.id === value.selectedId) ? value.selectedId as number : null;
  return { tabs, selectedId, nextId };
}

/**
 * The snapshot of the version that kept Terminals per Project, with their blocks, folder and history
 * under a Project-and-Terminal key: converted once into one list, each Terminal numbered anew in
 * Project order, and its saved data moved to its own key; whatever else was saved under the old
 * keys is forgotten.
 */
function convertLegacySession(value: unknown): SessionSnapshot | null {
  if (!isRecord(value) || !isRecord(value.terminals)) return null;
  const tabs: TerminalTab[] = [];
  let selectedId: number | null = null;
  const previousSelection: Record<number, number> = {};
  const moves: [from: string, to: string][] = [];
  for (const [key, project] of Object.entries(value.terminals)) {
    const projectId = Number(key);
    if (!isId(projectId) || !isRecord(project) || !Array.isArray(project.tabs) || !isId(project.nextId)) continue;
    const oldTabs = project.tabs
      .filter((tab): tab is { id: number; name: string; customName?: unknown } => isRecord(tab) && isId(tab.id) && typeof tab.name === "string" && tab.name.trim() !== "")
      .filter((tab) => tab.id < (project.nextId as number));
    for (const tab of oldTabs) {
      const id = tabs.length + 1;
      tabs.push({
        id, projectId, folder: null, repository: null, name: tabName(tab.name),
        // Snapshots from before the flag: a name other than the tab's own default was given by hand.
        customName: typeof tab.customName === "boolean" ? tab.customName : tab.name !== `Terminal ${tab.id}`,
        running: null,
      });
      moves.push([`${projectId}:${tab.id}`, terminalKey(id)]);
      if (tab.id === project.selectedId) {
        previousSelection[projectId] = id;
        // Until Core says which Project was selected last, the first Project's selected Terminal is.
        selectedId ??= id;
      }
    }
  }
  selectedId ??= tabs[0]?.id ?? null;
  const kept = moves.flatMap(([from, to]) =>
    [storageKeys.terminalSession, storageKeys.terminalHistory].map((keyOf) => [keyOf(to), readJson(keyOf(from))] as const));
  forgetEveryTerminal();
  for (const [key, saved] of kept) if (saved !== null) writeJson(key, saved);
  return { terminals: { tabs, selectedId, nextId: tabs.length + 1 }, ...readHalves(value), folded: [], previousSelection };
}

/**
 * The session to restore at launch, or `null` with nothing to restore: Session restore off, nothing
 * saved, a snapshot that is not one, or one with no Terminal. Then ids start again at 1, so what
 * Terminals saved under their ids is forgotten first.
 */
export function readSession(): SessionSnapshot | null {
  const session = savedSession();
  if (session === null || session.terminals.tabs.length === 0) {
    forgetEveryTerminal();
    return null;
  }
  return session;
}

function savedSession(): SessionSnapshot | null {
  if (!restoreSessionEnabled()) return null;
  const value = readJson(storageKeys.session);
  if (value === null) {
    const legacy = readJson(storageKeys.legacySession);
    if (legacy === null) return null;
    const converted = convertLegacySession(legacy);
    removeKey(storageKeys.legacySession);
    if (converted) writeSession(converted);
    return converted;
  }
  if (!isRecord(value)) return null;
  const terminals = readTerminals(value.terminals);
  return terminals && { terminals, ...readHalves(value), folded: foldedGroups(value.folded, terminals.tabs) };
}

export function writeSession(snapshot: SessionSnapshot): void {
  if (!restoreSessionEnabled()) return;
  const { tabs, selectedId, nextId } = snapshot.terminals;
  const terminals = {
    tabs: tabs.map(({ id, projectId, name, customName }) => ({ id, projectId, name, customName })),
    selectedId, nextId,
  };
  const folded = foldedGroups(snapshot.folded, tabs);
  writeJson(storageKeys.session, { terminals, code: snapshot.code, lastHalf: snapshot.lastHalf, folded });
}

export function readTerminalSession(context: string): TerminalSession | null {
  if (!restoreSessionEnabled()) return null;
  const value = readJson(storageKeys.terminalSession(context));
  if (!isRecord(value) || !Array.isArray(value.blocks)) return null;
  const blocks = value.blocks
    .filter((block): block is TerminalSessionBlock => isRecord(block) && typeof block.command === "string" &&
      typeof block.output === "string" && (block.exitCode === null || Number.isInteger(block.exitCode)) &&
      typeof block.at === "number" && typeof block.completedAt === "number")
    .slice(-SESSION_BLOCKS)
    .map((block) => ({ ...block, output: block.output.slice(-SESSION_OUTPUT) }));
  return { cwd: typeof value.cwd === "string" && value.cwd ? value.cwd : null, blocks };
}

export function writeTerminalSession(context: string, session: TerminalSession): void {
  if (!restoreSessionEnabled()) return;
  writeJson(storageKeys.terminalSession(context), {
    cwd: session.cwd,
    blocks: session.blocks.slice(-SESSION_BLOCKS).map((block) => ({ ...block, output: block.output.slice(-SESSION_OUTPUT) })),
  });
}

/** A closed Terminal leaves nothing behind: neither its blocks and folder nor its history. */
export function forgetTerminalSession(context: string): void {
  removeKey(storageKeys.terminalSession(context));
  removeKey(storageKeys.terminalHistory(context));
}

/** The line that moves a fresh shell to `cwd`: typed before any block, so its output is never shown. */
export function changeDirectoryLine(cwd: string, windows: boolean): string {
  return windows
    ? ` Set-Location -LiteralPath '${cwd.replaceAll("'", "''")}'\r`
    : ` cd -- '${cwd.replaceAll("'", "'\\''")}' 2>/dev/null\n`;
}
