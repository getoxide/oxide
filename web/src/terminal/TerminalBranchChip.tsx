import { useRef, useState } from "react";
import { AlertIcon, GitBranchIcon, GitCommitIcon } from "@primer/octicons-react";
import { commands } from "../bindings";
import { BranchList } from "../pull-requests/BranchPicker";
import { Popover } from "../shared/Popover";
import { branchChipView, choiceState, type BranchChoice, type TerminalBranch } from "./branchChip";

/** The branch of the repository a Terminal is in, coloured by its state; a click lists the
 *  branches, each in the colour of its own state, and switches to the one chosen. What goes wrong
 *  is said in the list, beside what it is about, so another branch is one click away. */
export function TerminalBranchChip({
  branch,
  terminalId,
  disabled,
}: {
  branch: TerminalBranch | null;
  /** Core's id for the shell; `null` until it has started. */
  terminalId: number | null;
  /** A command runs: switching under it would change its files. */
  disabled?: boolean;
}) {
  const trigger = useRef<HTMLButtonElement>(null);
  const [choices, setChoices] = useState<BranchChoice[] | null>(null);
  const [open, setOpen] = useState(false);
  const [switching, setSwitching] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const view = branchChipView(branch);
  if (!view) return null;
  const Icon = view.detached ? GitCommitIcon : GitBranchIcon;

  const load = (id: number) =>
    void commands.terminalBranches(id).then((result) => {
      if (result.status === "ok") setChoices(result.data);
      else setError(result.error.message);
    });
  const toggle = () => {
    if (open) return setOpen(false);
    if (terminalId === null) return;
    setOpen(true);
    setChoices(null);
    setError(null);
    load(terminalId);
  };
  const choose = (name: string) => {
    if (terminalId === null || switching) return;
    if (name === branch?.name) return setOpen(false);
    setSwitching(name);
    setError(null);
    void commands.switchTerminalBranch(terminalId, name).then((result) => {
      setSwitching(null);
      if (result.status === "ok") {
        setOpen(false);
        trigger.current?.focus();
      } else {
        setError(result.error.message);
        load(terminalId);
      }
    });
  };
  const byName = new Map((choices ?? []).map((choice) => [choice.name, choice]));

  return (
    <>
      <button
        ref={trigger}
        type="button"
        className={`terminal-branch-chip tone-${view.state.tone}`}
        title={`${view.summary}\nClick to switch branch`}
        aria-label={`${view.summary}. Switch branch`}
        aria-haspopup="listbox"
        aria-expanded={open}
        disabled={disabled || terminalId === null}
        onClick={toggle}
      >
        <Icon size={12} aria-hidden="true" />
        <span className="terminal-branch-name mono" aria-hidden="true">{view.label}</span>
        {view.badges.map((badge) => (
          <span key={badge.kind} className={`terminal-branch-badge ${badge.kind}`} aria-hidden="true">
            {badge.text}
          </span>
        ))}
      </button>
      {open && (
        <Popover anchor={trigger} label="Switch branch" width={440} onClose={() => setOpen(false)}>
          <div className="terminal-branch-menu">
            {error && (
              <div className="terminal-branch-error" role="alert">
                <AlertIcon size={14} aria-hidden="true" />
                <p>{error}</p>
              </div>
            )}
            {switching && <p className="branch-list-empty" role="status">Switching to {switching}…</p>}
            {choices === null ? (
              !error && <p className="branch-list-empty">Loading branches…</p>
            ) : (
              <BranchList
                label="Switch branch"
                value={branch?.name ?? ""}
                branches={choices.map((choice) => choice.name)}
                describe={(name) => {
                  const state = choiceState(byName.get(name)!, branch);
                  return { text: state.text, blocked: state.blocked, className: `tone-${state.tone}` };
                }}
                onChoose={choose}
              />
            )}
          </div>
        </Popover>
      )}
    </>
  );
}
