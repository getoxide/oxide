import { describe, expect, it } from "vitest";
import { branchChipView, checksRemote, choiceState, currentState, type BranchChoice, type TerminalBranch } from "./branchChip";

const clean: TerminalBranch = {
  name: "feat/x",
  commit: "abc1234",
  defaultBranch: "main",
  upstream: "origin/feat/x",
  upstreamGone: false,
  ahead: 0,
  behind: 0,
  behindDefault: 0,
  dirty: false,
  added: 0,
  removed: 0,
  operation: null,
  onGithub: true,
};
const choice = (name: string, more: Partial<BranchChoice> = {}): BranchChoice => ({
  name, upstream: `origin/${name}`, remoteOnly: false, upstreamGone: false, ahead: 0, behind: 0, checkedOutAt: null, ...more,
});

describe("branchChipView", () => {
  it("shows nothing outside a repository", () => {
    expect(branchChipView(null)).toBeNull();
  });

  it("names a clean branch with no badges", () => {
    const view = branchChipView(clean)!;
    expect(view).toMatchObject({ label: "feat/x", detached: false, badges: [], state: { tone: "clean" } });
    expect(view.summary).toBe("On branch feat/x, tracking origin/feat/x");
  });

  it("shows the commit while HEAD is detached", () => {
    const view = branchChipView({ ...clean, name: null, upstream: null })!;
    expect(view).toMatchObject({ label: "abc1234", detached: true });
    expect(view.summary).toBe("Detached at abc1234");
  });

  it("orders an operation, then ahead and behind; changes colour the name instead of a badge", () => {
    const view = branchChipView({ ...clean, operation: "rebase", dirty: true, ahead: 2, behind: 1, behindDefault: 3 })!;
    expect(view.badges.map((b) => b.text)).toEqual(["Rebasing", "↑2", "↓1", "main +3"]);
    expect(view.summary).toContain("Uncommitted changes");
    expect(view.summary).toContain("2 commits to push");
    expect(view.summary).toContain("1 commit to pull");
    expect(view.summary).toContain("3 commits on origin/main not in this branch");
  });

  it("says a deleted upstream is gone instead of counting against it", () => {
    const view = branchChipView({ ...clean, upstreamGone: true })!;
    expect(view.badges.map((b) => b.kind)).toEqual(["gone"]);
    expect(view.summary).toBe("On branch feat/x\norigin/feat/x was deleted on the remote");
  });
});

describe("uncommitted lines", () => {
  it("shows the lines to commit after the name, added then removed, and spells them out", () => {
    const view = branchChipView({ ...clean, dirty: true, added: 12, removed: 1, ahead: 2 })!;
    expect(view.badges.map((b) => [b.kind, b.text])).toEqual([["added", "+12"], ["removed", "−1"], ["ahead", "↑2"]]);
    expect(view.summary).toBe("On branch feat/x, tracking origin/feat/x\nUncommitted changes: 12 lines added, 1 line removed\n2 commits to push");
  });

  it("shows no count for changes without lines, such as a binary file", () => {
    const view = branchChipView({ ...clean, dirty: true })!;
    expect(view.badges).toEqual([]);
    expect(view.summary).toContain("Uncommitted changes");
  });
});

describe("branch states", () => {
  it("picks one tone for the checked-out branch: a waiting command, then changes, then upstream", () => {
    expect(currentState({ ...clean, operation: "merge", dirty: true }).tone).toBe("operation");
    expect(currentState({ ...clean, dirty: true, behind: 2 })).toEqual({ tone: "dirty", text: "Uncommitted changes" });
    expect(currentState({ ...clean, dirty: true, added: 12, removed: 3 })).toEqual({ tone: "dirty", text: "+12 −3 uncommitted" });
    expect(currentState({ ...clean, dirty: true, added: 4 })).toEqual({ tone: "dirty", text: "+4 uncommitted" });
    expect(currentState({ ...clean, behind: 2, ahead: 1 })).toEqual({ tone: "behind", text: "↓2 to pull, ↑1 to push" });
    expect(currentState({ ...clean, ahead: 1 })).toEqual({ tone: "ahead", text: "↑1 to push" });
    expect(currentState({ ...clean, upstreamGone: true }).tone).toBe("gone");
    expect(currentState({ ...clean, upstream: null })).toEqual({ tone: "local", text: "Not on origin" });
    expect(currentState(clean)).toEqual({ tone: "clean", text: "Up to date" });
  });

  it("gives each listed branch the same tone, and the checked-out one its full state", () => {
    expect(choiceState(choice("feat/x"), { ...clean, dirty: true }).tone).toBe("dirty");
    expect(choiceState(choice("other", { behind: 3 }), clean)).toEqual({ tone: "behind", text: "↓3 to pull" });
    expect(choiceState(choice("only", { remoteOnly: true, upstream: null }), clean)).toEqual({ tone: "remote", text: "Only on origin" });
    expect(choiceState(choice("old", { upstreamGone: true }), clean).tone).toBe("gone");
    expect(choiceState(choice("draft", { upstream: null }), null).tone).toBe("local");
    expect(choiceState(choice("busy", { checkedOutAt: "/w/busy" }), clean)).toEqual({
      tone: "elsewhere", text: "Open in another folder", blocked: "Checked out in /w/busy",
    });
  });
});

describe("checksRemote", () => {
  it("checks a branch that tracks origin or has a default to compare with", () => {
    expect(checksRemote(clean)).toBe(true);
    expect(checksRemote({ ...clean, upstream: null })).toBe(true);
    expect(checksRemote({ ...clean, upstream: "fork/x", defaultBranch: null })).toBe(false);
    expect(checksRemote(null)).toBe(false);
  });
});
