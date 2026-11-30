import type { BranchChoice, GitOperation, TerminalBranch_Deserialize } from "../bindings";

export type TerminalBranch = TerminalBranch_Deserialize;
export type { BranchChoice };

/** One state per branch, each with its own colour, the same in the chip and in the branch list,
 *  so the colour comes to mean its reason. The first that applies wins. */
export type BranchTone = "operation" | "dirty" | "gone" | "behind" | "ahead" | "remote" | "local" | "elsewhere" | "clean";

export interface BranchState {
  tone: BranchTone;
  /** The reason for the colour, in a few words. */
  text: string;
  /** It cannot be switched to from here, and why, in full. */
  blocked?: string;
}

export interface BranchBadge {
  kind: "operation" | "added" | "removed" | "ahead" | "behind" | "gone" | "behindDefault";
  text: string;
  /** What the badge means, for the tooltip and screen readers. */
  label: string;
}

export interface BranchChipView {
  /** The branch name, or the short commit while HEAD is detached. */
  label: string;
  detached: boolean;
  /** What colours the name. */
  state: BranchState;
  badges: BranchBadge[];
  /** Every badge spelled out, for the chip's tooltip and accessible name. */
  summary: string;
}

const OPERATIONS: Record<GitOperation, string> = {
  merge: "Merging",
  rebase: "Rebasing",
  cherryPick: "Cherry-picking",
  revert: "Reverting",
  bisect: "Bisecting",
};

const commits = (n: number) => (n === 1 ? "1 commit" : `${n} commits`);
const lines = (n: number) => (n === 1 ? "1 line" : `${n} lines`);

/** The uncommitted changes in a few words: their lines when they have any. */
function uncommitted(branch: TerminalBranch): string {
  const counts = [branch.added > 0 ? `+${branch.added}` : "", branch.removed > 0 ? `−${branch.removed}` : ""].filter(Boolean);
  return counts.length ? `${counts.join(" ")} uncommitted` : "Uncommitted changes";
}

interface Standing {
  upstream?: string | null;
  upstreamGone: boolean;
  ahead: number;
  behind: number;
}

/** The state from upstream alone: what a branch that is not checked out can show. */
function standing(branch: Standing): BranchState {
  if (branch.upstreamGone) return { tone: "gone", text: "Deleted on origin" };
  if (branch.behind > 0 && branch.ahead > 0)
    return { tone: "behind", text: `↓${branch.behind} to pull, ↑${branch.ahead} to push` };
  if (branch.behind > 0) return { tone: "behind", text: `↓${branch.behind} to pull` };
  if (branch.ahead > 0) return { tone: "ahead", text: `↑${branch.ahead} to push` };
  if (!branch.upstream) return { tone: "local", text: "Not on origin" };
  return { tone: "clean", text: "Up to date" };
}

/** The state of the checked-out branch: a Git command waiting, then uncommitted changes, then
 *  how it stands against its upstream. */
export function currentState(branch: TerminalBranch): BranchState {
  if (branch.operation) return { tone: "operation", text: `${OPERATIONS[branch.operation]}, waiting for you` };
  if (branch.dirty) return { tone: "dirty", text: uncommitted(branch) };
  if (!branch.name) return { tone: "clean", text: "Detached" };
  return standing(branch);
}

/** The state a branch shows in the list; the checked-out one shows its full state. */
export function choiceState(choice: BranchChoice, current: TerminalBranch | null): BranchState {
  if (current?.name === choice.name) return currentState(current);
  if (choice.checkedOutAt)
    return { tone: "elsewhere", text: "Open in another folder", blocked: `Checked out in ${choice.checkedOutAt}` };
  if (choice.remoteOnly) return { tone: "remote", text: "Only on origin" };
  return standing(choice);
}

/** What the Terminal header shows for its branch; `null` outside every repository. */
export function branchChipView(branch: TerminalBranch | null | undefined): BranchChipView | null {
  if (!branch) return null;
  const detached = !branch.name;
  const label = branch.name ?? branch.commit ?? "no commits";
  const badges: BranchBadge[] = [];
  if (branch.operation) {
    const text = OPERATIONS[branch.operation];
    badges.push({ kind: "operation", text, label: `${text}: waiting for you to continue or abort` });
  }
  if (branch.dirty && branch.added > 0) badges.push({ kind: "added", text: `+${branch.added}`, label: `${lines(branch.added)} added` });
  if (branch.dirty && branch.removed > 0) badges.push({ kind: "removed", text: `−${branch.removed}`, label: `${lines(branch.removed)} removed` });
  if (branch.upstreamGone) {
    badges.push({ kind: "gone", text: "gone", label: `${branch.upstream ?? "The upstream"} was deleted on the remote` });
  } else {
    if (branch.ahead > 0) badges.push({ kind: "ahead", text: `↑${branch.ahead}`, label: `${commits(branch.ahead)} to push` });
    if (branch.behind > 0) badges.push({ kind: "behind", text: `↓${branch.behind}`, label: `${commits(branch.behind)} to pull` });
  }
  if (branch.behindDefault > 0 && branch.defaultBranch) {
    badges.push({
      kind: "behindDefault",
      text: `${branch.defaultBranch} +${branch.behindDefault}`,
      label: `${commits(branch.behindDefault)} on origin/${branch.defaultBranch} not in this branch`,
    });
  }
  const head = detached ? `Detached at ${label}` : `On branch ${label}`;
  const tracking = branch.upstream && !branch.upstreamGone ? `, tracking ${branch.upstream}` : "";
  const changed = badges.filter((badge) => badge.kind === "added" || badge.kind === "removed").map((badge) => badge.label);
  const others = badges.filter((badge) => badge.kind !== "added" && badge.kind !== "removed").map((badge) => badge.label);
  const notes = [...(branch.dirty ? [changed.length ? `Uncommitted changes: ${changed.join(", ")}` : "Uncommitted changes"] : []), ...others];
  const summary = [head + tracking, ...notes].join("\n");
  return { label, detached, state: currentState(branch), badges, summary };
}

/** Whether a remote check can bring anything: the branch tracks `origin` or `origin` has a default. */
export const checksRemote = (branch: TerminalBranch | null | undefined) =>
  !!branch && (branch.upstream?.startsWith("origin/") === true || !!branch.defaultBranch);
