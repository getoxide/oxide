import { HomeIcon, MarkGithubIcon, RepoIcon } from "@primer/octicons-react";
import { GithubSetup } from "../settings/GithubSetup";
import { open } from "@tauri-apps/plugin-dialog";
import { useEffect, useId, useMemo, useRef, useState } from "react";
import { commands, type AppError, type GithubRepository, type Project } from "../bindings";
import { displayPath } from "../terminal/headerLines";
import { matchActions, moveHighlight, PALETTE_ACTIONS, pickerRows, type PaletteActionId, type PickerRow } from "./pickerSearch";

type Result<T> = { status: "ok"; data: T } | { status: "error"; error: AppError };

type FormKind = "new-project" | "clone-url" | "clone-github";
type Step = { label: string; placeholder: string; initial: string };

type Stage =
  | { kind: "search" }
  | { kind: "github" }
  | { kind: "form"; form: FormKind; repo?: string };

const GITHUB_SEARCH_DELAY_MS = 200;

function stepsFor(form: FormKind, defaultParent: string): Step[] {
  const parent: Step = { label: "Parent folder", placeholder: "~/Developer", initial: defaultParent };
  switch (form) {
    case "new-project":
      return [{ label: "Project name", placeholder: "my-project", initial: "" }, parent];
    case "clone-url":
      return [
        { label: "Git URL", placeholder: "https://github.com/owner/repo.git", initial: "" },
        parent,
      ];
    case "clone-github":
      return [parent];
  }
}

function describeStage(stage: Stage): string {
  if (stage.kind === "search") return "New terminal in…";
  if (stage.kind === "github") return "Search your GitHub repositories";
  if (stage.form === "clone-github") return `Clone ${stage.repo}`;
  return {
    "new-project": "Create a new Project",
    "clone-url": "Clone from a Git URL",
  }[stage.form];
}

/**
 * The New Terminal picker: where to open a Terminal. Home first and highlighted, then the known
 * Projects by last use (see `pickerRows`); at the bottom, register a Project (an existing folder,
 * a new `git init` folder, a clone from a URL or from the user's GitHub repositories) to open a
 * Terminal in it. Click a row, or use ↑/↓ to pick, Enter to confirm and Esc to step back.
 */
export function NewTerminalPicker({
  projects,
  defaultParent,
  onClose,
  onOpenHome,
  onOpenProject,
}: {
  projects: Project[];
  defaultParent: string;
  onClose: () => void;
  /** Home was picked: open a Terminal on the home folder. */
  onOpenHome: () => void;
  /** A Project was picked, or just registered: open a Terminal in it. */
  onOpenProject: (project: Project) => void;
}) {
  const [stage, setStage] = useState<Stage>({ kind: "search" });
  const [step, setStep] = useState(0);
  const [values, setValues] = useState<string[]>([]);
  const [query, setQuery] = useState("");
  const [highlight, setHighlight] = useState(0);
  const [repositories, setRepositories] = useState<GithubRepository[]>([]);
  const [githubRevision, setGithubRevision] = useState(0);
  const [searching, setSearching] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const input = useRef<HTMLInputElement>(null);
  const list = useRef<HTMLUListElement>(null);
  const listId = useId();

  const steps = useMemo(
    () => (stage.kind === "form" ? stepsFor(stage.form, defaultParent) : []),
    [stage, defaultParent],
  );

  const projectRows = useMemo(
    () => (stage.kind === "search" ? pickerRows(projects, query) : []),
    [stage, projects, query],
  );
  const noProjectMatches = !projectRows.some((row) => row.kind === "project");
  const actionRows = useMemo(() => {
    if (stage.kind !== "search") return [];
    const matched = matchActions(query);
    if (noProjectMatches && query.trim() !== "") {
      const seen = new Set(matched.map((a) => a.id));
      return [...matched, ...PALETTE_ACTIONS.filter((a) => !seen.has(a.id))];
    }
    return matched;
  }, [stage, noProjectMatches, query]);
  const rowCount =
    stage.kind === "search" ? projectRows.length + actionRows.length : stage.kind === "github" ? repositories.length : 0;
  const activeIndex = Math.min(highlight, Math.max(0, rowCount - 1));

  useEffect(() => {
    list.current?.querySelector('[aria-selected="true"]')?.scrollIntoView?.({ block: "nearest" });
  }, [activeIndex, rowCount, stage, query]);

  useEffect(() => {
    input.current?.focus();
  }, [stage, step]);

  // GitHub search runs through `gh` on the user's request: once typing settles.
  useEffect(() => {
    if (stage.kind !== "github") return;
    let current = true;
    const timer = setTimeout(() => {
      setSearching(true);
      void commands.searchGithubRepositories(query).then((res: Result<GithubRepository[]>) => {
        if (!current) return;
        setSearching(false);
        if (res.status === "ok") {
          setRepositories(res.data);
          setError(null);
        } else {
          setRepositories([]);
          setError(res.error.message);
        }
      });
    }, GITHUB_SEARCH_DELAY_MS);
    return () => {
      current = false;
      clearTimeout(timer);
    };
  }, [stage.kind, query, githubRevision]);

  const goTo = (next: Stage, initialValues: string[] = []) => {
    setStage(next);
    setStep(0);
    setValues(initialValues);
    setQuery("");
    setHighlight(0);
    setError(null);
  };

  const back = () => {
    if (stage.kind === "search") onClose();
    else if (stage.kind === "form" && step > 0) {
      setStep(step - 1);
      setError(null);
    } else if (stage.kind === "form" && stage.form === "clone-github") goTo({ kind: "github" });
    else goTo({ kind: "search" });
  };

  const register = async (run: () => Promise<Result<Project>>) => {
    setBusy(true);
    setError(null);
    const res = await run();
    setBusy(false);
    if (res.status === "ok") {
      onOpenProject(res.data);
      onClose();
    } else setError(res.error.message);
  };

  const submit = (form: FormKind, repo: string | undefined, all: string[]) => {
    switch (form) {
      case "new-project":
        return register(() => commands.createProject(all[1], all[0]));
      case "clone-url":
        return register(() => commands.cloneProject(all[0], all[1]));
      case "clone-github":
        return register(() => commands.cloneGithubRepository(repo ?? "", all[0]));
    }
  };

  const chooseAction = (id: PaletteActionId) => {
    if (id === "add-folder") {
      setBusy(true);
      setError(null);
      void open({ directory: true, multiple: false, title: "Choose a Project folder" })
        .then((path) => {
          if (path) return register(() => commands.addProject(path));
        })
        .catch((reason: unknown) => setError(reason instanceof Error ? reason.message : String(reason)))
        .finally(() => setBusy(false));
    } else if (id === "clone-github") goTo({ kind: "github" });
    else goTo({ kind: "form", form: id });
  };

  const chooseRow = (row: PickerRow) => {
    if (row.kind === "home") onOpenHome();
    else onOpenProject(row.project);
    onClose();
  };

  const chooseRepository = (repo: GithubRepository) =>
    goTo({ kind: "form", form: "clone-github", repo: repo.nameWithOwner });

  const enter = () => {
    if (busy) return;
    if (stage.kind === "search") {
      const row = projectRows[activeIndex];
      if (row) {
        chooseRow(row);
        return;
      }
      const action = actionRows[activeIndex - projectRows.length];
      if (action) chooseAction(action.id);
    } else if (stage.kind === "github") {
      const repo = repositories[activeIndex];
      if (repo) chooseRepository(repo);
    } else {
      const typed = (values[step] ?? steps[step].initial).trim();
      if (typed === "") return;
      const all = steps.map((s, i) => (i === step ? typed : (values[i] ?? s.initial).trim()));
      if (step < steps.length - 1) {
        setValues(all);
        setStep(step + 1);
        setError(null);
      } else void submit(stage.form, stage.repo, all);
    }
  };

  const onKeyDown = (e: React.KeyboardEvent) => {
    if (e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      back();
    } else if (e.key === "Enter") {
      e.preventDefault();
      enter();
    } else if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      setHighlight(moveHighlight(activeIndex, rowCount, e.key === "ArrowDown" ? 1 : -1));
    }
  };

  const inForm = stage.kind === "form";
  const field = inForm ? steps[step] : null;
  const value = field ? (values[step] ?? field.initial) : query;

  return (
    <div className="modal-backdrop palette-backdrop" onMouseDown={onClose}>
      <div
        className="palette"
        role="dialog"
        aria-label="New Terminal picker"
        onMouseDown={(e) => e.stopPropagation()}
      >
        <div className="palette-title">
          {describeStage(stage)}
          {field && steps.length > 1 && (
            <span className="palette-step">
              {" "}
              · {step + 1}/{steps.length}
            </span>
          )}
        </div>
        <input
          ref={input}
          className="palette-input"
          aria-label={field?.label ?? "Search"}
          role={inForm ? undefined : "combobox"}
          aria-expanded={inForm ? undefined : true}
          aria-autocomplete={inForm ? undefined : "list"}
          aria-controls={inForm ? undefined : listId}
          aria-activedescendant={!inForm && rowCount > 0 ? `${listId}-${activeIndex}` : undefined}
          placeholder={field?.placeholder ?? (stage.kind === "github" ? "owner/repository" : "Home or a Project")}
          value={value}
          disabled={busy}
          spellCheck={false}
          autoCapitalize="off"
          autoCorrect="off"
          onChange={(e) => {
            if (inForm) {
              const next = [...values];
              next[step] = e.target.value;
              setValues(next);
            } else {
              setQuery(e.target.value);
              setHighlight(0);
            }
          }}
          onKeyDown={onKeyDown}
        />
        {field && <div className="palette-hint">{field.label} · Enter to continue · Esc to go back</div>}
        {busy && <p className="palette-hint">Working…</p>}
        {error && stage.kind !== "github" && <p className="error palette-error">{error}</p>}
        {stage.kind === "search" && (
          <ul ref={list} id={listId} className="palette-list" role="listbox" aria-label="Results">
            {projectRows.map((row, i) => (
              <li key={row.kind === "home" ? "home" : row.project.id} id={`${listId}-${i}`} role="option" aria-selected={i === activeIndex}
                onPointerMove={() => setHighlight(i)} onMouseDown={(event) => event.preventDefault()}
                onClick={() => chooseRow(row)}>
                {row.kind === "home" ? <>
                  <span className="palette-name">
                    <HomeIcon size={14} /> Home
                  </span>
                  <span className="palette-detail">~</span>
                </> : <>
                  <span className="palette-name">
                    <RepoIcon size={14} /> {row.project.name}
                  </span>
                  <span className="palette-detail">{displayPath(row.project.path)}</span>
                </>}
              </li>
            ))}
            {!projectRows.some((row) => row.kind === "project") && query.trim() !== "" && (
              <li className="palette-empty" role="presentation">No matching Projects</li>
            )}
            {actionRows.map((a, i) => (
              <li
                key={a.id}
                role="option"
                id={`${listId}-${projectRows.length + i}`}
                className="palette-action"
                aria-selected={projectRows.length + i === activeIndex}
                onPointerMove={() => setHighlight(projectRows.length + i)} onMouseDown={(event) => event.preventDefault()}
                onClick={() => chooseAction(a.id)}
              >
                {a.label}
              </li>
            ))}
            {rowCount === 0 && <li className="palette-empty" role="presentation">No match</li>}
          </ul>
        )}
        {stage.kind === "github" && (
          error ? <GithubSetup guidance={error} onReady={() => { setError(null); setGithubRevision((v) => v + 1); }} /> :
          <ul ref={list} id={listId} className="palette-list" role="listbox" aria-label="GitHub repositories">
            {repositories.map((r, i) => (
              <li key={r.nameWithOwner} id={`${listId}-${i}`} role="option" aria-selected={i === activeIndex}
                onPointerMove={() => setHighlight(i)} onMouseDown={(event) => event.preventDefault()}
                onClick={() => chooseRepository(r)}>
                <span className="palette-name">
                  <MarkGithubIcon size={14} /> {r.nameWithOwner}
                </span>
                <span className="palette-detail">{r.description}</span>
              </li>
            ))}
            {repositories.length === 0 && !error && (
              <li className="palette-empty">{searching ? "Searching…" : "No repository found"}</li>
            )}
          </ul>
        )}
      </div>
    </div>
  );
}
