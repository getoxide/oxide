import { lazy, Suspense, useCallback, useEffect, useImperativeHandle, useLayoutEffect, useRef, useState, type ComponentProps, type CSSProperties, type Ref } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import {
  ArrowLeftIcon,
  ScreenFullIcon,
  ScreenNormalIcon,
  GearIcon,
  GitPullRequestIcon,
  IssueOpenedIcon,
  PlusIcon,
  RepoIcon,
  SidebarExpandIcon,
  TerminalIcon,
  type Icon,
} from "@primer/octicons-react";
import { commands, type Project } from "./bindings";
import { Skeleton } from "./shared/Skeleton";
import { ContextMenu, showContextMenu } from "./shared/ContextMenu";
import { copyTextToClipboard, currentPlatform, revealInFileManagerLabel } from "./shared/platform";
import { Collapsible } from "./shared/Collapsible";
import { LinkConfirmDialog } from "./shared/LinkConfirmDialog";
import { QuitDialog } from "./shared/QuitDialog";
import { NewTerminalPicker } from "./projects/NewTerminalPicker";
import { SettingsView } from "./settings/SettingsView";
import { ResizeHandle } from "./shared/ResizeHandle";
import { UpdateButton } from "./updates/UpdateButton";
import { readJson, storageKeys, writeJson } from "./shared/storage";
import { workspaceLayout } from "./shared/panelLayout";
import { preloadGithub } from "./shared/githubQueries";
import {
  NARROW_CENTRE, centreSplit, layoutOf, maximizeHalf, parseLayouts, restoreSplit, setDivider, shownHalf, splitMode, visibleMode,
  type Half, type ProjectLayouts,
} from "./shared/splitLayout";
import { useElementSize, usePanelSize } from "./shared/usePanelSize";
import { displayPath, readablePath } from "./terminal/headerLines";
import { runEditCommand, type EditCommand } from "./terminal/editCommand";
import { TerminalWorkbench } from "./terminal/TerminalWorkbench";
import { TerminalRow } from "./terminal/TerminalRow";
import {
  closeTerminal, openTerminal, renameTerminal, selectTerminal, setPlace, setRunning, terminalTitle,
  emptyTerminals, type TerminalPlace, type TerminalTab, type Terminals,
} from "./terminal/terminalTabs";
import { sidebarEntries, sidebarOrder, type SidebarEntry } from "./terminal/sidebarEntries";
import type { CodeOpenRequest } from "./editor/codeOpen";
import { forgetTerminalSession, readSession, terminalKey, writeSession } from "./shared/session";
import {
  DEFAULT_SHORTCUTS,
  formatShortcut,
  isTerminalFocused,
  loadShortcutOverrides,
  matchesShortcut,
  shouldDispatchShortcut,
  titleWithShortcut,
  useShortcuts,
  type ResolvedShortcuts,
  type ShortcutActionId,
} from "./shared/shortcuts";

const platform = currentPlatform();
const isMac = platform === "macos";
const isWindows = platform === "windows";

const CodeWorkbench = lazy(() => import("./editor/CodeWorkbench").then((module) => ({ default: module.CodeWorkbench })));
const FilesPanel = lazy(() => import("./editor/FilesPanel").then((module) => ({ default: module.FilesPanel })));
const PullRequestPanel = lazy(() =>
  import("./pull-requests/PullRequestPanel").then((module) => ({ default: module.PullRequestPanel })),
);
const IssuesSurface = lazy(() =>
  import("./issues/IssuesSurface").then((module) => ({ default: module.IssuesSurface })),
);

const TOOL_TABS: { name: string; Icon: Icon }[] = [
  { name: "Issues", Icon: IssueOpenedIcon },
  { name: "Pull request", Icon: GitPullRequestIcon },
];

const errorText = (cause: unknown) => (cause instanceof Error ? cause.message : String(cause));

export function App() {
  const [showSidebar, setShowSidebar] = useState(true);
  const [showTools, setShowTools] = useState(false);
  const [showSettings, setShowSettings] = useState(false);
  const [activeTool, setActiveTool] = useState("Issues");
  const [visitedTools, setVisitedTools] = useState<Record<string, boolean>>({});
  const [toolReset, setToolReset] = useState<Record<string, number>>({});
  const [projects, setProjects] = useState<Project[] | null>(null);
  // With session restore on, the Terminals, Code workspaces and halves of the last session.
  const [session] = useState(readSession);
  // With nothing to restore, one Terminal opens on the home folder, so the user can start typing.
  const [terminals, setTerminals] = useState<Terminals>(() => session?.terminals ?? openTerminal(emptyTerminals, null));
  const [openError, setOpenError] = useState<string | null>(null);
  const [codeRequest, setCodeRequest] = useState<(CodeOpenRequest & { projectId: number }) | null>(null);
  // A restored Code workspace reopens its own files and then reports them, which shows the Code half.
  const [codeProjects, setCodeProjects] = useState<number[]>(() => session?.code ?? []);
  // Projects whose Code half is open; a Project's Code workspace stays mounted either way.
  const [codeShown, setCodeShown] = useState<Record<number, boolean>>({});
  const filesSeen = useRef(new Set<number>());
  // Core's id for each Terminal's shell, which Add as Project names (ADR-0016: ids, never paths).
  const shellIds = useRef(new Map<number, number>());
  // Whether the sidebar shows the Files view (of the selected Terminal's Project) instead of the Terminals view. Not persisted.
  const [filesOpen, setFilesOpen] = useState(false);

  const codeSequence = useRef(0);
  const overlays = useRef<WorkspaceOverlaysHandle>(null);
  const bodyRef = useRef<HTMLDivElement>(null);
  const bodySize = useElementSize(bodyRef, { width: window.innerWidth, height: window.innerHeight - 44 });
  const sidebarSize = usePanelSize("sidebar");
  const toolsSize = usePanelSize("tools");
  // Divider and maximized half per Project, kept in the webview like the other panel sizes.
  const [layouts, setLayouts] = useState<ProjectLayouts>(() => parseLayouts(readJson(storageKeys.splitLayouts)));
  const [dragDivider, setDragDivider] = useState<number | null>(null);
  useEffect(() => { writeJson(storageKeys.splitLayouts, layouts); }, [layouts]);
  // The half each Project chose last (Code after opening a file, Terminal after choosing a Terminal).
  const [lastHalf, setLastHalf] = useState<Record<number, Half>>(() => session?.lastHalf ?? {});
  // Folded groups in the Terminals view, by Project; groups start unfolded.
  const [folded, setFolded] = useState<number[]>(() => session?.folded ?? []);
  const fold = useCallback((projectId: number, folding: boolean) => {
    setFolded((previous) => folding ? [...previous.filter((id) => id !== projectId), projectId] : previous.filter((id) => id !== projectId));
  }, []);
  const chooseHalf = useCallback((projectId: number, half: Half) => {
    setLastHalf((previous) => previous[projectId] === half ? previous : { ...previous, [projectId]: half });
  }, []);
  const centreRef = useRef<HTMLDivElement>(null);
  const codeHalfRef = useRef<HTMLDivElement>(null);
  // Opening a file moves focus into the Code half, after it has been shown.
  useEffect(() => { if (codeRequest) codeHalfRef.current?.focus(); }, [codeRequest]);
  const centreSize = useElementSize(centreRef, { width: window.innerWidth, height: window.innerHeight - 44 });

  const onProjectsScanned = useCallback((next: Project[]) => {
    setProjects((previous) => previous && previous.length === next.length && previous.every((project, index) => {
      const other = next[index];
      return project.id === other.id && project.name === other.name && project.path === other.path &&
        project.hidden === other.hidden && project.missing === other.missing && project.lastUsed === other.lastUsed;
    }) ? previous : next);
  }, []);

  useEffect(() => {
    void (async () => {
      try {
        const known = await commands.listProjects();
        if (known.status === "ok") setProjects(known.data);
        else setOpenError(known.error.message);
        const scanned = await commands.rescanProjects();
        if (scanned.status === "ok") setProjects(scanned.data);
        else setOpenError(scanned.error.message);
      } catch (cause) {
        setOpenError(errorText(cause));
      }
    })();
  }, []);

  // The selected Terminal, and its Project: the Files view, Code workspace, Issues and Pull request follow it.
  const selectedTab = terminals.tabs.find((tab) => tab.id === terminals.selectedId) ?? null;
  const selectedProject = projects?.find((project) => project.id === selectedTab?.projectId && !project.hidden) ?? null;
  const entries = sidebarEntries(terminals.tabs, projects ?? []);
  // A folded group unfolds when one of its Terminals gets selected, so the selection is never hidden.
  const selection = `${selectedTab?.id ?? null}:${selectedProject?.id ?? null}`;
  const [seenSelection, setSeenSelection] = useState(selection);
  if (seenSelection !== selection) {
    setSeenSelection(selection);
    if (selectedProject && folded.includes(selectedProject.id)) setFolded(folded.filter((id) => id !== selectedProject.id));
  }

  // Warm the selected Project's GitHub Surfaces in the background, on launch and on every switch.
  // A missing folder has no repository to ask about.
  const preloadId = selectedProject && !selectedProject.missing ? selectedProject.id : null;
  useEffect(() => {
    if (preloadId !== null) void preloadGithub(preloadId);
  }, [preloadId]);

  const layout = workspaceLayout(bodySize.width, {
    sidebar: sidebarSize.preferred, tools: toolsSize.preferred,
  }, showTools && !showSettings, { sidebarVisible: showSidebar, priority: "tools", maximized: false });
  const dockVisible = layout.toolsVisible;

  /** Opens a Terminal in the Project, or in the home folder (moved to `startFolder` if given), and selects it. */
  const openTerminalIn = useCallback((projectId: number | null, startFolder: string | null = null) => {
    if (projectId !== null) {
      setLayouts((previous) => restoreSplit(previous, projectId));
      chooseHalf(projectId, "terminal");
    }
    setShowSettings(false);
    setFilesOpen(false);
    setTerminals((previous) => openTerminal(previous, projectId, startFolder));
  }, [chooseHalf]);

  const newTerminal = useCallback((project: Project) => openTerminalIn(project.id), [openTerminalIn]);

  /** New terminal here: in the Terminal's Project, or else in its folder. */
  const newTerminalBeside = useCallback((tab: TerminalTab, project: Project | null) => {
    if (project) openTerminalIn(project.missing ? null : project.id);
    else openTerminalIn(null, tab.folder);
  }, [openTerminalIn]);

  /**
   * Tells Core the Project was used, which orders the New Terminal picker. Only selecting one of
   * its Terminals counts here: Core marks it itself when it starts a Terminal there, and a
   * Terminal moving into it with cd does not count.
   */
  const markUsed = useCallback((projectId: number) => {
    void commands.markProjectUsed(projectId).then((result) => {
      if (result.status !== "ok") return;
      const used = result.data;
      setProjects((previous) => previous?.map((project) => project.id === used.id ? { ...project, lastUsed: used.lastUsed } : project) ?? previous);
    });
  }, []);

  const selectTab = useCallback((tab: TerminalTab) => {
    setShowSettings(false);
    setFilesOpen(false);
    if (tab.projectId !== null) {
      const projectId = tab.projectId;
      setLayouts((previous) => restoreSplit(previous, projectId));
      chooseHalf(projectId, "terminal");
      markUsed(projectId);
    }
    setTerminals((previous) => selectTerminal(previous, tab.id));
  }, [chooseHalf, markUsed]);

  const closeTab = useCallback((tabId: number) => {
    forgetTerminalSession(terminalKey(tabId));
    shellIds.current.delete(tabId);
    setTerminals((previous) => closeTerminal(previous, tabId));
  }, []);

  /** Open Files shows the Files view of the selected Terminal's Project, so it selects one of the Project's Terminals first. */
  const openFiles = useCallback((project: Project) => {
    setShowSettings(false);
    setTerminals((previous) => {
      const current = previous.tabs.find((tab) => tab.id === previous.selectedId);
      if (current?.projectId === project.id) return previous;
      const first = previous.tabs.find((tab) => tab.projectId === project.id);
      return first ? selectTerminal(previous, first.id) : previous;
    });
    setFilesOpen(true);
  }, []);

  /** A Project picked (or just registered) in the New Terminal picker gets a Terminal in it. */
  const openProject = useCallback((project: Project) => {
    setProjects((previous) => [{ ...project, hidden: false }, ...(previous?.filter((p) => p.id !== project.id) ?? [])]);
    openTerminalIn(project.id);
  }, [openTerminalIn]);

  const openHomeTerminal = useCallback(() => openTerminalIn(null), [openTerminalIn]);

  // Right after converting the previous version's session, the Terminal of the Project that
  // version had selected (Core remembers which) is selected, unless the user chose one already.
  useEffect(() => {
    const byProject = session?.previousSelection;
    if (!byProject) return;
    const initial = session.terminals.selectedId;
    void commands.previousSelection().then((result) => {
      if (result.status !== "ok" || result.data === null) return;
      const tabId = byProject[result.data];
      if (tabId === undefined) return;
      setTerminals((previous) => previous.selectedId === initial ? selectTerminal(previous, tabId) : previous);
    });
  }, [session]);

  /** Registers the repository a projectless Terminal is in; Core then moves the Terminal into it. */
  const addAsProject = useCallback(async (tab: TerminalTab) => {
    const shell = shellIds.current.get(tab.id);
    if (shell === undefined) return;
    const added = await commands.addTerminalProject(shell);
    if (added.status === "error") {
      setOpenError(added.error.message);
      return;
    }
    const project = added.data;
    setOpenError(null);
    setProjects((previous) => [project, ...(previous?.filter((p) => p.id !== project.id) ?? [])]);
  }, []);

  const movePlace = useCallback((tabId: number, place: TerminalPlace) => {
    setTerminals((previous) => setPlace(previous, tabId, place));
  }, []);

  // Saved on every change for the next launch; a Code workspace not yet reported counts as open.
  useEffect(() => {
    writeSession({ terminals, code: codeProjects.filter((id) => codeShown[id] !== false), lastHalf, folded });
  }, [terminals, codeProjects, codeShown, lastHalf, folded]);

  const openCodeFile = (path: string) => {
    if (!selectedProject) return;
    setCodeRequest({ id: ++codeSequence.current, path, projectId: selectedProject.id });
    setCodeProjects((previous) => previous.includes(selectedProject.id) ? previous : [...previous, selectedProject.id]);
    setCodeShown((previous) => ({ ...previous, [selectedProject.id]: true }));
    setLayouts((previous) => restoreSplit(previous, selectedProject.id));
    chooseHalf(selectedProject.id, "code");
    setShowSettings(false);
  };

  // The Code workspace tells the centre whether it has files open. Its first report, before the
  // requested file has loaded, says "none": that must not close the half it was just asked to open.
  const reportOpenFiles = useCallback((projectId: number, open: boolean) => {
    if (open) filesSeen.current.add(projectId);
    else if (!filesSeen.current.delete(projectId)) return;
    setCodeShown((previous) => previous[projectId] === open ? previous : { ...previous, [projectId]: open });
  }, []);

  // A file that could not be opened must not leave an empty Code half, unless other files are open.
  const failOpenFile = useCallback((projectId: number) => {
    if (filesSeen.current.has(projectId)) return;
    setCodeShown((previous) => previous[projectId] === false ? previous : { ...previous, [projectId]: false });
  }, []);

  const selectTool = (name: string) => {
    if (dockVisible && activeTool === name) {
      setToolReset((previous) => ({ ...previous, [name]: (previous[name] ?? 0) + 1 }));
    }
    setActiveTool(name);
    setVisitedTools((previous) => selectedProject ? { ...previous, [`${selectedProject.id}:${name}`]: true } : previous);
    setShowTools(true);
    setShowSettings(false);
  };
  if (dockVisible && selectedProject && !visitedTools[`${selectedProject.id}:${activeTool}`]) {
    setVisitedTools({ ...visitedTools, [`${selectedProject.id}:${activeTool}`]: true });
  }

  const revealProject = async (projectId: number) => {
    const result = await commands.revealInFinder(projectId);
    setOpenError(result.status === "error" ? result.error.message : null);
  };

  const centreHidden = showSettings;
  const shortcuts = useShortcuts();
  const hasTerminals = selectedTab !== null;
  const projectLayout = layoutOf(layouts, selectedProject?.id ?? -1);
  const bothHalves = splitMode({ terminals: hasTerminals, code: selectedProject !== null && codeShown[selectedProject.id] === true });
  const narrow = centreSize.width < NARROW_CENTRE;
  const forced = shownHalf(centreSize.width, projectLayout.maximized, lastHalf[selectedProject?.id ?? -1] ?? "terminal");
  const mode = visibleMode(bothHalves, forced);
  const split = centreSplit(centreSize.width, dragDivider ?? projectLayout.divider);
  const halfButton = (half: Half) => {
    if (!selectedProject || bothHalves !== "split" || mode !== "split" && mode !== half) return null;
    if (narrow && projectLayout.maximized === null) return null;
    const maximized = projectLayout.maximized === half;
    const name = half === "terminal" ? "Terminal" : "Code";
    const text = maximized ? "Restore Terminal and Code" : `Maximize ${name}`;
    const projectId = selectedProject.id;
    return (
      <button className="icon-btn sm half-toggle" aria-label={text} title={titleWithShortcut(text, shortcuts.toggleMaximizeHalf)}
        onClick={() => setLayouts((previous) => maximized ? restoreSplit(previous, projectId) : maximizeHalf(previous, projectId, half))}>
        {maximized ? <ScreenNormalIcon size={14} /> : <ScreenFullIcon size={14} />}
      </button>
    );
  };

  /** ⌘PageUp and ⌘PageDown: every Terminal, in sidebar order, across Projects. */
  const stepTerminal = (direction: 1 | -1) => {
    const order = sidebarOrder(entries);
    if (order.length < 2 || !selectedTab) return;
    const index = order.findIndex((tab) => tab.id === selectedTab.id);
    selectTab(order[(index + direction + order.length) % order.length]);
  };

  const shortcutHandlers = useRef<() => Partial<Record<ShortcutActionId, () => void>>>(() => ({}));
  useLayoutEffect(() => {
    shortcutHandlers.current = () => ({
      openSettings: () => setShowSettings((previous) => !previous),
      newTerminalPicker: () => overlays.current?.openPicker(),
      toggleSidebar: () => setShowSidebar((previous) => !previous),
      toggleTools: () => setShowTools((previous) => {
        const next = !previous;
        if (next) setShowSettings(false);
        return next;
      }),
      newTerminal: () => openTerminalIn(selectedProject && !selectedProject.missing ? selectedProject.id : null),
      closeTerminal: () => {
        if (selectedTab) closeTab(selectedTab.id);
      },
      previousTerminal: () => stepTerminal(-1),
      nextTerminal: () => stepTerminal(1),
      openFiles: () => {
        setShowSidebar(true);
        if (selectedProject && !selectedProject.missing) openFiles(selectedProject);
        else { setShowSettings(false); setFilesOpen(true); }
      },
      openIssues: () => selectTool("Issues"),
      openPullRequests: () => selectTool("Pull request"),
      toggleMaximizeHalf: () => {
        if (!selectedProject || bothHalves !== "split") return;
        const activeHalf = lastHalf[selectedProject.id] ?? "terminal";
        setLayouts((previous) =>
          projectLayout.maximized !== null ? restoreSplit(previous, selectedProject.id) : maximizeHalf(previous, selectedProject.id, activeHalf),
        );
      },
    });
  });

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.defaultPrevented || event.isComposing) return;
      if (
        document.querySelector('[data-shortcut-recording="true"]') !== null ||
        (event.target instanceof Element && event.target.closest('[data-shortcut-recording="true"]'))
      ) {
        return;
      }

      const overrides = loadShortcutOverrides();
      const isTerminal = isTerminalFocused(event.target);
      const handlers = shortcutHandlers.current();

      for (const actionId of Object.keys(handlers) as ShortcutActionId[]) {
        const binding = shortcuts[actionId];
        if (!binding || !matchesShortcut(event, binding)) continue;
        const isExplicitOverride =
          Object.prototype.hasOwnProperty.call(overrides, actionId) &&
          overrides[actionId] !== DEFAULT_SHORTCUTS[actionId];
        if (!shouldDispatchShortcut(event, { isTerminal, isExplicitOverride })) return;
        event.preventDefault();
        event.stopPropagation();
        handlers[actionId]?.();
        return;
      }
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [shortcuts]);

  return (
    <div className={`window ${isMac ? "macos" : isWindows ? "windows" : "linux"}`}>
      {isWindows && <WindowResizeHandles />}
      <ContextMenu actions={{
        newTerminal: () => overlays.current?.openPicker(),
        openSettings: () => setShowSettings(true),
      }} />
      <QuitDialog />
      <LinkConfirmDialog />
      <WorkspaceOverlays ref={overlays} projects={projects ?? []} onProjectsScanned={onProjectsScanned} onOpenHome={openHomeTerminal} onOpenProject={openProject} />
      <header className="header" data-tauri-drag-region>
        {isWindows && <AppMenu />}
        {!layout.sidebarVisible && (
          <button className="icon-btn" aria-label="Show sidebar" title={titleWithShortcut("Show sidebar", shortcuts.toggleSidebar)} onClick={() => setShowSidebar(true)}>
            <RepoIcon size={16} />
          </button>
        )}
        <span className="grow" data-tauri-drag-region />
        <div className="header-actions" data-tauri-drag-region>
          {openError && <span className="error header-error" role="alert">{openError}</span>}
          <UpdateButton />
          <button
            className="icon-btn"
            aria-pressed={dockVisible}
            title={titleWithShortcut("Issues and Pull request", shortcuts.toggleTools)}
            aria-label="Toggle tools panel"
            onClick={() => { setShowTools(!dockVisible); setShowSettings(false); }}
          >
            <SidebarExpandIcon size={16} />
          </button>
          {isWindows && <WindowControls />}
        </div>
      </header>
      <div className="body" ref={bodyRef} style={{
        "--sidebar-width": `${layout.sidebar.value}px`,
        "--tools-width": `${layout.tools.value}px`,
      } as CSSProperties}>
        <div className="sidebar-region" id="workspace-sidebar" hidden={!layout.sidebarVisible}>
          <Sidebar
            projects={projects}
            entries={entries}
            folded={folded}
            onFold={fold}
            selectedTab={selectedTab}
            selectedProject={selectedProject}
            settingsOpen={showSettings}
            filesOpen={filesOpen}
            onRevealProject={(project) => void revealProject(project.id)}
            onOpenFiles={openFiles}
            onCloseFiles={() => setFilesOpen(false)}
            onOpenFile={openCodeFile}
            onNewTerminal={newTerminal}
            onNewTerminalBeside={newTerminalBeside}
            onSelectTerminal={selectTab}
            onRenameTerminal={(tabId, name) => setTerminals((previous) => renameTerminal(previous, tabId, name))}
            onCloseTerminal={closeTab}
            onAddProject={(tab) => void addAsProject(tab)}
            onOpenPicker={() => overlays.current?.openPicker()}
            onOpenSettings={() => setShowSettings(true)}
            shortcuts={shortcuts}
          />
          <ResizeHandle label="Resize sidebar" controls="workspace-sidebar" axis="x" edge="end"
            {...layout.sidebar} onResize={sidebarSize.resize} onCommit={sidebarSize.commit} onReset={sidebarSize.reset} onCancel={sidebarSize.cancel} />
        </div>
        <div className="centre-column">
          {showSettings && <SettingsView onClose={() => setShowSettings(false)} />}
          <div className="centre-workbench" hidden={centreHidden} ref={centreRef}
            style={{ "--terminal-half": `${split.value}px` } as CSSProperties}>
            <div className="centre-half centre-terminal-half" id="centre-terminal-half" hidden={mode === "code"}>
              {/* Every terminal stays mounted while hidden, so scrollback and running processes survive switching.
                  One flat list keyed by the Terminal's own id: neither another Terminal coming or going nor
                  its Project changing remounts, and kills, its shell. */}
              {projects && terminals.tabs.map((tab) => {
                const project = projects.find((candidate) => candidate.id === tab.projectId && !candidate.hidden) ?? null;
                const visible = !centreHidden && mode !== "code" && tab.id === terminals.selectedId;
                return (
                  <main key={tab.id} className="centre terminal-tab-panel" aria-label={`Terminal ${terminalTitle(tab)}`} hidden={!visible}>
                    <TerminalWorkbench
                      projectId={project && !project.missing ? project.id : null}
                      rootPath={project && !project.missing ? project.path : null}
                      startFolder={tab.folder}
                      contextKey={terminalKey(tab.id)}
                      visible={visible}
                      headerAction={visible ? halfButton("terminal") : null}
                      onNewTerminal={() => newTerminalBeside(tab, project)}
                      onPlaceChange={(place) => movePlace(tab.id, place)}
                      onShellStart={(shell) => shellIds.current.set(tab.id, shell)}
                      onRunningChange={(command) => setTerminals((previous) => setRunning(previous, tab.id, command))}
                    />
                  </main>
                );
              })}
              {!selectedTab && (
                <main className="centre centre-empty" aria-label="No terminal">
                  <div className="empty-state">
                    <TerminalIcon size={24} />
                    <p>No terminal open.</p>
                    <button className="btn primary" onClick={() => overlays.current?.openPicker()}>
                      <PlusIcon size={14} /> New terminal
                    </button>
                    {shortcuts.newTerminalPicker && (
                      <p>or press <kbd>{formatShortcut(shortcuts.newTerminalPicker)}</kbd></p>
                    )}
                  </div>
                </main>
              )}
            </div>
            <div className="centre-half centre-code-half" role="region" aria-label="Code" tabIndex={-1} ref={codeHalfRef} hidden={mode === "terminal"}>
              {mode === "split" && selectedProject && (
                <ResizeHandle label="Resize Terminal and Code" controls="centre-terminal-half" axis="x" edge="start"
                  {...split} onResize={setDragDivider}
                  onCommit={(value) => { setDragDivider(null); setLayouts((previous) => setDivider(previous, selectedProject.id, value)); }}
                  onReset={() => { setDragDivider(null); setLayouts((previous) => setDivider(previous, selectedProject.id, null)); }}
                  onCancel={() => setDragDivider(null)} />
              )}
              {codeProjects.map((projectId) => {
                const project = projects?.find((candidate) => candidate.id === projectId);
                if (!project) return null;
                return (
                  <Suspense key={projectId} fallback={mode !== "terminal" && projectId === selectedProject?.id ? <Skeleton kind="code" label="Loading Code…" /> : null}>
                    <ProjectCode
                      reportOpenFiles={reportOpenFiles}
                      failOpenFile={failOpenFile}
                      projectId={projectId}
                      rootPath={project.path}
                      contextKey={`${projectId}:main`}
                      visible={!centreHidden && mode !== "terminal" && projectId === selectedProject?.id}
                      showExplorer={false}
                      onChanged={() => {}}
                      openRequest={codeRequest?.projectId === projectId ? codeRequest : null}
                      headerAction={projectId === selectedProject?.id ? halfButton("code") : null}
                    />
                  </Suspense>
                );
              })}
            </div>
          </div>
        </div>
        <aside className="tools" aria-label="Tools panel" id="workspace-tools" hidden={!dockVisible}>
          <ResizeHandle label="Resize Tools" controls="workspace-tools" axis="x" edge="start" direction={-1}
            {...layout.tools} onResize={toolsSize.resize} onCommit={toolsSize.commit} onReset={toolsSize.reset} onCancel={toolsSize.cancel} />
          <nav className="tabs tools-tabs" role="tablist" aria-label="Surfaces">
            <div className="tools-tab-strip" role="presentation">
              {TOOL_TABS.map(({ name, Icon }) => (
                <button key={name} role="tab" className="tab" aria-label={name} title={name}
                  aria-selected={activeTool === name} tabIndex={activeTool === name ? 0 : -1}
                  onClick={() => selectTool(name)}>
                  <Icon size={14} /> <span className="tool-tab-label">{name}</span>
                </button>
              ))}
            </div>
          </nav>
          {selectedProject && visitedTools[`${selectedProject.id}:Pull request`] && (
            <div className="surface-content" hidden={activeTool !== "Pull request"}>
              <Suspense fallback={<Skeleton kind="list" label="Loading pull requests…" />}>
                <PullRequestPanel projectId={selectedProject.id} refreshKey={0} resetKey={toolReset["Pull request"] ?? 0} active={dockVisible && activeTool === "Pull request"} onChanged={() => {}} />
              </Suspense>
            </div>
          )}
          {selectedProject && visitedTools[`${selectedProject.id}:Issues`] && (
            <div className="surface-content" hidden={activeTool !== "Issues"}>
              <Suspense fallback={<Skeleton kind="list" label="Loading issues…" />}>
                <IssuesSurface projectId={selectedProject.id} resetKey={toolReset["Issues"] ?? 0} active={dockVisible && activeTool === "Issues"} />
              </Suspense>
            </div>
          )}
          {!selectedProject && selectedTab && <NotInProject />}
          {!selectedProject && !selectedTab && (
            <section className="surface-empty">
              <RepoIcon size={32} />
              <p className="surface-empty-title">Open a Terminal in a Project to use its tools.</p>
              <p className="surface-empty-description">The right dock holds Issues and Pull request for the selected Terminal's Project.</p>
              <button className="btn primary" onClick={() => overlays.current?.openPicker()}>New terminal</button>
            </section>
          )}
        </aside>
      </div>
    </div>
  );
}

interface SidebarProps {
  projects: Project[] | null;
  entries: SidebarEntry[];
  /** Projects whose group is folded. */
  folded: number[];
  onFold: (projectId: number, folded: boolean) => void;
  selectedTab: TerminalTab | null;
  /** The selected Terminal's Project, which carries the accent. */
  selectedProject: Project | null;
  settingsOpen: boolean;
  filesOpen: boolean;
  onRevealProject: (project: Project) => void;
  onOpenFiles: (project: Project) => void;
  onCloseFiles: () => void;
  onOpenFile: (path: string) => void;
  onNewTerminal: (project: Project) => void;
  onNewTerminalBeside: (tab: TerminalTab, project: Project | null) => void;
  onSelectTerminal: (tab: TerminalTab) => void;
  onRenameTerminal: (tabId: number, name: string) => void;
  onCloseTerminal: (tabId: number) => void;
  onAddProject: (tab: TerminalTab) => void;
  onOpenPicker: () => void;
  onOpenSettings: () => void;
  shortcuts: ResolvedShortcuts;
}

/** The Terminals, grouped by the Project they are in (ADR-0023); or, in the Files view, the selected Terminal's Project's files. */
function Sidebar({
  projects, entries, folded, onFold: fold, selectedTab, selectedProject, settingsOpen, filesOpen, onOpenFiles, onCloseFiles, onOpenFile,
  onRevealProject, onNewTerminal, onNewTerminalBeside, onSelectTerminal, onRenameTerminal, onCloseTerminal, onAddProject,
  onOpenPicker, onOpenSettings, shortcuts,
}: SidebarProps) {
  const selectedProjectId = selectedProject?.id ?? null;
  const selectedTabId = selectedTab?.id ?? null;
  // Where focus goes once the view has switched: the back button, or back to the sidebar's list.
  const pendingFocus = useRef<"back" | "list" | null>(null);
  const backButton = useRef<HTMLButtonElement>(null);
  const list = useRef<HTMLElement>(null);
  useLayoutEffect(() => {
    const target = pendingFocus.current;
    pendingFocus.current = null;
    if (target === "back") backButton.current?.focus();
    else if (target === "list") list.current?.querySelector<HTMLElement>('.terminal-item[aria-current="true"]')?.focus();
  }, [filesOpen]);
  const openFilesView = (project: Project) => { pendingFocus.current = "back"; onOpenFiles(project); };
  const backToTerminals = () => { pendingFocus.current = "list"; onCloseFiles(); };

  const projectMenu = (project: Project, tabs: TerminalTab[]) => [
    { label: "New terminal here", disabled: project.missing, run: () => { fold(project.id, false); onNewTerminal(project); } },
    { label: "Open Files", hint: formatShortcut(shortcuts.openFiles) || undefined, disabled: project.missing, run: () => openFilesView(project) },
    { label: revealInFileManagerLabel(), disabled: project.missing, run: () => onRevealProject(project), separatorBefore: true },
    { label: "Copy path", run: () => copyTextToClipboard(readablePath(project.path)) },
    { label: "Close all terminals", run: () => { for (const tab of tabs) onCloseTerminal(tab.id); }, separatorBefore: true },
  ];

  const row = (tab: TerminalTab, project: Project | null, grouped: boolean) => (
    <TerminalRow key={tab.id} name={terminalTitle(tab)} baseName={tab.name} running={tab.running}
      context={grouped ? null : project
        ? { text: project.name, muted: false, title: readablePath(project.path) }
        : { text: displayPath(tab.folder ?? "~"), muted: true, title: tab.folder ? readablePath(tab.folder) : undefined }}
      current={!settingsOpen && tab.id === selectedTabId}
      accent={!grouped && project !== null && project.id === selectedProjectId}
      onSelect={() => onSelectTerminal(tab)}
      onRename={(name) => onRenameTerminal(tab.id, name)}
      onNewTerminal={grouped ? undefined : () => onNewTerminalBeside(tab, project)}
      onOpenFiles={!grouped && project ? () => openFilesView(project) : undefined}
      folderMissing={project?.missing ?? false}
      onAddProject={!grouped && !project && tab.repository ? () => onAddProject(tab) : undefined}
      onClose={() => onCloseTerminal(tab.id)} />
  );

  return (
    <div className="sidebar">
      {filesOpen && (
        <nav className="sidebar-view sidebar-files" id="sidebar-files" aria-label="Files">
          <button ref={backButton} type="button" className="files-heading" aria-label={`Back to Terminals from ${selectedProject?.name ?? "Files"}`}
            title={selectedProject ? readablePath(selectedProject.path) : undefined} onClick={backToTerminals}>
            <ArrowLeftIcon size={14} className="files-heading-back" />
            <span className="project-name">{selectedProject?.name ?? "Files"}</span>
            <span className="files-heading-terminals" aria-hidden="true">· Terminals</span>
          </button>
          <div className="surface-content">
            {selectedProject ? (
              <Suspense fallback={<Skeleton kind="tree" label="Loading files…" />}>
                <FilesPanel key={selectedProject.id} projectId={selectedProject.id} rootPath={selectedProject.path} revision={0} onOpenFile={onOpenFile} />
              </Suspense>
            ) : <NotInProject />}
          </div>
        </nav>
      )}
      <nav className="sidebar-view" id="sidebar-terminals" aria-label="Terminals" hidden={filesOpen} ref={list}>
        <div className="sidebar-actions">
          <button className="btn grow" onClick={onOpenPicker} aria-label="New terminal" title={titleWithShortcut("New terminal", shortcuts.newTerminalPicker)}>
            <PlusIcon size={14} /> New terminal
          </button>
        </div>
        <div className="sidebar-scroll">
          {projects && entries.length === 0 && (
            <div className="sidebar-empty">
              <TerminalIcon className="sidebar-empty-icon" size={18} />
              <div className="sidebar-empty-copy">
                <p className="sidebar-empty-title">No terminals</p>
                <p className="sidebar-empty-hint">Open one with New terminal.</p>
              </div>
            </div>
          )}
          <ul className="project-list">
            {entries.map((entry) => {
              if (entry.kind === "terminal") return row(entry.tab, entry.project, false);
              const { project, tabs } = entry;
              const expanded = !folded.includes(project.id);
              return (
                <li key={`project-${project.id}`} className={`project-node${project.missing ? " missing" : ""}`}>
                  <div className="project-row" data-selected={project.id === selectedProjectId || undefined}
                    onContextMenu={(event) => showContextMenu(event, projectMenu(project, tabs))}>
                    {/* The name folds or unfolds the group. */}
                    <button
                      className={`project${expanded ? " open" : ""}`}
                      aria-expanded={expanded}
                      aria-controls={expanded ? `project-${project.id}-terminals` : undefined}
                      title={readablePath(project.path)}
                      onClick={() => fold(project.id, expanded)}
                    >
                      <RepoIcon size={13} className="project-icon" />
                      <span className="project-name">{project.name}</span>
                      {project.missing && <span className="badge">missing</span>}
                      {!expanded && <span className="project-count" aria-label={`${tabs.length} terminals`}>{tabs.length}</span>}
                    </button>
                    <div className="project-actions">
                      <button className="row-action project-add" aria-label={`New terminal in ${project.name}`} title="New terminal"
                        disabled={project.missing}
                        onClick={() => { fold(project.id, false); onNewTerminal(project); }}>
                        <PlusIcon size={14} />
                      </button>
                    </div>
                  </div>
                  <Collapsible open={expanded}>
                    <ul className="terminal-list" id={`project-${project.id}-terminals`} aria-label={`Terminals of ${project.name}`}>
                      {tabs.map((tab) => row(tab, project, true))}
                    </ul>
                  </Collapsible>
                </li>
              );
            })}
          </ul>
        </div>
      </nav>
      <button className="sidebar-footer" aria-current={settingsOpen ? "page" : undefined} onClick={onOpenSettings} title={titleWithShortcut("Settings", shortcuts.openSettings)}>
        <GearIcon size={14} /> Settings
      </button>
    </div>
  );
}

/** What Files, Issues and Pull request show while the selected Terminal is in no Project. */
function NotInProject() {
  return (
    <section className="surface-empty not-in-project">
      <TerminalIcon size={32} />
      <p className="surface-empty-title">Not in a Project</p>
      <p className="surface-empty-description">The selected Terminal is in no Project. Move it into a Project's folder with cd, or open a Terminal in a Project.</p>
    </section>
  );
}

function AppMenu() {
  const [open, setOpen] = useState<string | null>(null);
  const root = useRef<HTMLElement>(null);
  useEffect(() => {
    if (!open) return;
    const pointer = (event: PointerEvent) => { if (!root.current?.contains(event.target as Node)) setOpen(null); };
    const key = (event: KeyboardEvent) => { if (event.key === "Escape") setOpen(null); };
    document.addEventListener("pointerdown", pointer); document.addEventListener("keydown", key);
    return () => { document.removeEventListener("pointerdown", pointer); document.removeEventListener("keydown", key); };
  }, [open]);
  const win = getCurrentWindow();
  const menus: Record<string, { label: string; action: () => void }[]> = {
    Oxide: [{ label: "Quit Oxide", action: () => { void win.close(); } }],
    Edit: ["Undo", "Redo", "Cut", "Copy", "Paste", "Select All"].map((label) => ({ label, action: () => {
      const command = (label === "Select All" ? "selectAll" : label.toLowerCase()) as EditCommand;
      runEditCommand(command);
    } })),
    Window: [{ label: "Minimize", action: () => { void win.minimize(); } }, { label: "Maximize / Restore", action: () => { void win.toggleMaximize(); } }],
  };
  return <nav ref={root} className="app-menu" aria-label="Application menu">
    {Object.entries(menus).map(([name, items]) => <div className="app-menu-item" key={name}>
      <button type="button" aria-haspopup="menu" aria-expanded={open === name} onMouseDown={(event) => event.preventDefault()} onMouseEnter={() => { if (open) setOpen(name); }} onClick={() => setOpen(open === name ? null : name)}>{name}</button>
      {open === name && <div className="app-menu-popup" role="menu">
        {items.map(({ label, action }) => <button key={label} role="menuitem" onMouseDown={(event) => event.preventDefault()} onClick={() => { action(); setOpen(null); }}>{label}</button>)}
      </div>}
    </div>)}
  </nav>;
}

/** Whether the window fills the screen; tracked so edge handles can stand aside and the glyph can match. */
function useWindowMaximized(): boolean {
  const [maximized, setMaximized] = useState(false);
  useEffect(() => {
    let active = true;
    let unlisten: (() => void) | undefined;
    const win = getCurrentWindow();
    const sync = () => { void win.isMaximized().then((value) => { if (active) setMaximized(value); }).catch(() => {}); };
    sync();
    void win.onResized(sync).then((stop) => { if (active) unlisten = stop; else stop(); }).catch(() => {});
    return () => { active = false; unlisten?.(); };
  }, []);
  return maximized;
}

/** A 10x10 caption glyph drawn with a 1px stroke, like the Segoe Fluent Icons Windows uses. */
function CaptionGlyph({ d, crisp = true }: { d: string; crisp?: boolean }) {
  // Straight strokes sit on half-pixel coordinates and snap to the pixel grid; the Close cross stays anti-aliased.
  return <svg width="10" height="10" viewBox="0 0 10 10" fill="none" stroke="currentColor" strokeWidth="1"
    shapeRendering={crisp ? "crispEdges" : "geometricPrecision"} aria-hidden="true">
    <path d={d} />
  </svg>;
}

/** Caption buttons drawn like Windows 11's own: 46px wide, the full titlebar high, flush with the top-right corner. */
function WindowControls() {
  const window = getCurrentWindow();
  const maximized = useWindowMaximized();
  return <div className="window-controls" role="group" aria-label="Window controls">
    <button type="button" aria-label="Minimize" title="Minimize" onClick={() => void window.minimize()}>
      <CaptionGlyph d="M0 5.5h10" />
    </button>
    <button type="button" aria-label={maximized ? "Restore" : "Maximize"} title={maximized ? "Restore" : "Maximize"} onClick={() => void window.toggleMaximize()}>
      {/* Restore layers a front window over the top and right edges of the one behind it. */}
      <CaptionGlyph d={maximized ? "M0.5 2.5h7v7h-7zM2.5 2.5v-2h7v7h-2" : "M0.5 0.5h9v9h-9z"} />
    </button>
    <button type="button" className="window-close" aria-label="Close window" title="Close" onClick={() => void window.close()}>
      <CaptionGlyph d="M0 0l10 10M10 0L0 10" crisp={false} />
    </button>
  </div>;
}

type ProjectCodeProps = Omit<ComponentProps<typeof CodeWorkbench>, "onOpenFilesChange"> & {
  reportOpenFiles: (projectId: number, open: boolean) => void;
  failOpenFile: (projectId: number) => void;
};

/** Gives one Project's Code workspace a stable report callback. */
function ProjectCode({ reportOpenFiles, failOpenFile, ...props }: ProjectCodeProps) {
  const { projectId } = props;
  const report = useCallback((open: boolean) => reportOpenFiles(projectId, open), [reportOpenFiles, projectId]);
  const failed = useCallback(() => failOpenFile(projectId), [failOpenFile, projectId]);
  return <CodeWorkbench {...props} onOpenFilesChange={report} onOpenFailed={failed} />;
}

function WindowResizeHandles() {
  const maximized = useWindowMaximized();
  // A maximized window cannot be resized.
  if (maximized) return null;
  // No North-East corner: like a native window, the top-right corner belongs to the Close button,
  // and the North and East edges stop short of the caption buttons (see styles.css).
  const directions = ["North", "East", "SouthEast", "South", "SouthWest", "West", "NorthWest"] as const;
  return <div className="window-resize-handles" aria-hidden="true">
    {directions.map((direction) => <div key={direction} data-direction={direction} className={`window-resize window-resize-${direction.toLowerCase()}`}
      onMouseDown={(event) => { if (event.button === 0) void getCurrentWindow().startResizeDragging(direction); }} />)}
  </div>;
}

type WorkspaceOverlaysHandle = {
  openPicker: () => void;
};

function WorkspaceOverlays({ ref, projects, onProjectsScanned, onOpenHome, onOpenProject }: {
  ref: Ref<WorkspaceOverlaysHandle>;
  projects: Project[];
  onProjectsScanned: (projects: Project[]) => void;
  onOpenHome: () => void;
  onOpenProject: (project: Project) => void;
}) {
  const [showPicker, setShowPicker] = useState(false);
  const invoker = useRef<HTMLElement | null>(null);

  const restoreFocus = () => {
    if (invoker.current && invoker.current.isConnected) invoker.current.focus();
    else document.querySelector<HTMLElement>('#workspace-sidebar .terminal-item, #workspace-sidebar input')?.focus();
  };

  useImperativeHandle(ref, () => ({
    openPicker: () => {
      invoker.current = document.activeElement as HTMLElement | null;
      setShowPicker(true);
    },
  }), []);

  useEffect(() => {
    if (!showPicker) return;
    let active = true;
    void commands.rescanProjects().then((result) => {
      if (active && result.status === "ok") onProjectsScanned(result.data);
    });
    return () => { active = false; };
  }, [showPicker, onProjectsScanned]);

  return <>
    {showPicker && <NewTerminalPicker projects={projects} defaultParent="~/Developer"
      onClose={() => { setShowPicker(false); restoreFocus(); }}
      onOpenHome={onOpenHome} onOpenProject={onOpenProject} />}
  </>;
}
