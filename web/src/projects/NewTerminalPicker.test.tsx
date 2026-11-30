// @vitest-environment jsdom
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, expect, it, vi } from "vitest";
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { open } from "@tauri-apps/plugin-dialog";
import { NewTerminalPicker } from "./NewTerminalPicker";

vi.mock("@tauri-apps/plugin-dialog", () => ({ open: vi.fn() }));

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
Object.defineProperty(Element.prototype, "scrollIntoView", { configurable: true, value: vi.fn() });
const container = document.createElement("div");
document.body.append(container);
const root = createRoot(container);
afterEach(() => {
  act(() => root.render(null));
  clearMocks();
  vi.useRealTimers();
});

const projects = [
  { id: 1, name: "oxide", path: "/code/oxide", hidden: false, missing: false, lastUsed: null },
  { id: 2, name: "uni", path: "/code/uni", hidden: false, missing: false, lastUsed: "2026-11-01T00:00:00.000Z" },
];
const keydown = (key: string) => act(() =>
  container.querySelector("input")!.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true })));
const optionTexts = () => Array.from(container.querySelectorAll<HTMLElement>('[role="option"]')).map((row) =>
  row.querySelector(".palette-name")?.textContent?.trim() ?? row.textContent);
const typeQuery = (text: string) => act(() => {
  const search = container.querySelector("input")!;
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(search, text);
  search.dispatchEvent(new Event("input", { bubbles: true }));
});

it("lists Home, then the used Projects, then the others, with Home highlighted", () => {
  act(() => root.render(<NewTerminalPicker projects={projects} defaultParent="/code"
    onOpenHome={() => {}} onOpenProject={() => {}} onClose={() => {}} />));
  expect(container.querySelector('[role="dialog"]')?.getAttribute("aria-label")).toBe("New Terminal picker");
  expect(optionTexts().slice(0, 3)).toEqual(["Home", "uni", "oxide"]);
  expect(container.querySelector('[role="option"][aria-selected="true"] .palette-name')?.textContent?.trim()).toBe("Home");
});

it("opens a Terminal on the home folder with Enter at once", () => {
  const onOpenHome = vi.fn();
  const onOpenProject = vi.fn();
  const onClose = vi.fn();
  act(() => root.render(<NewTerminalPicker projects={projects} defaultParent="/code"
    onOpenHome={onOpenHome} onOpenProject={onOpenProject} onClose={onClose} />));
  keydown("Enter");
  expect(onOpenHome).toHaveBeenCalledOnce();
  expect(onOpenProject).not.toHaveBeenCalled();
  expect(onClose).toHaveBeenCalledOnce();
});

it("closes on Esc without opening anything", () => {
  const onOpenHome = vi.fn();
  const onOpenProject = vi.fn();
  const onClose = vi.fn();
  act(() => root.render(<NewTerminalPicker projects={projects} defaultParent="/code"
    onOpenHome={onOpenHome} onOpenProject={onOpenProject} onClose={onClose} />));
  keydown("Escape");
  expect(onClose).toHaveBeenCalledOnce();
  expect(onOpenHome).not.toHaveBeenCalled();
  expect(onOpenProject).not.toHaveBeenCalled();
});

it("filters by typing and opens the highlighted match", () => {
  const onOpenProject = vi.fn();
  act(() => root.render(<NewTerminalPicker projects={projects} defaultParent="/code"
    onOpenHome={() => {}} onOpenProject={onOpenProject} onClose={() => {}} />));
  typeQuery("oxi");
  expect(optionTexts()[0]).toBe("oxide");
  keydown("Enter");
  expect(onOpenProject).toHaveBeenCalledWith(projects[0]);
});

it("opens the clicked Project rather than the keyboard-highlighted row", () => {
  const onPickProject = vi.fn();
  const onClose = vi.fn();
  act(() => root.render(<NewTerminalPicker projects={projects} defaultParent="/code"
    onOpenHome={() => {}} onOpenProject={onPickProject} onClose={onClose} />));
  const oxide = container.querySelectorAll<HTMLElement>('[role="option"]')[2];
  act(() => oxide.querySelector<HTMLElement>(".palette-name")!.click());
  expect(onPickProject).toHaveBeenCalledWith(projects[0]);
  expect(onClose).toHaveBeenCalledTimes(1);
});

it("moves through the rows with the arrow keys and opens the highlighted Project", () => {
  const onPickProject = vi.fn();
  act(() => root.render(<NewTerminalPicker projects={projects} defaultParent="/code"
    onOpenHome={() => {}} onOpenProject={onPickProject} onClose={() => {}} />));
  const search = container.querySelector("input")!;
  act(() => search.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true })));
  act(() => search.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true })));
  act(() => search.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowUp", bubbles: true })));
  act(() => search.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true })));
  expect(onPickProject).toHaveBeenCalledWith(projects[1]);
});

it("updates the active row on pointer movement without moving focus from Search", () => {
  const onPickProject = vi.fn();
  act(() => root.render(<NewTerminalPicker projects={projects} defaultParent="/code"
    onOpenHome={() => {}} onOpenProject={onPickProject} onClose={() => {}} />));
  const search = container.querySelector("input")!;
  const row = container.querySelectorAll<HTMLElement>('[role="option"]')[1];
  act(() => row.dispatchEvent(new Event("pointermove", { bubbles: true })));
  expect(row.getAttribute("aria-selected")).toBe("true");
  expect(search.getAttribute("aria-activedescendant")).toBe(row.id);
  const mouseDown = new MouseEvent("mousedown", { bubbles: true, cancelable: true });
  act(() => row.dispatchEvent(mouseDown));
  expect(mouseDown.defaultPrevented).toBe(true);
  expect(document.activeElement).toBe(search);
  act(() => search.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true })));
  expect(onPickProject).toHaveBeenCalledWith(projects[1]);
});

it.each([
  ["Create a new Project (git init)", "Project name"],
  ["Clone a repository from a Git URL", "Git URL"],
])("opens the clicked action %s independently of the highlighted Project", (label, field) => {
  const onPickProject = vi.fn();
  act(() => root.render(<NewTerminalPicker projects={projects} defaultParent="/code"
    onOpenHome={() => {}} onOpenProject={onPickProject} onClose={() => {}} />));
  const action = Array.from(container.querySelectorAll<HTMLElement>('[role="option"]')).find((row) => row.textContent === label)!;
  act(() => action.click());
  expect(container.querySelector("input")?.getAttribute("aria-label")).toBe(field);
  expect(onPickProject).not.toHaveBeenCalled();
});

it("opens the native folder picker and registers the chosen folder", async () => {
  vi.mocked(open).mockResolvedValueOnce("C:/projects/demo");
  const onOpenProject = vi.fn();
  const onClose = vi.fn();
  mockIPC((command, args) => {
    if (command === "add_project") {
      expect(args).toMatchObject({ path: "C:/projects/demo" });
      return projects[0];
    }
    throw new Error(`Unexpected command: ${command}`);
  });
  act(() => root.render(<NewTerminalPicker projects={projects} defaultParent="/code"
    onOpenHome={() => {}} onOpenProject={onOpenProject} onClose={onClose} />));
  await act(async () => {
    Array.from(container.querySelectorAll<HTMLElement>('[role="option"]'))
      .find((row) => row.textContent === "Add a local folder as a Project")!.click();
  });
  expect(open).toHaveBeenCalledWith(expect.objectContaining({ directory: true, multiple: false }));
  expect(onOpenProject).toHaveBeenCalledWith(projects[0]);
  expect(onClose).toHaveBeenCalledOnce();
});

it("keeps the palette open when the folder picker is cancelled", async () => {
  vi.mocked(open).mockResolvedValueOnce(null);
  const onClose = vi.fn();
  act(() => root.render(<NewTerminalPicker projects={[]} defaultParent="/code"
    onOpenHome={() => {}} onOpenProject={() => {}} onClose={onClose} />));
  await act(async () => {
    Array.from(container.querySelectorAll<HTMLElement>('[role="option"]'))
      .find((row) => row.textContent === "Add a local folder as a Project")!.click();
  });
  expect(onClose).not.toHaveBeenCalled();
  expect(container.querySelector('input')?.getAttribute('aria-label')).toBe('Search');
});

it("chooses the clicked GitHub repository rather than the first result", async () => {
  vi.useFakeTimers();
  mockIPC((command) => {
    if (command === "search_github_repositories") return [
      { nameWithOwner: "demo/oxide", description: "Desktop app", isPrivate: false },
      { nameWithOwner: "demo/uni", description: "Another Project", isPrivate: false },
    ];
    throw new Error(`Unexpected command: ${command}`);
  });
  act(() => root.render(<NewTerminalPicker projects={projects} defaultParent="/code"
    onOpenHome={() => {}} onOpenProject={() => {}} onClose={() => {}} />));
  act(() => Array.from(container.querySelectorAll<HTMLElement>('[role="option"]'))
    .find((row) => row.textContent === "Clone one of your GitHub repositories")!.click());
  await act(async () => { await vi.advanceTimersByTimeAsync(200); });
  act(() => container.querySelectorAll<HTMLElement>('[role="option"]')[1].click());
  expect(container.querySelector(".palette-title")?.textContent).toBe("Clone demo/uni");
  expect(container.querySelector("input")?.getAttribute("aria-label")).toBe("Parent folder");
});

it("keeps the active descendant valid when asynchronous results shrink", () => {
  const render = (items: typeof projects) => root.render(<NewTerminalPicker projects={items} defaultParent="/code"
    onOpenHome={() => {}} onOpenProject={() => {}} onClose={() => {}} />);
  act(() => render(projects));
  act(() => container.querySelector("input")!.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowUp", bubbles: true })));
  act(() => render([]));
  const active = container.querySelector('[role="option"][aria-selected="true"]')!;
  expect(active.textContent).toBe("Clone one of your GitHub repositories");
  expect(container.querySelector("input")?.getAttribute("aria-activedescendant")).toBe(active.id);
});

it("keeps all bottom action buttons visible when a search query matches no Project", () => {
  act(() => root.render(<NewTerminalPicker projects={projects} defaultParent="/code"
    onOpenHome={() => {}} onOpenProject={() => {}} onClose={() => {}} />));
  const search = container.querySelector("input")!;
  act(() => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(search, "does-not-exist");
    search.dispatchEvent(new Event("input", { bubbles: true }));
  });

  expect(container.querySelector(".palette-empty")?.textContent).toBe("No matching Projects");
  const options = Array.from(container.querySelectorAll<HTMLElement>('[role="option"]'));
  expect(options.map((o) => o.textContent)).toEqual([
    "Add a local folder as a Project",
    "Create a new Project (git init)",
    "Clone a repository from a Git URL",
    "Clone one of your GitHub repositories",
  ]);

  act(() => options[1].click());
  expect(container.querySelector("input")?.getAttribute("aria-label")).toBe("Project name");
});

it.each([
  ["Create a new Project (git init)", "create_project", ["demo", "/code"], { parent: "/code", name: "demo" }],
  ["Clone a repository from a Git URL", "clone_project", ["https://example.com/demo.git", "/code"], { url: "https://example.com/demo.git", parent: "/code" }],
])("registers the Project of %s and hands it on to open a Terminal in it", async (action, command, answers, expected) => {
  const created = { id: 9, name: "demo", path: "/code/demo", hidden: false, missing: false, lastUsed: null };
  const onOpenProject = vi.fn();
  const onClose = vi.fn();
  mockIPC((name, args) => {
    if (name === command) {
      expect(args).toMatchObject(expected);
      return created;
    }
    throw new Error(`Unexpected command: ${name}`);
  });
  act(() => root.render(<NewTerminalPicker projects={projects} defaultParent="/code"
    onOpenHome={() => {}} onOpenProject={onOpenProject} onClose={onClose} />));
  act(() => Array.from(container.querySelectorAll<HTMLElement>('[role="option"]')).find((row) => row.textContent === action)!.click());
  for (const answer of answers) {
    typeQuery(answer);
    await act(async () => {
      container.querySelector("input")!.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
    });
  }
  expect(onOpenProject).toHaveBeenCalledWith(created);
  expect(onClose).toHaveBeenCalledOnce();
});
