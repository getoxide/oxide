import { useEffect, useRef, useState } from "react";
import { XIcon } from "@primer/octicons-react";
import { showContextMenu } from "../shared/ContextMenu";
import { TerminalAgentIcon } from "./agentIcons";

interface Props {
  /** The name shown: the Terminal's own, or the program it runs. */
  name: string;
  /** The Terminal's own name, kept in the tooltip while a program's name is shown. */
  baseName?: string;
  /**
   * The line above the name on a row of its own: its Project's name, or, outside every Project,
   * its folder (muted). Absent on a row inside a group.
   */
  context?: { text: string; muted: boolean; title?: string } | null;
  current: boolean;
  /** The row stands for the selected Terminal's Project, so it carries the accent. */
  accent?: boolean;
  /** The command the Terminal runs, or `null` when its shell is idle. */
  running: string | null;
  onSelect: () => void;
  onRename: (name: string) => void;
  /** New terminal here: in the same Project, or the same folder. */
  onNewTerminal?: () => void;
  onOpenFiles?: () => void;
  /** Its Project's folder is missing: New terminal here and Open Files show, disabled. */
  folderMissing?: boolean;
  /** Add as Project: offered outside every Project, in a Git repository. */
  onAddProject?: () => void;
  onClose: () => void;
}

/**
 * One Terminal in the sidebar. Its name is renamed in place, like a file in the Finder: a double
 * click, a Force Click on a Mac trackpad, or Rename on its menu turn the title into a field with
 * the name selected. Enter or leaving the field keeps the name, Escape restores it.
 */
export function TerminalRow({
  name, baseName, context = null, current, accent = false, running, onSelect, onRename, onNewTerminal, onOpenFiles, folderMissing = false, onAddProject, onClose,
}: Props) {
  const [editing, setEditing] = useState(false);
  const item = useRef<HTMLButtonElement>(null);
  const field = useRef<HTMLInputElement>(null);
  // Leaving with Escape must not let the blur that follows commit the draft.
  const cancelled = useRef(false);

  useEffect(() => {
    const element = item.current;
    if (!element) return;
    // WebKit's Force Click: keep the system's Look Up panel away and rename instead.
    const before = (event: Event) => event.preventDefault();
    const force = (event: Event) => {
      event.preventDefault();
      setEditing(true);
    };
    element.addEventListener("webkitmouseforcewillbegin", before);
    element.addEventListener("webkitmouseforcedown", force);
    return () => {
      element.removeEventListener("webkitmouseforcewillbegin", before);
      element.removeEventListener("webkitmouseforcedown", force);
    };
  }, [editing]);

  useEffect(() => {
    if (!editing) return;
    cancelled.current = false;
    field.current?.focus();
    field.current?.select();
  }, [editing]);

  const finish = (commit: boolean) => {
    const value = field.current?.value ?? name;
    setEditing(false);
    // Leaving the field unchanged names nothing: the shown name may be a running program's.
    if (commit && value.trim() !== name) onRename(value);
    requestAnimationFrame(() => item.current?.focus());
  };

  return (
    <li className={`terminal-row${context ? " two-line" : ""}${editing ? " renaming" : ""}`} data-selected={accent || undefined}
      onContextMenu={(event) => showContextMenu(event, [
        { label: "Rename", run: () => setEditing(true) },
        ...(onNewTerminal ? [{ label: "New terminal here", run: onNewTerminal, disabled: folderMissing }] : []),
        ...(onOpenFiles ? [{ label: "Open Files", run: onOpenFiles, disabled: folderMissing }] : []),
        ...(onAddProject ? [{ label: "Add as Project", run: onAddProject }] : []),
        { label: "Close terminal", run: onClose, separatorBefore: true },
      ])}>
      {editing ? (
        <div className="terminal-item terminal-item-editing">
          <TerminalAgentIcon command={running} size={13} />
          <input
            ref={field}
            className="terminal-rename-input"
            defaultValue={name}
            spellCheck={false}
            autoComplete="off"
            aria-label={`Rename ${name}`}
            onBlur={() => { if (!cancelled.current) finish(true); }}
            onKeyDown={(event) => {
              if (event.key === "Enter") { event.preventDefault(); finish(true); }
              if (event.key === "Escape") { event.preventDefault(); cancelled.current = true; finish(false); }
            }}
          />
        </div>
      ) : (
        <>
          <button
            ref={item}
            className="terminal-item"
            aria-current={current}
            title={`${name}${baseName && baseName !== name ? ` (${baseName})` : ""}${running ? ` — running ${running}` : ""}. Double-click or Force Click to rename.`}
            onClick={onSelect}
            onDoubleClick={(event) => {
              event.preventDefault();
              setEditing(true);
            }}
          >
            <TerminalAgentIcon command={running} size={13} />
            <span className="terminal-item-text">
              {context && <span className={`terminal-item-context${context.muted ? " muted" : ""}`} title={context.title}>{context.text}</span>}
              <span className="terminal-item-title">{name}</span>
            </span>
            {running && <span className="terminal-tab-running" aria-label="Command running" />}
          </button>
          <button className="row-action" onClick={onClose} aria-label={`Close ${name}`} title="Close terminal">
            <XIcon size={12} />
          </button>
        </>
      )}
    </li>
  );
}
