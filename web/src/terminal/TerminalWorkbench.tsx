import { readJson, storageKeys, writeJson } from "../shared/storage";
import {
  Fragment,
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type ReactNode,
} from "react";
import { Channel } from "../shared/ipc";
import { XIcon, SquareFillIcon } from "@primer/octicons-react";
import { TerminalAgentIcon } from "./agentIcons";
import {
  TerminalCommandBlock,
  type TerminalBlock as Block,
} from "./TerminalCommandBlock";
import { TerminalInput, type TerminalInputHandle } from "./TerminalInput";
import { readablePath } from "./headerLines";
import { commands, type TerminalBranch_Deserialize, type TerminalPlace_Deserialize } from "../bindings";
import { checksRemote, type TerminalBranch } from "./branchChip";
import { TerminalBranchChip } from "./TerminalBranchChip";
import type { TerminalPlace } from "./terminalTabs";
import { BlockParser, type CommandHistory } from "./terminalBlocks";
import { takeQueuedOutput } from "./terminalOutput";
import { useTerminalTransfer } from "./useTerminalTransfer";
import { useRunningIndicator } from "./runningIndicator";
import { changeDirectoryLine, readTerminalSession, writeTerminalSession } from "../shared/session";
import { formatAccelerator, showContextMenu } from "../shared/ContextMenu";
import { copyTextToClipboard, currentPlatform } from "../shared/platform";
import "@xterm/xterm/css/xterm.css";

interface Props {
  /** The Project whose folder the shell starts in, or `null` for the home folder. */
  projectId: number | null;
  /** That folder, shown until the shell reports one; `null` for the home folder. */
  rootPath: string | null;
  /** A folder the new shell moves to with a typed `cd` (a Terminal opened beside a projectless one). */
  startFolder?: string | null;
  /** Each place Core reports for the shell: at start, then whenever its folder or Project changes. */
  onPlaceChange?: (place: TerminalPlace) => void;
  /** Core's id for the shell once it has started, which Add as Project names. */
  onShellStart?: (terminalId: number) => void;
  contextKey: string;
  visible: boolean;
  /** The command a Command block is running, or `null` when the shell is idle. */
  onRunningChange?: (command: string | null) => void;
  /** Opens another Terminal tab in the same Project. */
  onNewTerminal?: () => void;
  /** Shown at the right end of the header, where the host puts its Maximize/Restore control. */
  headerAction?: ReactNode;
}
const isWindows = () => currentPlatform() === "windows";
const OUTPUT_LIMIT = 256 * 1024;
/** Queued output past which it is handled at once instead of on the next frame: a hidden window
 *  draws no frames, and a program keeps writing meanwhile. */
const QUEUED_OUTPUT_LIMIT = 1024 * 1024;
const now = () => Date.now();
/** How often a visible Terminal asks `origin` whether its branch or the default branch moved. */
export const REMOTE_CHECK_MS = 5 * 60 * 1000;

function loadHistory(key: string): CommandHistory[] {
  const value = readJson(storageKeys.terminalHistory(key));
  return Array.isArray(value)
    ? value
        .filter(
          (v): v is CommandHistory =>
            typeof v?.command === "string" && typeof v?.at === "number",
        )
        .slice(-300)
    : [];
}

export function TerminalWorkbench({
  projectId,
  rootPath,
  startFolder = null,
  onPlaceChange,
  onShellStart,
  contextKey,
  visible,
  onRunningChange,
  onNewTerminal,
  headerAction,
}: Props) {
  // The last session's blocks and folder, when session restore is on (read once per Terminal).
  const [restored] = useState(() => readTerminalSession(contextKey));
  const [blocks, setBlocks] = useState<Block[]>(() =>
    (restored?.blocks ?? []).map((block) => ({
      ...block,
      token: crypto.randomUUID(),
      outputOffset: 0,
      started: true,
      ended: true,
      truncated: false,
      restored: true,
    })),
  );
  // The shell's folder as an absolute path, for the next session; the header shows `cwd`.
  const shellCwd = useRef<string | null>(restored?.cwd ?? null);
  const restoreCwd = useRef<string | null>(restored?.cwd ?? startFolder);
  const [history, setHistory] = useState<CommandHistory[]>(() =>
    loadHistory(contextKey),
  );
  const [sessionId, setSessionId] = useState<number | null>(null);
  // The shell Core started (zsh, bash or PowerShell); a generic name until it answers.
  const [shellName, setShellName] = useState(isWindows() ? "PowerShell" : "Shell");
  const [error, setError] = useState<string | null>(null);
  const [closed, setClosed] = useState(false);
  const [generation, setGeneration] = useState(0);
  const [branch, setBranch] = useState<TerminalBranch | null>(null);
  const canCheckRemote = checksRemote(branch);
  const [cwd, setCwd] = useState(readablePath(restored?.cwd ?? startFolder ?? rootPath ?? "~"));
  const reportPlace = useRef(onPlaceChange);
  useEffect(() => { reportPlace.current = onPlaceChange; });
  const reportStart = useRef(onShellStart);
  useEffect(() => { reportStart.current = onShellStart; });
  const [fullscreen, setFullscreen] = useState<string | null>(null);
  const launched = useRef(new Set<string>());
  // Read when a shell starts: the Terminal's Project can change while its shell runs, and only an
  // explicit restart starts a new one.
  const projectRef = useRef(projectId);
  useLayoutEffect(() => { projectRef.current = projectId; });
  const [running, setRunning] = useState(false);
  // Interrupt replaces the command line only once a command has run past the indicator delay.
  const showRunning = useRunningIndicator(running);
  const activeBlock = useRef<string | null>(null);
  const runningCommand = useRef("");
  const [runningText, setRunningText] = useState("");
  const reportRunning = useRef(onRunningChange);
  useEffect(() => { reportRunning.current = onRunningChange; });
  useEffect(() => { reportRunning.current?.(showRunning ? runningCommand.current : null); }, [showRunning]);
  const composer = useRef<TerminalInputHandle>(null);
  // Read by the output listener, which lives as long as the shell and would otherwise keep the
  // visibility the Terminal had when the shell started.
  const visibleRef = useRef(visible);
  useLayoutEffect(() => { visibleRef.current = visible; });
  const bottom = useRef<HTMLDivElement>(null);
  const scroll = useRef<HTMLDivElement>(null);
  const following = useRef(true);
  const lastScrollTop = useRef(0);
  const runRef = useRef<(command: string) => void>(() => {});
  const alive = useRef(true);
  useEffect(() => {
    alive.current = true;
    return () => { alive.current = false; };
  }, []);
  const host = useRef<HTMLElement>(null);
  const pasteActive = useRef<((text: string) => void) | null>(null);
  const onPasteReady = useCallback((paste: ((text: string) => void) | null) => { pasteActive.current = paste; }, []);
  const transfer = useTerminalTransfer(host, visible && !closed && sessionId !== null, (text) => {
    if (running) pasteActive.current?.(text);
    else composer.current?.insert(text);
  });

  useEffect(() => {
    let active = true;
    let id: number | null = null;
    let frame: number | null = null;
    const pending: Uint8Array[] = [];
    let pendingBytes = 0;
    const decoder = new TextDecoder();
    const parser = new BlockParser();
    let inCommand = false;
    let probeBuffer = "";
    const windows = isWindows();
    const pendingReplies: string[] = [];
    const reply = (text: string) => {
      if (id === null) pendingReplies.push(text);
      else void commands.writeTerminal(id, [...new TextEncoder().encode(text)]);
    };
    const channel = new Channel<number[]>();
    const branches = new Channel<TerminalBranch_Deserialize | null>();
    branches.onmessage = (next) => {
      if (active) setBranch(next ?? null);
    };
    const places = new Channel<TerminalPlace_Deserialize>();
    places.onmessage = (place) => {
      if (active) reportPlace.current?.({ folder: place.folder, projectId: place.projectId ?? null, repository: place.repository ?? null });
    };
    const flush = () => {
      frame = null;
      pendingBytes = 0;
      const events = parser.push(
        decoder.decode(takeQueuedOutput(pending), { stream: true }),
      );
      if (active) {
        for (const event of events) {
          // ConPTY asks for the cursor position at startup and waits for the answer. A POSIX shell
          // never needs one, and an answer would land in its line editor as typed text.
          if (event.type === "output" && !inCommand && windows) {
            probeBuffer += event.text;
            while (probeBuffer.includes("\x1b[6n")) {
              reply("\x1b[1;1R");
              probeBuffer = probeBuffer.slice(
                probeBuffer.indexOf("\x1b[6n") + 4,
              );
            }
            probeBuffer = probeBuffer.slice(-16);
          }
          if (event.type === "closed") {
            setClosed(true);
            setRunning(false);
            activeBlock.current = null;
            setBlocks((old) =>
              old.map((b) => (b.ended ? b : { ...b, ended: true, completedAt: Date.now() })),
            );
          }
          if (event.type === "start" && activeBlock.current === event.token) {
            inCommand = true;
            setBlocks((old) =>
              old.map((b) =>
                b.token === event.token ? { ...b, started: true, at: Date.now() } : b,
              ),
            );
          }
          if (event.type === "output" && activeBlock.current) {
            const token = activeBlock.current;
            setBlocks((old) =>
              old.map((b) => {
                if (b.token !== token || !b.started || b.ended) return b;
                const output = b.output + event.text;
                return {
                  ...b,
                  output: output.slice(-OUTPUT_LIMIT),
                  outputOffset:
                    b.outputOffset + Math.max(0, output.length - OUTPUT_LIMIT),
                  truncated: b.truncated || output.length > OUTPUT_LIMIT,
                };
              }),
            );
          }
          if (event.type === "end" && activeBlock.current === event.token) {
            setBlocks((old) =>
              old.map((b) =>
                b.token === event.token
                  ? { ...b, ended: true, exitCode: event.exitCode, completedAt: Date.now() }
                  : b,
              ),
            );
            if (event.cwd) {
              shellCwd.current = event.cwd;
              setCwd(readablePath(event.cwd));
            }
            setHistory((old) =>
              old.map((h, index) =>
                index === old.length - 1
                  ? { ...h, exitCode: event.exitCode }
                  : h,
              ),
            );
            activeBlock.current = null;
            setRunning(false);
            inCommand = false;
            if (visibleRef.current) requestAnimationFrame(() => composer.current?.focus());
          }
        }
      }
    };
    channel.onmessage = (bytes) => {
      pending.push(new Uint8Array(bytes));
      pendingBytes += bytes.length;
      if (pendingBytes >= QUEUED_OUTPUT_LIMIT) {
        if (frame !== null) cancelAnimationFrame(frame);
        flush();
      } else if (frame === null) frame = requestAnimationFrame(flush);
    };
    void commands
      .startBlockTerminal(projectRef.current, channel, places, branches)
      .then(async (result) => {
        if (result.status === "error") throw new Error(result.error.message);
        id = result.data.id;
        if (!active) {
          await commands.closeTerminal(id);
          return;
        }
        setSessionId(id);
        reportStart.current?.(id);
        if (result.data.shell) setShellName(result.data.shell);
        // A restored Terminal's new shell moves to the folder the old one was in, before any block.
        if (restoreCwd.current) {
          const line = changeDirectoryLine(restoreCwd.current, isWindows());
          restoreCwd.current = null;
          void commands.writeTerminal(id, [...new TextEncoder().encode(line)]);
        }
        setClosed(false);
        setError(null);
        for (const text of pendingReplies) reply(text);
      })
      .catch((e: Error) => {
        if (active) setError(e.message);
      });
    return () => {
      active = false;
      if (frame !== null) cancelAnimationFrame(frame);
      if (id !== null) void commands.closeTerminal(id);
    };
    // A mode switch or a change of Project must never start a new shell.
  }, [generation]);

  // While it is on screen, a Terminal asks `origin` now and then whether there is something to
  // fetch; Core fetches only for a Project the user has acted in, and the branch follows by itself.
  useEffect(() => {
    if (!visible || closed || sessionId === null || !canCheckRemote) return;
    // A window out of sight asks nothing: each check may prompt an SSH agent.
    const check = () => {
      if (document.visibilityState !== "hidden") void commands.checkTerminalBranchRemote(sessionId);
    };
    check();
    const timer = window.setInterval(check, REMOTE_CHECK_MS);
    return () => window.clearInterval(timer);
  }, [visible, closed, sessionId, canCheckRemote]);

  useEffect(() => {
    writeJson(storageKeys.terminalHistory(contextKey), history);
  }, [history, contextKey]);
  // Saved for session restore a moment after output settles, and when the window goes away.
  useEffect(() => {
    const save = () => writeTerminalSession(contextKey, {
      cwd: shellCwd.current,
      blocks: blocks.filter((block) => block.started).map((block) => ({
        command: block.command,
        output: block.output,
        exitCode: block.ended ? block.exitCode : null,
        at: block.at,
        completedAt: block.completedAt ?? Date.now(),
      })),
    });
    const timer = window.setTimeout(save, 500);
    window.addEventListener("pagehide", save);
    return () => {
      clearTimeout(timer);
      window.removeEventListener("pagehide", save);
    };
  }, [blocks, cwd, contextKey]);
  // Following output means staying pinned to the bottom whatever grows or shrinks: a block's
  // height changes only after xterm has parsed its bytes, and the Interrupt bar takes room from
  // the scroll area when it appears. Only the reader scrolling up stops it (see onScroll).
  // Re-observe when blocks are replaced, not only added: a clear and a new command keep the count.
  const blockKeys = blocks.map((block) => block.token).join(" ");
  const pin = useCallback(() => {
    const el = scroll.current;
    if (el && following.current) el.scrollTop = el.scrollHeight;
  }, []);
  useEffect(() => {
    if (visible) pin();
  }, [blocks, visible, pin]);
  useEffect(() => {
    const el = scroll.current;
    if (!el || typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(() => { if (visibleRef.current) pin(); });
    observer.observe(el);
    for (const child of Array.from(el.children)) observer.observe(child);
    return () => observer.disconnect();
  }, [blockKeys, pin]);

  const write = useCallback(
    async (text: string) => {
      if (sessionId === null) return;
      try {
        const result = await commands.writeTerminal(sessionId, [
          ...new TextEncoder().encode(text),
        ]);
        if (result.status === "error") setError(result.error.message);
      } catch (e) {
        setError(e instanceof Error ? e.message : String(e));
      }
    },
    [sessionId],
  );
  const clearTerminal = useCallback(() => {
    if (running) return;
    setBlocks([]);
    launched.current.clear();
    setFullscreen(null);
    composer.current?.clear();
    setError(null);
  }, [running]);

  const pasteFromClipboard = useCallback(async () => {
    try {
      const text = await navigator.clipboard?.readText?.();
      if (!text) return;
      if (running) pasteActive.current?.(text);
      else composer.current?.insert(text);
    } catch {
      // Clipboard read may be denied by the environment.
    }
  }, [running]);

  function run(command: string) {
    if (
      !command.trim() ||
      running ||
      closed ||
      sessionId === null ||
      activeBlock.current
    )
      return false;
    if (/^(clear|cls|clear-host)\s*$/i.test(command.trim())) {
      clearTerminal();
      return true;
    }
    const token = crypto.randomUUID();
    setFullscreen(null);
    const block: Block = {
      token,
      command,
      output: "",
      outputOffset: 0,
      at: now(),
      exitCode: null,
      started: false,
      ended: false,
      truncated: false,
    };
    activeBlock.current = token;
    runningCommand.current = command;
    setRunningText(command);
    setRunning(true);
    composer.current?.clear();
    setError(null);
    following.current = true;
    setBlocks((old) => [...old.slice(-23), block]);
    setHistory((old) =>
      [...old, { command, at: block.at, exitCode: null }].slice(-300),
    );
    return true;
  }

  function launch(block: Block, rows: number, cols: number) {
    if (sessionId === null || launched.current.has(block.token)) return;
    launched.current.add(block.token);
    void (async () => {
      const resized = await commands.resizeTerminal(sessionId, rows, cols);
      if (resized.status === "error") throw new Error(resized.error.message);
      const result = await commands.runTerminalBlock(
        sessionId,
        block.command,
        block.token,
      );
      if (result.status === "error") throw new Error(result.error.message);
    })().catch((error: Error) => {
      setError(error.message);
      setRunning(false);
      activeBlock.current = null;
      setBlocks((old) =>
        old.map((b) => (b.token === block.token ? { ...b, ended: true, completedAt: Date.now() } : b)),
      );
    });
  }

  useLayoutEffect(() => {
    runRef.current = run;
  });
  useEffect(() => {
    if (!visible) return;
    if (!running) composer.current?.focus();
    const key = (event: KeyboardEvent) => {
      if (event.target instanceof Node && !host.current?.contains(event.target)) return;
      if (!running && event.ctrlKey && event.key.toLowerCase() === "l") {
        event.preventDefault();
        runRef.current("clear");
      }
      if (
        !running &&
        (event.ctrlKey || event.metaKey) &&
        event.key.toLowerCase() === "r"
      ) {
        event.preventDefault();
        composer.current?.history();
      }
    };
    window.addEventListener("keydown", key);
    return () => window.removeEventListener("keydown", key);
  }, [visible, running]);
  const interrupting = running && (showRunning || Boolean(fullscreen));
  return (
    <main
      className="terminal-workbench"
      ref={host}
      data-dragging={transfer.dragging || undefined}
      aria-label="Terminal workbench"
      hidden={!visible}
      data-fullscreen={running && fullscreen !== null ? "true" : undefined}
      onContextMenu={(event) => {
        if ((event.target as HTMLElement | null)?.closest?.(".terminal-command-block")) return;
        const selectedText = window.getSelection()?.toString() ?? "";
        showContextMenu(
          event,
          [
            ...(selectedText ? [{ label: "Copy", hint: formatAccelerator("Mod+C"), run: () => copyTextToClipboard(selectedText) }] : []),
            { label: "Paste", hint: formatAccelerator("Mod+V"), disabled: closed || sessionId === null, run: () => void pasteFromClipboard() },
            { label: "Clear terminal", disabled: running || blocks.length === 0, run: clearTerminal, separatorBefore: true },
            ...(onNewTerminal ? [{ label: "New terminal", run: onNewTerminal }] : []),
          ],
          { replaceEdit: true },
        );
      }}
    >
      <header className="workbench-terminal-header">
        <TerminalAgentIcon command={running ? runningText : null} size={16} />
        <strong>{shellName}</strong>
        <span className="mono" title={cwd}>
          {cwd}
        </span>
        <TerminalBranchChip branch={branch} terminalId={sessionId} disabled={running || closed} />
        {headerAction && <span className="workbench-terminal-actions">{headerAction}</span>}
      </header>
      <div
        className="terminal-block-scroll"
        ref={scroll}
        onScroll={() => {
          const el = scroll.current;
          if (!el) return;
          const distance = el.scrollHeight - el.scrollTop - el.clientHeight;
          // Moving away from the bottom is the reader's doing; growth never moves scrollTop.
          if (el.scrollTop < lastScrollTop.current && distance > 4) following.current = false;
          else if (distance < 24) following.current = true;
          lastScrollTop.current = el.scrollTop;
        }}
      >
        {blocks.map((block, index) => (
          <Fragment key={block.token}>
          <TerminalCommandBlock
            onPasteReady={onPasteReady}
            block={block}
            active={!block.ended}
            visible={visible}
            onInput={(data) => void write(data)}
            onReady={(rows, cols) => launch(block, rows, cols)}
            onScreen={(screen) =>
              setFullscreen((old) =>
                screen ? block.token : old === block.token ? null : old,
              )
            }
            onResize={(rows, cols) => {
              if (sessionId !== null && !block.ended)
                void commands.resizeTerminal(sessionId, rows, cols);
            }}
            canPaste={!closed && sessionId !== null}
            canClear={!running}
            onPaste={() => void pasteFromClipboard()}
            onClear={clearTerminal}
            onNewTerminal={onNewTerminal}
          />
          {block.restored && !blocks[index + 1]?.restored && (
            <div className="terminal-session-divider" role="separator" aria-label="Restored from the last session">
              <span>Restored session</span>
            </div>
          )}
          </Fragment>
        ))}
        <div ref={bottom} />
      </div>
      {transfer.dragging && <div className="terminal-drop-hint">Drop files to insert their paths</div>}
      {error && (
        <div className="editor-error" role="alert">
          {error}
          <button
            className="icon-btn sm"
            aria-label="Dismiss terminal error"
            onClick={() => setError(null)}
          >
            <XIcon size={14} />
          </button>
        </div>
      )}
      {closed && (
        <div className="terminal-shell-closed" role="status">
          Shell exited.{" "}
          <button
            className="btn sm"
            onClick={() => {
              setSessionId(null);
              setBranch(null);
              shellCwd.current = null;
              setCwd(readablePath(rootPath ?? "~"));
              setGeneration((n) => n + 1);
            }}
          >
            Start a new shell
          </button>
        </div>
      )}
      {interrupting && !fullscreen && (
        <div className="terminal-running-bar">
          <span className="terminal-block-spinner" role="img" aria-label="Running" />
          <span className="terminal-running-label">Running</span>
          <code className="terminal-running-command" title={runningText}>{runningText}</code>
          <button
            className="terminal-interrupt"
            onClick={() => {
              if (sessionId !== null) void commands.interruptTerminal(sessionId);
            }}
            aria-label="Interrupt command"
          >
            <SquareFillIcon size={12} /> Interrupt
          </button>
        </div>
      )}
      {/* Hidden, not unmounted, while a command runs: what was typed meanwhile is still there after. */}
      <TerminalInput
        ref={composer}
        history={history}
        sessionId={sessionId}
        disabled={closed || sessionId === null}
        hidden={interrupting}
        visible={visible && !interrupting}
        fresh={blocks.length === 0}
        onRun={run}
      />
    </main>
  );
}
