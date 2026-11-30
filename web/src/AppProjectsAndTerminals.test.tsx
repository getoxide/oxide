// @vitest-environment jsdom
import { act, useEffect, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { mockIPC, clearMocks } from "@tauri-apps/api/mocks";
import { clearQueryCache } from "./shared/queryCache";
import { App } from "./App";
import { revealInFileManagerLabel } from "./shared/platform";
import stylesCss from "./styles/styles.css?raw";
import interactionsCss from "./styles/interactions.css?raw";
import workbenchCss from "./styles/workbench.css?raw";
import appearanceCss from "./styles/appearance.css?raw";

const failingOpens = vi.hoisted(() => ({ current: false }));
const githubAvailability = vi.hoisted(() => ({ current: "ready" }));
/** Every mount and unmount of a TerminalWorkbench: the real one starts its shell on mount and kills it on unmount. */
const terminalLifecycle = vi.hoisted(() => [] as string[]);
/** Each Terminal view's place callback and start folder, by context key: a test moves a Terminal as Core would. */
/** Core starting a Terminal's shell: in a Project, that marks the Project used. */
const shellStarted = vi.hoisted(() => ({ current: (projectId: number | null) => { void projectId; } }));
const terminalViews = vi.hoisted(() => new Map<string, { move: (place: { folder: string; projectId: number | null; repository: string | null }) => void; startFolder: string | null }>());
vi.mock("./shared/QuitDialog", () => ({ QuitDialog: () => null }));
vi.mock("./terminal/TerminalWorkbench", () => ({
  TerminalWorkbench: ({ projectId, contextKey, visible, headerAction, startFolder = null, onPlaceChange, onShellStart }: {
    projectId: number | null; contextKey: string; visible: boolean; headerAction?: ReactNode; startFolder?: string | null;
    onPlaceChange?: (place: { folder: string; projectId: number | null; repository: string | null }) => void;
    onShellStart?: (terminalId: number) => void;
  }) => {
    useEffect(() => {
      terminalLifecycle.push(`mount ${contextKey}`);
      shellStarted.current(projectId);
      // Core's shell ids start at 100 here, so a test can tell them from the sidebar's ids.
      onShellStart?.(100 + Number(contextKey));
      return () => { terminalLifecycle.push(`unmount ${contextKey}`); };
      // eslint-disable-next-line react-hooks/exhaustive-deps -- a shell starts once per view
    }, [contextKey]);
    terminalViews.set(contextKey, { move: (place) => onPlaceChange?.(place), startFolder });
    return <div className="terminal-stub" data-project={projectId ?? ""} data-context={contextKey} data-visible={String(visible)}>{headerAction}</div>;
  },
}));
vi.mock("./pull-requests/PullRequestPanel", () => ({
  PullRequestPanel: ({ resetKey = 0 }: { resetKey?: number }) => <div className="pr-panel" data-reset={resetKey}>PR content</div>,
}));
vi.mock("./issues/IssuesSurface", () => ({
  IssuesSurface: ({ resetKey = 0 }: { resetKey?: number }) => <div className="issues-surface" data-reset={resetKey}>Issues content</div>,
}));
vi.mock("./editor/FilesPanel", () => ({
  FilesPanel: ({ projectId, onOpenFile }: { projectId: number; onOpenFile: (path: string) => void }) => (
    <div className="files-panel" data-project={projectId} onDoubleClick={() => onOpenFile("src/main.ts")}>Files content</div>
  ),
}));
vi.mock("./editor/CodeWorkbench", () => ({
  CodeWorkbench: ({ projectId, visible, openRequest, onOpenFilesChange, onOpenFailed, headerAction }: {
    projectId: number; visible: boolean; openRequest: { path: string } | null; onOpenFilesChange?: (open: boolean) => void;
    onOpenFailed?: () => void; headerAction?: ReactNode;
  }) => {
    useEffect(() => {
      // A file that fails to load never reports an open file; the workbench says so instead.
      if (openRequest && failingOpens.current) onOpenFailed?.();
      else onOpenFilesChange?.(openRequest !== null);
    }, [openRequest, onOpenFilesChange, onOpenFailed]);
    return (
      <div className="code-stub" data-project={projectId} data-visible={String(visible)}>
        {openRequest?.path}
        <button className="code-stub-close" onClick={() => onOpenFilesChange?.(false)}>close last</button>
        {headerAction}
      </div>
    );
  },
}));

const observers: { element: Element; callback: ResizeObserverCallback }[] = [];
Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true, ResizeObserver: class {
  constructor(private callback: ResizeObserverCallback) {}
  observe(element: Element) { observers.push({ element, callback: this.callback }); }
  disconnect() {}
} });

let host: HTMLDivElement;
let root: Root;
let calls: { command: string; args: unknown }[];
const projects = [
  { id: 1, name: "Project Alpha", path: "/alpha", hidden: false, missing: false, lastUsed: null as string | null },
  { id: 2, name: "Project Beta", path: "/beta", hidden: false, missing: false, lastUsed: null as string | null },
];
/** Core's record of when each Project was last used, as `mark_project_used` sets it. */
let lastUsed: Map<number, string>;
let clock: number;
/** The Project Core remembers as selected by the version that kept Terminals per Project. */
const previousSelection = { current: null as number | null };
const markUsed = (projectId: number) => lastUsed.set(projectId, `2026-11-30T00:00:${String(++clock).padStart(2, "0")}.000Z`);
const known = () => projects.map((project) => ({ ...project, lastUsed: lastUsed.get(project.id) ?? null }));

beforeEach(async () => {
  Object.assign(window, { __TAURI_EVENT_PLUGIN_INTERNALS__: { unregisterListener: () => {} } });
  clearQueryCache();
  localStorage.clear();
  failingOpens.current = false;
  terminalLifecycle.length = 0;
  terminalViews.clear();
  githubAvailability.current = "ready";
  calls = [];
  lastUsed = new Map();
  clock = 0;
  previousSelection.current = null;
  shellStarted.current = (projectId) => { if (projectId !== null) markUsed(projectId); };
  host = document.createElement("div");
  document.body.append(host);
  root = createRoot(host);
  mockIPC((command, args) => {
    calls.push({ command, args });
    switch (command) {
      case "list_projects": case "rescan_projects": return known();
      case "mark_project_used": {
        const { projectId } = args as { projectId: number };
        markUsed(projectId);
        return known().find((project) => project.id === projectId);
      }
      case "issues_state": return { availability: githubAvailability.current, guidance: null };
      case "list_issues": case "list_pull_requests": return [];
      case "previous_selection": return previousSelection.current;
      case "add_terminal_project": return { id: 3, name: "tool", path: "/tools/tool", hidden: false, missing: false };
      case "plugin:event|listen": return 1;
      default: return null;
    }
  });
  await act(async () => root.render(<App />));
  await act(async () => { await new Promise((resolve) => setTimeout(resolve, 20)); });
  // Launching opens one Terminal on the home folder; closing it starts each test from the empty
  // sidebar, so the Terminals a test opens take ids from 2.
  await act(async () => q<HTMLButtonElement>('[aria-label="Close Terminal 1"]')!.click());
  calls = [];
  terminalLifecycle.length = 0;
});
afterEach(async () => {
  await act(async () => root.unmount());
  host.remove();
  clearMocks();
  vi.restoreAllMocks();
});

const q = <T extends Element>(selector: string) => host.querySelector<T>(selector);
const all = (selector: string) => Array.from(host.querySelectorAll<HTMLElement>(selector));
const click = (element: Element | null) => act(async () => (element as HTMLElement).click());
const label = (name: string) => q<HTMLButtonElement>(`[aria-label="${name}"]`);
const settle = () => act(async () => { await new Promise((resolve) => setTimeout(resolve, 20)); });
const menuLabel = (node: Element) => node.querySelector("span")?.textContent ?? node.textContent;
/** Right-clicks an element and returns the entries of the menu that opens. */
const menuOf = async (element: Element) => {
  await act(async () => { element.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: 8, clientY: 8 })); });
  return all('[role="menuitem"]').map(menuLabel);
};
/** Right-clicks an element and picks an entry of the menu that opens. */
const fromMenu = async (element: Element, entry: string) => {
  await menuOf(element);
  const item = all('[role="menuitem"]').find((node) => menuLabel(node) === entry);
  expect(item, `menu entry ${entry}`).toBeDefined();
  await click(item!);
};
/** Opens a Terminal in a Project, picked in the New Terminal picker. */
const openIn = async (project: string) => {
  await click(label("New terminal"));
  const option = all('[role="option"]').find((node) => node.textContent?.includes(project));
  expect(option, `picker entry ${project}`).toBeDefined();
  await click(option!);
  await settle();
};
/** Opens a Terminal on the home folder, from the empty centre or beside a projectless Terminal. */
const openHome = async () => {
  if (q('main[aria-label="No terminal"]')) {
    await click(q('main[aria-label="No terminal"] button.primary'));
    await click(all('[role="option"]').find((node) => node.querySelector(".palette-name")?.textContent?.trim() === "Home")!);
    await settle();
    return;
  }
  const projectless = all("#sidebar-terminals .terminal-row").find((row) => row.querySelector(".terminal-item-context.muted"));
  expect(projectless, "a projectless Terminal").toBeDefined();
  await fromMenu(projectless!, "New terminal here");
};
/** The sidebar's rows: `[first line, name]` for a row of its own, `[name]` for a row in a group. */
const rows = () => all("#sidebar-terminals .terminal-row").map((row) => [
  ...(row.querySelector(".terminal-item-context") ? [row.querySelector(".terminal-item-context")!.textContent] : []),
  row.querySelector(".terminal-item-title")!.textContent,
]);
const groupNames = () => all("#sidebar-terminals .project-name").map((node) => node.textContent);
const terminalNames = (project: string) => all(`[aria-label="Terminals of ${project}"] .terminal-item-title`).map((node) => node.textContent);
const rowNamed = (name: string) => all("#sidebar-terminals .terminal-row").find((row) => row.querySelector(".terminal-item-title")?.textContent === name)!;
const itemNamed = (name: string) => rowNamed(name).querySelector<HTMLElement>(".terminal-item")!;
const headerOf = (project: string) => all(".project-row").find((row) => row.textContent?.includes(project))!;
/** Core reports a new place for the Terminal with this sidebar id. */
const move = (tabId: number, folder: string, projectId: number | null, repository: string | null = null) =>
  act(async () => terminalViews.get(String(tabId))!.move({ folder, projectId, repository }));
/** The Files view's header button that returns to the Terminals view. */
const backToTerminals = () => q<HTMLButtonElement>('[aria-label^="Back to Terminals"]');
const visibleTerminals = () => all(".terminal-stub").filter((node) => node.dataset.visible === "true");
/** Open Files on the menu of the Terminal's row, or of its group's header. */
const openFiles = (name: string) => {
  const row = rowNamed(name);
  return fromMenu(row.closest(".project-node")?.querySelector(".project-row") ?? row, "Open Files");
};

it("lists no Project without a Terminal: the sidebar starts empty and the picker still finds them", async () => {
  expect(groupNames()).toEqual([]);
  expect(rows()).toEqual([]);
  expect(host.textContent).toContain("No terminals");
  expect(host.textContent).toContain("No terminal open.");
  await click(label("New terminal"));
  expect(all('[role="option"]').map((node) => node.textContent)).toEqual(expect.arrayContaining([
    expect.stringContaining("Project Alpha"), expect.stringContaining("Project Beta"),
  ]));
  expect(host.querySelector(".status-dot")).toBeNull();
  expect(host.textContent).not.toMatch(/Model|Effort|Usage/);
});

it("opens one Terminal on the home folder at launch when nothing was saved", async () => {
  await act(async () => root.unmount());
  localStorage.clear();
  root = createRoot(host);
  await act(async () => root.render(<App />));
  await settle();
  expect(rows()).toEqual([["~", "Terminal 1"]]);
  expect(visibleTerminals().map((node) => [node.dataset.context, node.dataset.project])).toEqual([["1", ""]]);
});

it("opens one Terminal on the home folder at launch when the saved session has no Terminal", async () => {
  await reload();
  expect(rows()).toEqual([["~", "Terminal 1"]]);
  expect(visibleTerminals().map((node) => node.dataset.project)).toEqual([""]);
});

it("leaves the empty state with New terminal and its shortcut when the last Terminal closes, and opens nothing by itself", async () => {
  await openIn("Project Alpha");
  await click(label("Close Terminal 1"));
  await settle();
  expect(all(".terminal-stub")).toHaveLength(0);
  const empty = q('main[aria-label="No terminal"]')!;
  expect(empty.textContent).toContain("No terminal open.");
  expect(empty.querySelector("kbd")?.textContent).toBe("Ctrl+N");
  await click(empty.querySelector("button.primary"));
  expect(q('[role="dialog"][aria-label="New Terminal picker"]')).not.toBeNull();
  expect(q('[role="option"][aria-selected="true"] .palette-name')?.textContent?.trim()).toBe("Home");
  expect(all(".terminal-stub")).toHaveLength(0);
});

it("opens a Terminal on the home folder from the empty centre, with its folder muted above its name", async () => {
  await openHome();
  expect(all(".terminal-stub").map((node) => node.dataset.project)).toEqual([""]);
  expect(rows()).toEqual([["~", "Terminal 1"]]);
  expect(q(".terminal-item-context")!.classList.contains("muted")).toBe(true);
  await move(2, "/Users/me/Desktop", null);
  expect(rows()).toEqual([["~/Desktop", "Terminal 1"]]);
  expect(host.textContent).not.toContain("No terminal open");
});

it("opens a Terminal in the Project picked in the New Terminal picker, as one two-line row with no group", async () => {
  await openIn("Project Alpha");
  expect(all(".terminal-stub").map((node) => node.dataset.project)).toEqual(["1"]);
  expect(rows()).toEqual([["Project Alpha", "Terminal 1"]]);
  expect(groupNames()).toEqual([]);
  expect(q(".terminal-item-context")!.classList.contains("muted")).toBe(false);
});

it("turns a Project's row into a foldable group at two Terminals, and back into a row at one", async () => {
  await openIn("Project Alpha");
  await fromMenu(rowNamed("Terminal 1"), "New terminal here");
  expect(groupNames()).toEqual(["Project Alpha"]);
  expect(terminalNames("Project Alpha")).toEqual(["Terminal 1", "Terminal 2"]);
  expect(rows()).toEqual([["Terminal 1"], ["Terminal 2"]]);
  await click(label("Close Terminal 2"));
  expect(groupNames()).toEqual([]);
  expect(rows()).toEqual([["Project Alpha", "Terminal 1"]]);
});

it("moves a Terminal into the Project it cds into and back out, without restarting its shell", async () => {
  await openHome();
  await openIn("Project Alpha");
  expect(rows()).toEqual([["~", "Terminal 1"], ["Project Alpha", "Terminal 2"]]);
  await move(2, "/alpha/src", 1);
  expect(groupNames()).toEqual(["Project Alpha"]);
  expect(terminalNames("Project Alpha")).toEqual(["Terminal 1", "Terminal 2"]);
  await move(2, "/Users/me", null);
  expect(rows()).toEqual([["~", "Terminal 1"], ["Project Alpha", "Terminal 2"]]);
  expect(terminalLifecycle).toEqual(["mount 2", "mount 3"]);
});

it("keeps creation order and places a group where its oldest Terminal is", async () => {
  await openHome();
  await openIn("Project Beta");
  await openIn("Project Alpha");
  await openHome();
  await move(5, "/beta", 2);
  expect(all("#sidebar-terminals .project-list > li").map((node) =>
    node.classList.contains("project-node") ? `[${node.querySelector(".project-name")!.textContent}]` : node.querySelector(".terminal-item-title")!.textContent))
    .toEqual(["Terminal 1", "[Project Beta]", "Terminal 3"]);
  await click(itemNamed("Terminal 1"));
  expect(all("#sidebar-terminals .project-list > li")).toHaveLength(3);
});

it("folds a group, shows its count, and unfolds it when one of its Terminals is selected", async () => {
  await openHome();
  await openIn("Project Alpha");
  await fromMenu(rowNamed("Terminal 2"), "New terminal here");
  await click(itemNamed("Terminal 1"));
  const header = () => headerOf("Project Alpha").querySelector<HTMLElement>(".project")!;
  expect(header().getAttribute("aria-expanded")).toBe("true");
  expect(header().getAttribute("aria-controls")).toBe(q('[aria-label="Terminals of Project Alpha"]')?.id);
  await click(header());
  expect(header().getAttribute("aria-expanded")).toBe("false");
  expect(headerOf("Project Alpha").querySelector(".project-count")?.textContent).toBe("2");
  await act(async () => { window.dispatchEvent(new KeyboardEvent("keydown", { key: "PageDown", ctrlKey: true, bubbles: true, cancelable: true })); });
  expect(visibleTerminals().map((node) => node.dataset.context)).toEqual(["3"]);
  expect(header().getAttribute("aria-expanded")).toBe("true");
});

it("opens a Terminal in a Project at once with the + on its group header", async () => {
  await openIn("Project Beta");
  await fromMenu(rowNamed("Terminal 1"), "New terminal here");
  await click(label("New terminal in Project Beta"));
  expect(terminalNames("Project Beta")).toEqual(["Terminal 1", "Terminal 2", "Terminal 3"]);
  expect(visibleTerminals().map((node) => node.dataset.project)).toEqual(["2"]);
});

it("marks the selected Terminal's Project with the accent, on its group or its row", async () => {
  await openIn("Project Alpha");
  await fromMenu(rowNamed("Terminal 1"), "New terminal here");
  await openIn("Project Beta");
  expect(rowNamed("Terminal 3").dataset.selected).toBe("true");
  expect(headerOf("Project Alpha").dataset.selected).toBeUndefined();
  await click(itemNamed("Terminal 1"));
  expect(headerOf("Project Alpha").dataset.selected).toBe("true");
  expect(rowNamed("Terminal 3").dataset.selected).toBeUndefined();
  expect(rowNamed("Terminal 1").dataset.selected).toBeUndefined();
});

it("offers the actions of a group header, and Reveal and Copy path act on its Project", async () => {
  const writeText = vi.fn().mockResolvedValue(undefined);
  Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText } });
  await openIn("Project Beta");
  await fromMenu(rowNamed("Terminal 1"), "New terminal here");
  expect(await menuOf(headerOf("Project Beta"))).toEqual(["New terminal here", "Open Files", revealInFileManagerLabel(), "Copy path", "Close all terminals"]);
  await click(all('[role="menuitem"]').find((node) => menuLabel(node) === revealInFileManagerLabel())!);
  expect(calls.some((call) => call.command === "reveal_in_finder" && JSON.stringify(call.args) === JSON.stringify({ projectId: 2 }))).toBe(true);
  await fromMenu(headerOf("Project Beta"), "Copy path");
  expect(writeText).toHaveBeenCalledWith("/beta");
  expect(label("Close Project Beta")).toBeNull();
  await fromMenu(headerOf("Project Beta"), "Close all terminals");
  expect(rows()).toEqual([]);
  expect(all(".terminal-stub")).toHaveLength(0);
});

it("offers Rename, New terminal here, Open Files and Close terminal on a Project's single row, and Rename and Close terminal in a group", async () => {
  await openIn("Project Alpha");
  expect(await menuOf(rowNamed("Terminal 1"))).toEqual(["Rename", "New terminal here", "Open Files", "Close terminal"]);
  await click(all('[role="menuitem"]').find((node) => menuLabel(node) === "New terminal here")!);
  expect(await menuOf(rowNamed("Terminal 2"))).toEqual(["Rename", "Close terminal"]);
});

it("offers Add as Project on a projectless row only inside a Git repository, and the Terminal joins the new Project", async () => {
  await openHome();
  expect(await menuOf(rowNamed("Terminal 1"))).toEqual(["Rename", "New terminal here", "Close terminal"]);
  await move(2, "/tools/tool/src", null, "/tools/tool");
  expect(await menuOf(rowNamed("Terminal 1"))).toEqual(["Rename", "New terminal here", "Add as Project", "Close terminal"]);
  await click(all('[role="menuitem"]').find((node) => menuLabel(node) === "Add as Project")!);
  await settle();
  expect(calls.filter((call) => call.command === "add_terminal_project").map((call) => call.args)).toEqual([{ terminalId: 102 }]);
  await move(2, "/tools/tool/src", 3);
  expect(rows()).toEqual([["tool", "Terminal 1"]]);
});

it("opens New terminal here beside a projectless Terminal in that Terminal's folder", async () => {
  await openHome();
  await move(2, "/Users/me/Desktop", null);
  await fromMenu(rowNamed("Terminal 1"), "New terminal here");
  expect(all(".terminal-stub").map((node) => node.dataset.project)).toEqual(["", ""]);
  expect(terminalViews.get("3")?.startFolder).toBe("/Users/me/Desktop");
});

it("renames a terminal by double-clicking it", async () => {
  await openIn("Project Alpha");
  await act(async () => { itemNamed("Terminal 1").dispatchEvent(new MouseEvent("dblclick", { bubbles: true, cancelable: true })); });
  const input = q<HTMLInputElement>('input[aria-label="Rename Terminal 1"]')!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, "server");
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await act(async () => { input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true })); });
  expect(rows()).toEqual([["Project Alpha", "server"]]);
});

it("switches Terminals without unmounting any, and closes one with its shell", async () => {
  await openHome();
  await openIn("Project Alpha");
  await openIn("Project Alpha");
  const before = all(".terminal-stub");
  expect(visibleTerminals().map((node) => node.dataset.context)).toEqual(["4"]);
  await click(itemNamed("Terminal 2"));
  expect(all(".terminal-stub")).toEqual(before);
  expect(visibleTerminals().map((node) => node.dataset.context)).toEqual(["3"]);
  await click(label("Close Terminal 2"));
  expect(all(".terminal-stub").map((node) => node.dataset.context)).toEqual(["2", "4"]);
  expect(visibleTerminals().map((node) => node.dataset.context)).toEqual(["4"]);
});

it("forgets a closed Terminal's saved blocks", async () => {
  await openIn("Project Alpha");
  localStorage.setItem("oxide:terminal-session:2", JSON.stringify({ cwd: null, blocks: [] }));
  await click(label("Close Terminal 1"));
  expect(localStorage.getItem("oxide:terminal-session:2")).toBeNull();
});

it("names new Terminals across all Projects, reusing the lowest free number", async () => {
  await openHome();
  await openIn("Project Alpha");
  await openIn("Project Beta");
  expect(rows().map((row) => row[1])).toEqual(["Terminal 1", "Terminal 2", "Terminal 3"]);
  await click(label("Close Terminal 2"));
  await openIn("Project Beta");
  expect(terminalNames("Project Beta")).toEqual(["Terminal 3", "Terminal 2"]);
});

it("toggles the right dock open and closed at once, with no transition under any motion preference", async () => {
  const dock = q<HTMLElement>("#workspace-tools")!;
  expect(dock.hidden).toBe(true);
  await click(label("Toggle tools panel"));
  expect(dock.hidden).toBe(false);
  await click(label("Toggle tools panel"));
  expect(dock.hidden).toBe(true);

  // Any rule naming the dock itself (`.tools`, `.tools[hidden]`) must not animate it.
  for (const css of [stylesCss, interactionsCss, workbenchCss, appearanceCss]) {
    expect(css.length).toBeGreaterThan(0);
    const dockRules = [...css.matchAll(/(?:^|[},])\s*\.tools(?:\[hidden\])?\s*\{([^}]*)\}/g)].map((match) => match[1]);
    for (const body of dockRules) expect(body).not.toMatch(/transition|animation|translate|opacity: 0|allow-discrete/);
    expect(css).not.toMatch(/@starting-style\s*\{[^}]*\.tools\b/);
  }
});

it("gives the right dock only Issues and Pull request, Issues first, for the selected Terminal's Project", async () => {
  await openIn("Project Alpha");
  await click(label("Toggle tools panel"));
  expect(all('.tools [role="tab"]').map((tab) => tab.getAttribute("aria-label"))).toEqual(["Issues", "Pull request"]);
  expect(q('.tools [role="tab"][aria-selected="true"]')?.getAttribute("aria-label")).toBe("Issues");
  expect(host.textContent).toContain("Issues content");
  expect(q(".files-panel")).toBeNull();
  await click(label("Pull request"));
  expect(host.textContent).toContain("PR content");
  expect(q<HTMLElement>(".pr-panel")?.dataset.reset).toBe("0");
  await click(label("Pull request"));
  expect(q<HTMLElement>(".pr-panel")?.dataset.reset).toBe("1");
  await click(label("Issues"));
  expect(q<HTMLElement>(".issues-surface")?.dataset.reset).toBe("0");
  await click(label("Issues"));
  expect(q<HTMLElement>(".issues-surface")?.dataset.reset).toBe("1");
});

it("describes the empty dock without naming Files", async () => {
  await click(label("Toggle tools panel"));
  expect(host.textContent).toContain("The right dock holds Issues and Pull request");
  expect(host.textContent).not.toContain("holds Files");
});

it("says Files, Issues and Pull request are not in a Project while a projectless Terminal is selected", async () => {
  await openHome();
  await openIn("Project Alpha");
  await click(itemNamed("Terminal 1"));
  await click(label("Toggle tools panel"));
  expect(q(".tools .not-in-project")?.textContent).toContain("Not in a Project");
  expect(q(".issues-surface")).toBeNull();
  await act(async () => { window.dispatchEvent(new KeyboardEvent("keydown", { key: "E", ctrlKey: true, shiftKey: true, bubbles: true, cancelable: true })); });
  expect(q("#sidebar-files .not-in-project")?.textContent).toContain("Not in a Project");
  expect(q(".files-panel")).toBeNull();
  await click(backToTerminals());
  await click(itemNamed("Terminal 2"));
  expect(q(".tools .not-in-project")).toBeNull();
  expect(host.textContent).toContain("Issues content");
});

it("opens a Project's Files view from its row's menu, and the header returns to the Terminals", async () => {
  await openIn("Project Alpha");
  await openIn("Project Beta");
  expect(q('[role="tablist"][aria-label="Sidebar view"]')).toBeNull();
  await openFiles("Terminal 1");
  expect(all(".files-panel").map((node) => node.dataset.project)).toEqual(["1"]);
  expect(visibleTerminals().map((node) => node.dataset.project)).toEqual(["1"]);
  expect(q<HTMLElement>('nav[aria-label="Terminals"]')?.hidden).toBe(true);
  expect(backToTerminals()?.textContent).toContain("Project Alpha");
  expect(backToTerminals()?.getAttribute("aria-label")).toBe("Back to Terminals from Project Alpha");
  await click(backToTerminals());
  expect(all(".files-panel")).toHaveLength(0);
  expect(q<HTMLElement>('nav[aria-label="Terminals"]')?.hidden).toBe(false);
});

it("leaves the Files view when another Terminal opens", async () => {
  await openIn("Project Alpha");
  await openFiles("Terminal 1");
  expect(all(".files-panel")).toHaveLength(1);
  await openIn("Project Beta");
  expect(all(".files-panel")).toHaveLength(0);
});

const githubCalls = (projectId: number) =>
  calls
    .filter(({ command, args }) => ["issues_state", "list_issues", "list_pull_requests"].includes(command) && (args as { projectId: number }).projectId === projectId)
    .map(({ command, args }) => ({ command, args }));
const reload = async () => {
  await act(async () => root.unmount());
  calls = [];
  root = createRoot(host);
  await act(async () => root.render(<App />));
  await settle();
};

it("preloads the selected Terminal's Project's Issues and Pull requests in the background, once per Project", async () => {
  expect(githubCalls(1)).toEqual([]);
  await openIn("Project Alpha");
  expect(githubCalls(1)).toEqual([
    { command: "issues_state", args: { projectId: 1 } },
    { command: "list_issues", args: { projectId: 1, closed: false, mine: false, search: "" } },
    { command: "list_pull_requests", args: { projectId: 1, mine: false, search: "" } },
  ]);
  await openIn("Project Beta");
  await click(itemNamed("Terminal 1"));
  await click(itemNamed("Terminal 2"));
  await settle();
  expect(githubCalls(1)).toHaveLength(3);
  expect(githubCalls(2)).toHaveLength(3);
});

it("only checks readiness, and lists nothing, while the GitHub CLI is not ready", async () => {
  githubAvailability.current = "loggedOut";
  clearQueryCache();
  await openIn("Project Alpha");
  expect(githubCalls(1).map(({ command }) => command)).toEqual(["issues_state"]);
  expect(host.textContent).not.toContain("gh auth login");
});

it("does not preload GitHub for a Project whose folder is missing, and shows its row's Project actions disabled", async () => {
  await openIn("Project Beta");
  projects[1].missing = true;
  try {
    clearQueryCache();
    await reload();
    expect(githubCalls(2)).toEqual([]);
    expect(await menuOf(rowNamed("Terminal 1"))).toEqual(["Rename", "New terminal here", "Open Files", "Close terminal"]);
    expect(all('[role="menuitem"]').filter((node) => (node as HTMLButtonElement).disabled).map(menuLabel)).toEqual(["New terminal here", "Open Files"]);
  } finally {
    projects[1].missing = false;
  }
});

const openFile = async (name = "Terminal 1") => {
  await openFiles(name);
  await act(async () => { q(".files-panel")!.dispatchEvent(new MouseEvent("dblclick", { bubbles: true })); });
  await settle();
};
const codeVisible = (index = 0) => all(".code-stub")[index]?.dataset.visible === "true";

it("opens a file from the Files view in the Code workspace, splitting the centre, and closes the Code half with the last file", async () => {
  await openIn("Project Alpha");
  expect(q<HTMLElement>(".centre-code-half")?.hidden).toBe(true);
  await openFile();
  expect(codeVisible()).toBe(true);
  expect(q(".code-stub")?.textContent).toContain("src/main.ts");
  expect(visibleTerminals()).toHaveLength(1);
  expect(q('[role="separator"][aria-label="Resize Terminal and Code"]')).not.toBeNull();
  await click(q(".code-stub-close"));
  expect(codeVisible()).toBe(false);
  expect(q('[role="separator"][aria-label="Resize Terminal and Code"]')).toBeNull();
  expect(visibleTerminals()).toHaveLength(1);
});

it("keeps the open file when switching between the Project's Terminals", async () => {
  await openIn("Project Alpha");
  await openIn("Project Alpha");
  await openFile();
  expect(host.textContent).not.toContain("Back to terminals");
  await click(itemNamed("Terminal 1"));
  expect(codeVisible()).toBe(true);
  expect(visibleTerminals().map((node) => node.dataset.context)).toEqual(["2"]);
});

it("hides the Code half for a projectless Terminal and brings the Project's files back, mounted, with its Terminal", async () => {
  await openHome();
  await openIn("Project Alpha");
  await openFile("Terminal 2");
  const stub = all(".code-stub")[0];
  await click(itemNamed("Terminal 1"));
  expect(q<HTMLElement>(".centre-code-half")?.hidden).toBe(true);
  expect(codeVisible()).toBe(false);
  expect(all(".code-stub")[0]).toBe(stub);
  await click(itemNamed("Terminal 2"));
  expect(codeVisible()).toBe(true);
  expect(all(".code-stub")[0]).toBe(stub);
});

it("keeps each Project's Code workspace mounted when moving between Projects", async () => {
  await openIn("Project Alpha");
  await openFile();
  const stub = all(".code-stub")[0];
  await openIn("Project Beta");
  expect(all(".code-stub")[0]).toBe(stub);
  expect(codeVisible()).toBe(false);
  await click(itemNamed("Terminal 1"));
  expect(codeVisible()).toBe(true);
});

it("resets the divider to 50/50 on double click", async () => {
  await openIn("Project Alpha");
  await openFile();
  const divider = q<HTMLElement>('[role="separator"][aria-label="Resize Terminal and Code"]')!;
  const before = divider.getAttribute("aria-valuenow");
  await act(async () => { divider.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowRight", bubbles: true, cancelable: true })); });
  expect(divider.getAttribute("aria-valuenow")).not.toBe(before);
  await act(async () => { divider.dispatchEvent(new MouseEvent("dblclick", { bubbles: true })); });
  expect(divider.getAttribute("aria-valuenow")).toBe(before);
  expect(Number(divider.getAttribute("aria-valuemin"))).toBe(360);
});

it("maximizes a half without unmounting the other, and restores the split", async () => {
  await openIn("Project Alpha");
  await openFile();
  const terminal = q(".terminal-stub");
  const code = q(".code-stub");
  await click(label("Maximize Code"));
  expect(q<HTMLElement>(".centre-terminal-half")?.hidden).toBe(true);
  expect(codeVisible()).toBe(true);
  expect(q(".terminal-stub")).toBe(terminal);
  expect(label("Maximize Code")).toBeNull();
  await click(label("Restore Terminal and Code"));
  expect(q<HTMLElement>(".centre-terminal-half")?.hidden).toBe(false);
  await click(label("Maximize Terminal"));
  expect(q<HTMLElement>(".centre-code-half")?.hidden).toBe(true);
  expect(q(".code-stub")).toBe(code);
  expect(codeVisible()).toBe(false);
});

it("offers no maximize button while only one half exists", async () => {
  await openIn("Project Alpha");
  expect(label("Maximize Terminal")).toBeNull();
  expect(label("Maximize Code")).toBeNull();
});

const dividerNow = () => q('[role="separator"][aria-label="Resize Terminal and Code"]')?.getAttribute("aria-valuenow");
const nudgeDivider = () => act(async () => {
  q('[role="separator"][aria-label="Resize Terminal and Code"]')!.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowRight", bubbles: true, cancelable: true }));
});

it("gives each Project its own divider, restored when one of its Terminals is selected again", async () => {
  await openIn("Project Alpha");
  await openFile();
  const alphaDefault = dividerNow();
  await nudgeDivider();
  const alphaMoved = dividerNow();
  expect(alphaMoved).not.toBe(alphaDefault);
  await click(label("Maximize Code"));
  await openIn("Project Beta");
  expect(label("Maximize Code")).toBeNull();
  expect(visibleTerminals().map((node) => node.dataset.project)).toEqual(["2"]);
  // Choosing a Terminal of Alpha chooses its Terminal half, which restores the split at Alpha's divider.
  await act(async () => { window.dispatchEvent(new KeyboardEvent("keydown", { key: "PageUp", ctrlKey: true, bubbles: true, cancelable: true })); });
  expect(q<HTMLElement>(".centre-terminal-half")?.hidden).toBe(false);
  expect(codeVisible()).toBe(true);
  expect(dividerNow()).toBe(alphaMoved);
});

it("with session restore off, keeps the divider and the maximized half across a reload, and opens one Terminal on ~ with no files", async () => {
  localStorage.setItem("oxide:restore-session:v1", "false");
  await openIn("Project Alpha");
  await openFile();
  await nudgeDivider();
  const moved = dividerNow();
  await click(label("Maximize Terminal"));
  await reload();
  expect(rows()).toEqual([["~", "Terminal 1"]]);
  expect(all(".terminal-stub").map((node) => node.dataset.project)).toEqual([""]);
  await openIn("Project Alpha");
  expect(all(".code-stub")).toHaveLength(0);
  await openFile("Terminal 2");
  expect(dividerNow()).toBe(moved);
});

it("with session restore on, reopens the Terminals with their names, their Projects and the Code workspace", async () => {
  await openHome();
  await openIn("Project Alpha");
  await openIn("Project Alpha");
  await click(itemNamed("Terminal 2"));
  await openFile("Terminal 2");
  await reload();
  expect(terminalNames("Project Alpha")).toEqual(["Terminal 2", "Terminal 3"]);
  expect(rows()).toEqual([["~", "Terminal 1"], ["Terminal 2"], ["Terminal 3"]]);
  expect(all(".terminal-stub").map((node) => node.dataset.project)).toEqual(["", "1", "1"]);
  expect(visibleTerminals().map((node) => node.dataset.context)).toEqual(["3"]);
  expect(all(".code-stub").map((node) => node.dataset.project)).toEqual(["1"]);
});

it("with session restore on, keeps a folded group folded across a reload", async () => {
  await openIn("Project Alpha");
  await fromMenu(rowNamed("Terminal 1"), "New terminal here");
  await openIn("Project Beta");
  await fromMenu(rowNamed("Terminal 3"), "New terminal here");
  await click(headerOf("Project Alpha").querySelector(".project")!);
  await reload();
  expect(headerOf("Project Alpha").querySelector(".project")!.getAttribute("aria-expanded")).toBe("false");
  expect(headerOf("Project Alpha").querySelector(".project-count")?.textContent).toBe("2");
  expect(headerOf("Project Beta").querySelector(".project")!.getAttribute("aria-expanded")).toBe("true");
});

it("with session restore on, brings a Terminal whose Project is gone back projectless, starting outside any Project", async () => {
  await act(async () => root.unmount());
  localStorage.setItem("oxide:session:v2", JSON.stringify({
    terminals: {
      tabs: [{ id: 1, projectId: 9, name: "Terminal 1", customName: false }, { id: 2, projectId: 1, name: "api", customName: true }],
      selectedId: 1, nextId: 3,
    },
    code: [], lastHalf: {}, folded: [9],
  }));
  root = createRoot(host);
  await act(async () => root.render(<App />));
  await settle();
  expect(rows()).toEqual([["~", "Terminal 1"], ["Project Alpha", "api"]]);
  expect(all(".terminal-stub").map((node) => node.dataset.project)).toEqual(["", "1"]);
  expect(visibleTerminals().map((node) => node.dataset.context)).toEqual(["1"]);
  await move(1, "/beta/src", 2);
  expect(rows()).toEqual([["Project Beta", "Terminal 1"], ["Project Alpha", "api"]]);
  expect(JSON.parse(localStorage.getItem("oxide:session:v2")!).folded).toEqual([]);
});

it("restores a session saved by the previous version, per Project, with its Terminals and names", async () => {
  await act(async () => root.unmount());
  localStorage.removeItem("oxide:session:v2");
  localStorage.setItem("oxide:session:v1", JSON.stringify({
    terminals: {
      1: { tabs: [{ id: 1, name: "Terminal 1", customName: false }, { id: 2, name: "api", customName: true }], selectedId: 2, nextId: 3 },
      2: { tabs: [{ id: 1, name: "Terminal 1", customName: false }], selectedId: 1, nextId: 2 },
    },
    code: [], lastHalf: {},
  }));
  localStorage.setItem("oxide:terminal-session:2:1", JSON.stringify({ cwd: "/beta/src", blocks: [] }));
  root = createRoot(host);
  await act(async () => root.render(<App />));
  await settle();
  expect(terminalNames("Project Alpha")).toEqual(["Terminal 1", "api"]);
  expect(rows()).toEqual([["Terminal 1"], ["api"], ["Project Beta", "Terminal 1"]]);
  expect(visibleTerminals().map((node) => node.dataset.context)).toEqual(["2"]);
  expect(JSON.parse(localStorage.getItem("oxide:terminal-session:3")!)).toEqual({ cwd: "/beta/src", blocks: [] });
});

it("keeps the Terminal of the Project selected last in the previous version selected", async () => {
  await act(async () => root.unmount());
  localStorage.removeItem("oxide:session:v2");
  localStorage.setItem("oxide:session:v1", JSON.stringify({
    terminals: {
      1: { tabs: [{ id: 1, name: "Terminal 1", customName: false }, { id: 2, name: "api", customName: true }], selectedId: 2, nextId: 3 },
      2: { tabs: [{ id: 1, name: "Terminal 1", customName: false }, { id: 2, name: "web", customName: true }], selectedId: 2, nextId: 3 },
    },
    code: [], lastHalf: {},
  }));
  previousSelection.current = 2;
  root = createRoot(host);
  await act(async () => root.render(<App />));
  await settle();
  expect(itemNamed("web").getAttribute("aria-current")).toBe("true");
  expect(visibleTerminals().map((node) => node.dataset.context)).toEqual(["4"]);
  await reload();
  expect(calls.some((call) => call.command === "previous_selection")).toBe(false);
});

it("restores the split when the hidden half is chosen explicitly", async () => {
  await openIn("Project Alpha");
  await openIn("Project Alpha");
  await openFile();
  await click(label("Maximize Code"));
  await click(itemNamed("Terminal 1"));
  expect(q<HTMLElement>(".centre-terminal-half")?.hidden).toBe(false);
  expect(codeVisible()).toBe(true);
  await click(label("Maximize Terminal"));
  expect(codeVisible()).toBe(false);
  await openFile();
  expect(codeVisible()).toBe(true);
  expect(q<HTMLElement>(".centre-terminal-half")?.hidden).toBe(false);
});

it("opens Settings with Appearance, Terminal, Code, Session, Shortcuts, and GitHub sections, and closes them", async () => {
  await click(q(".sidebar-footer"));
  const settings = q('main[aria-label="Settings"]')!;
  const navTabs = Array.from(settings.querySelectorAll('[role="tab"]'));
  expect(navTabs.map((tab) => tab.textContent)).toEqual(["Appearance", "Terminal", "Code", "Session", "Shortcuts", "GitHub", "Updates"]);
  expect(Array.from(settings.querySelectorAll('[role="radio"]'), (radio) => radio.textContent)).toEqual([expect.stringContaining("Oxide Dark"), expect.stringContaining("Oxide Light")]);
  await click(navTabs.find((tab) => tab.textContent === "Session") ?? null);
  const restore = settings.querySelector<HTMLInputElement>('#settings-panel-session input[role="switch"]')!;
  expect(restore.checked).toBe(true);
  await click(restore);
  expect(localStorage.getItem("oxide:restore-session:v1")).toBe("false");
  await click(label("Close settings"));
  expect(q('main[aria-label="Settings"]')).toBeNull();
});

const pressKey = (init: KeyboardEventInit) =>
  act(async () => { window.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, cancelable: true, ...init })); });
const pickerOptions = () => all('[role="dialog"][aria-label="New Terminal picker"] [role="option"] .palette-name').map((node) => node.textContent?.trim());

it("opens the New Terminal picker from the sidebar's top button and with Mod+N, Home highlighted, and Enter opens a Terminal on the home folder", async () => {
  expect(label("New terminal")!.textContent).toContain("New terminal");
  expect(q('[aria-label="Open a Project"]')).toBeNull();
  await pressKey({ key: "n", ctrlKey: true });
  expect(q('[role="dialog"][aria-label="New Terminal picker"]')).not.toBeNull();
  expect(q('[role="option"][aria-selected="true"] .palette-name')?.textContent?.trim()).toBe("Home");
  await act(async () => { q("input.palette-input")!.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true })); });
  await settle();
  expect(q('[role="dialog"][aria-label="New Terminal picker"]')).toBeNull();
  expect(all(".terminal-stub").map((node) => node.dataset.project)).toEqual([""]);
  expect(terminalViews.get("1")!.startFolder).toBeNull();
  expect(rows()).toEqual([["~", "Terminal 1"]]);
});

it("closes the New Terminal picker on Esc without opening anything", async () => {
  await click(label("New terminal"));
  await act(async () => { q("input.palette-input")!.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true })); });
  expect(q('[role="dialog"][aria-label="New Terminal picker"]')).toBeNull();
  expect(rows()).toEqual([]);
});

it("lists the Projects in the picker by last use: opening or selecting one of their Terminals moves them to the top", async () => {
  await click(label("New terminal"));
  expect(pickerOptions().slice(0, 3)).toEqual(["Home", "Project Alpha", "Project Beta"]);
  await act(async () => { q("input.palette-input")!.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true })); });
  await openIn("Project Beta");
  await click(label("New terminal"));
  expect(pickerOptions().slice(0, 3)).toEqual(["Home", "Project Beta", "Project Alpha"]);
  await act(async () => { q("input.palette-input")!.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true })); });
  await openIn("Project Alpha");
  await click(itemNamed("Terminal 1"));
  await settle();
  expect(calls.filter((call) => call.command === "mark_project_used").map((call) => (call.args as { projectId: number }).projectId).at(-1)).toBe(2);
  await click(label("New terminal"));
  expect(pickerOptions().slice(0, 3)).toEqual(["Home", "Project Beta", "Project Alpha"]);
});

it("tells Core a Project was used when one of its Terminals is selected, not when a Terminal cds into it or opens there", async () => {
  const marked = () => calls.filter((call) => call.command === "mark_project_used").map((call) => (call.args as { projectId: number }).projectId);
  await openHome();
  await move(2, "/alpha/src", 1);
  await settle();
  expect(marked()).toEqual([]);
  // Core marks the Project when it starts the Terminal's shell.
  await openIn("Project Beta");
  expect(marked()).toEqual([]);
  await click(itemNamed("Terminal 1"));
  await settle();
  expect(marked()).toEqual([1]);
});

it("opens a Terminal without the picker with Mod+Shift+T: in the selected Terminal's Project, or on ~ when it has none", async () => {
  await openHome();
  await move(2, "/Users/me/Desktop", null);
  await pressKey({ key: "T", ctrlKey: true, shiftKey: true });
  expect(q('[role="dialog"][aria-label="New Terminal picker"]')).toBeNull();
  expect(rows()).toEqual([["~/Desktop", "Terminal 1"], ["~", "Terminal 2"]]);
  expect(terminalViews.get("3")!.startFolder).toBeNull();
  await openIn("Project Alpha");
  await pressKey({ key: "T", ctrlKey: true, shiftKey: true });
  expect(terminalNames("Project Alpha")).toEqual(["Terminal 3", "Terminal 4"]);
  expect(visibleTerminals().map((node) => node.dataset.project)).toEqual(["1"]);
});

it("moves through every Terminal in sidebar order with Mod+PageUp and Mod+PageDown, across groups and projectless Terminals", async () => {
  await openHome();
  await openIn("Project Alpha");
  await openHome();
  await fromMenu(rowNamed("Terminal 2"), "New terminal here");
  // Sidebar order: Terminal 1, [Project Alpha: Terminal 2, Terminal 4], Terminal 3.
  const visible = () => visibleTerminals().map((node) => node.dataset.context);
  expect(visible()).toEqual(["5"]);
  await pressKey({ key: "PageDown", ctrlKey: true });
  expect(visible()).toEqual(["4"]);
  await pressKey({ key: "PageDown", ctrlKey: true });
  expect(visible()).toEqual(["2"]);
  await pressKey({ key: "PageDown", ctrlKey: true });
  expect(visible()).toEqual(["3"]);
  await pressKey({ key: "PageUp", ctrlKey: true });
  await pressKey({ key: "PageUp", ctrlKey: true });
  expect(visible()).toEqual(["4"]);
});

it("does nothing when a former Oxide shortcut is pressed", async () => {
  await openIn("Project Alpha");
  const before = host.innerHTML;
  const callCount = calls.length;
  for (const init of [
    { key: "O", ctrlKey: true, shiftKey: true }, { key: "O", metaKey: true, shiftKey: true }, { key: "N", metaKey: true, shiftKey: true },
    { key: "m", metaKey: true, shiftKey: true }, { key: "1", metaKey: true }, { key: "1", ctrlKey: true, altKey: true },
    { key: "b", metaKey: true }, { key: ",", metaKey: true }, { key: "ArrowUp", metaKey: true }, { key: "ArrowDown", ctrlKey: true },
    { key: "Enter", metaKey: true, shiftKey: true },
  ]) {
    await act(async () => { window.dispatchEvent(new KeyboardEvent("keydown", { ...init, bubbles: true, cancelable: true })); });
  }
  expect(host.innerHTML).toBe(before);
  expect(calls).toHaveLength(callCount);
});

it("never calls the commands of removed features", () => {
  const names = calls.map((call) => call.command);
  for (const gone of ["list_threads", "create_thread", "get_settings", "detect_provider", "subscribe_board", "subscribe_usage_limits", "set_project_open", "last_selection"]) {
    expect(names).not.toContain(gone);
  }
});

const setCentreWidth = (width: number) => act(async () => {
  for (const { element, callback } of observers) {
    if (element.classList.contains("centre-workbench") && element.isConnected) {
      callback([{ contentRect: { width, height: 600 } } as ResizeObserverEntry], {} as ResizeObserver);
    }
  }
});

it("shows only the last chosen half below 720 px and restores the split above it", async () => {
  await openIn("Project Alpha");
  await openFile();
  const terminal = q(".terminal-stub");
  const code = q(".code-stub");
  await setCentreWidth(719);
  expect(q<HTMLElement>(".centre-terminal-half")?.hidden).toBe(true);
  expect(codeVisible()).toBe(true);
  expect(q(".terminal-stub")).toBe(terminal);
  await click(itemNamed("Terminal 1"));
  expect(q<HTMLElement>(".centre-code-half")?.hidden).toBe(true);
  expect(visibleTerminals()).toHaveLength(1);
  expect(q(".code-stub")).toBe(code);
  await openFile();
  expect(q<HTMLElement>(".centre-terminal-half")?.hidden).toBe(true);
  expect(codeVisible()).toBe(true);
  await setCentreWidth(720);
  expect(q<HTMLElement>(".centre-terminal-half")?.hidden).toBe(false);
  expect(q<HTMLElement>(".centre-code-half")?.hidden).toBe(false);
});

it("restores the split at the remembered divider when widened, unless a half is maximized", async () => {
  await openIn("Project Alpha");
  await openFile();
  await nudgeDivider();
  const moved = dividerNow();
  await setCentreWidth(600);
  expect(dividerNow()).toBeUndefined();
  await setCentreWidth(1000);
  expect(dividerNow()).not.toBeUndefined();
  await click(label("Maximize Code"));
  await setCentreWidth(600);
  await setCentreWidth(1000);
  expect(q<HTMLElement>(".centre-terminal-half")?.hidden).toBe(true);
  await click(label("Restore Terminal and Code"));
  expect(Number(dividerNow())).toBeGreaterThan(0);
  expect(moved).toBeDefined();
});

// A real click focuses the button first; `element.click()` does not.
const press = (element: Element | null) => act(async () => { (element as HTMLElement).focus(); (element as HTMLElement).click(); });
const focused = () => document.activeElement;

it("moves focus to the Files view's back button and, going back, to the selected Terminal", async () => {
  await openIn("Project Alpha");
  await openFiles("Terminal 1");
  expect(focused()).toBe(backToTerminals());
  await press(backToTerminals());
  expect(all(".files-panel")).toHaveLength(0);
  expect(focused()).toBe(itemNamed("Terminal 1"));
});

it("keeps focus on the pressed button when a half is maximized or restored", async () => {
  await openIn("Project Alpha");
  await openFile();
  await press(label("Maximize Code"));
  expect(focused()).toBe(label("Restore Terminal and Code"));
  await press(label("Restore Terminal and Code"));
  expect(focused()).toBe(label("Maximize Code"));
  await press(label("Maximize Terminal"));
  expect(focused()).toBe(label("Restore Terminal and Code"));
});

it("orders the tab stops sidebar, Terminal half, Code half, dock", async () => {
  await openIn("Project Alpha");
  await openFile();
  await click(backToTerminals());
  const follows = (a: Element | null, b: Element | null) => Boolean(a!.compareDocumentPosition(b!) & Node.DOCUMENT_POSITION_FOLLOWING);
  expect(follows(q('nav[aria-label="Terminals"]'), q(".centre-terminal-half"))).toBe(true);
  expect(follows(q(".centre-terminal-half"), q(".centre-code-half"))).toBe(true);
  expect(follows(q(".centre-code-half"), q('aside[aria-label="Tools panel"]'))).toBe(true);
  await openFiles("Terminal 1");
  expect(follows(backToTerminals(), q(".files-panel"))).toBe(true);
  expect(follows(q(".files-panel"), q(".centre-terminal-half"))).toBe(true);
});

it("moves focus into the Code half when a file opens", async () => {
  await openIn("Project Alpha");
  await openFile();
  expect(q(".centre-code-half")!.contains(focused())).toBe(true);
});

it("leaves no empty Code half when the requested file fails to open", async () => {
  await openIn("Project Alpha");
  failingOpens.current = true;
  await openFile();
  expect(codeVisible()).toBe(false);
  expect(q<HTMLElement>(".centre-code-half")?.hidden).toBe(true);
  expect(visibleTerminals()).toHaveLength(1);
});

it("opens a group header's menu from the keyboard, under the focused button", async () => {
  await openIn("Project Beta");
  await openIn("Project Beta");
  const button = headerOf("Project Beta").querySelector<HTMLElement>(".project")!;
  button.getBoundingClientRect = () => ({ left: 40, bottom: 90, top: 60, right: 200, width: 160, height: 30, x: 40, y: 60, toJSON: () => ({}) });
  await act(async () => { button.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: 0, clientY: 0 })); });
  expect(all('[role="menuitem"]').map(menuLabel)).toEqual(["New terminal here", "Open Files", revealInFileManagerLabel(), "Copy path", "Close all terminals"]);
  expect(q<HTMLElement>(".context-menu")?.style.left).toBe("40px");
});

it("does not carry a row's menu entries over to the next right-click", async () => {
  await openIn("Project Beta");
  await menuOf(rowNamed("Terminal 1"));
  expect(await menuOf(q(".sidebar-footer")!)).toEqual(["New terminal…", "Settings"]);
});
