import type { Project } from "../bindings";
import type { TerminalTab } from "./terminalTabs";

/**
 * One entry of the Terminals view (ADR-0023): a Terminal alone, carrying its Project (the first
 * line of its two-line row) or none (its folder takes that line), or the group of a Project's two
 * or more Terminals.
 */
export type SidebarEntry =
  | { kind: "terminal"; tab: TerminalTab; project: Project | null }
  | { kind: "group"; project: Project; tabs: TerminalTab[] };

/**
 * The sidebar's entries, from the Terminals in creation order and the known Projects. Entries keep
 * that order and a group sits where its oldest Terminal is, so nothing moves on activity. Only a
 * known, non-hidden Project groups Terminals.
 */
export function sidebarEntries(tabs: readonly TerminalTab[], projects: readonly Project[]): SidebarEntry[] {
  const projectOf = (tab: TerminalTab) =>
    projects.find((project) => project.id === tab.projectId && !project.hidden) ?? null;
  const members = new Map<number, TerminalTab[]>();
  for (const tab of tabs) {
    const project = projectOf(tab);
    if (project) members.set(project.id, [...(members.get(project.id) ?? []), tab]);
  }
  const entries: SidebarEntry[] = [];
  const placed = new Set<number>();
  for (const tab of tabs) {
    const project = projectOf(tab);
    if (!project) {
      entries.push({ kind: "terminal", tab, project: null });
      continue;
    }
    if (placed.has(project.id)) continue;
    placed.add(project.id);
    const group = members.get(project.id) ?? [tab];
    entries.push(group.length > 1 ? { kind: "group", project, tabs: group } : { kind: "terminal", tab, project });
  }
  return entries;
}

/** Every Terminal in sidebar order, the order ⌘PageUp and ⌘PageDown move through. */
export const sidebarOrder = (entries: readonly SidebarEntry[]): TerminalTab[] =>
  entries.flatMap((entry) => entry.kind === "group" ? entry.tabs : [entry.tab]);
