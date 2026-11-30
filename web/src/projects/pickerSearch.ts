import type { Project } from "../bindings";

export type PaletteActionId = "add-folder" | "new-project" | "clone-url" | "clone-github";

export const PALETTE_ACTIONS: { id: PaletteActionId; label: string }[] = [
  { id: "add-folder", label: "Add a local folder as a Project" },
  { id: "new-project", label: "Create a new Project (git init)" },
  { id: "clone-url", label: "Clone a repository from a Git URL" },
  { id: "clone-github", label: "Clone one of your GitHub repositories" },
];

/** Lower is better; `null` when `query` is not found. Prefix, then substring, then letters in order. */
function score(text: string, query: string): number | null {
  const haystack = text.toLowerCase();
  if (haystack.startsWith(query)) return 0;
  if (haystack.includes(query)) return 1;
  let from = 0;
  for (const ch of query) {
    const at = haystack.indexOf(ch, from);
    if (at < 0) return null;
    from = at + 1;
  }
  return 2;
}

/** A row of the New Terminal picker: the home folder, or a known Project. */
export type PickerRow = { kind: "home" } | { kind: "project"; project: Project };

const HOME: PickerRow = { kind: "home" };

/** Used Projects by last use, newest first, then never-used ones alphabetically. */
function byRecency(a: Project, b: Project): number {
  const left = a.lastUsed ?? null;
  const right = b.lastUsed ?? null;
  if (left !== right) {
    if (left === null) return 1;
    if (right === null) return -1;
    return left < right ? 1 : -1;
  }
  return a.name.localeCompare(b.name, undefined, { sensitivity: "base" }) || a.id - b.id;
}

/**
 * The New Terminal picker's rows for `query`: Home, then the visible, present Projects, used ones
 * newest first and never-used ones alphabetically. Typing keeps the matching rows, best match first
 * (name before path), in that order among equal matches.
 */
export function pickerRows(projects: Project[], query: string): PickerRow[] {
  const q = query.trim().toLowerCase();
  const candidates = projects.filter((p) => !p.hidden && !p.missing).sort(byRecency);
  if (q === "") return [HOME, ...candidates.map((project): PickerRow => ({ kind: "project", project }))];
  const home = score("Home", q) ?? score("~", q);
  const matched = candidates
    .map((project, index) => {
      const byName = score(project.name, q);
      const byPath = score(project.path, q);
      const rank = byName ?? (byPath === null ? null : 10 + byPath);
      return { row: { kind: "project", project } as PickerRow, rank, index };
    })
    .filter((m): m is { row: PickerRow; rank: number; index: number } => m.rank !== null)
    .sort((a, b) => a.rank - b.rank || a.index - b.index)
    .map((m) => m.row);
  return home === null ? matched : [HOME, ...matched];
}

export function matchActions(query: string) {
  const q = query.trim().toLowerCase();
  if (q === "") return PALETTE_ACTIONS;
  return PALETTE_ACTIONS.filter((a) => score(a.label, q) !== null);
}

/** The highlighted row after ↑/↓, wrapping at both ends. */
export function moveHighlight(current: number, count: number, delta: 1 | -1): number {
  if (count === 0) return 0;
  return (current + delta + count) % count;
}
