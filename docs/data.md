# Data dictionary

What Oxide stores on disk, one table per store: each field or key, its type, its valid values, the crate that owns it, whether it is live or a leftover, and when it is written. Read it before adding a field, a key or a migration, and before trusting a field that looks unused. The code is the contract; this file says where to look.

"Live" means current code reads or writes it. "Leftover" means it is kept (for a rollback, for an older version's data, or because dropping it costs a migration) but nothing reads it. Terms (Project, Terminal) are those of [GLOSSARY.md](../GLOSSARY.md).

## Where the files live

One folder holds everything except the Terminals' own data: Oxide's home. `~` is `HOME`, or `USERPROFILE` when `HOME` is unset (the same code runs on every OS; `oxide_home_dir` in `crates/oxide-app/src/lib.rs`).

| Build | Home folder | Notes |
| --- | --- | --- |
| Release | `~/.oxide` | Always; `OXIDE_HOME` is ignored ([ADR-0016](adr/0016-security-boundaries.md)) |
| Development (debug) | `~/.oxide-dev` | Or the absolute folder in `OXIDE_HOME` when it is missing, empty or already an Oxide home, and not `~/.oxide` |

| OS | Release home |
| --- | --- |
| macOS, Linux | `$HOME/.oxide` |
| Windows | `%USERPROFILE%\.oxide` |

The home is made private to the user when Core opens it (`oxide_platform::fs::prepare_private_home`, `crates/oxide-platform/src/fs.rs`). Files written by Oxide into it are private too.

| Path in the home | Store | Owner crate | Section |
| --- | --- | --- | --- |
| `oxide.db` (+ `-wal`, `-shm`, `oxide.db.bak-<version>`) | SQLite database | `oxide-core` | [oxide.db](#oxidedb) |
| `ui-state.json` | JSON key-value file | `oxide-ui` | [ui-state.json](#ui-statejson) |
| `processes.json` | JSON list | `oxide-platform`, opened by `oxide-core` | [processes.json](#processesjson) |
| `language-servers.json` | JSON object | `oxide-core` | [language-servers.json](#language-serversjson) |
| `tools/` | Downloaded programs | `oxide-core` | [tools/](#tools) |

Nothing else in the home is a store. Temporary files (`.ui-state-<pid>.tmp`, `processes.json.<pid>.tmp`) exist only while a write is in progress.

## oxide.db

Owner: `oxide-core` (`crates/oxide-core/src/db.rs`, `lib.rs`). SQLite in WAL mode. The schema is the list `MIGRATIONS`; `PRAGMA user_version` is the number of migrations applied. Before applying a migration Oxide copies the file to `oxide.db.bak-<version being left>`. A database written before the baseline existed (`application_id` 0) is adopted in place by `adopt_legacy`, which keeps its Projects and the `selection` row and drops every other table (ADR-0018).

### Migrations

| Version | What it does |
| --- | --- |
| `user_version` 1 | Baseline: sets `application_id` 1331185988 ("OXID"); creates `projects` and `app_state` |
| `user_version` 2 | Adds `projects.last_used_at`; seeds it from `opened_at` |
| `user_version` 3 | Adds `projects.trusted` (NULL = undecided, 0 = restricted, 1 = trusted) |

### projects

One row per folder Oxide knows as a Project, whether the user opened it or a scan found it.

| Column | Type | Valid values | Status | Written when |
| --- | --- | --- | --- | --- |
| `projects.id` | INTEGER PRIMARY KEY | Assigned by SQLite; Core exposes it as `u32` | Live | On insert |
| `projects.name` | TEXT NOT NULL | The folder's name (its full path for a root folder) | Live | On insert, by `add_project`, `rescan_projects`, create and clone |
| `projects.path` | TEXT NOT NULL UNIQUE | Canonical absolute path of the folder | Live | On insert; `INSERT OR IGNORE`, so opening a folder twice yields one row |
| `projects.created_at` | TEXT NOT NULL | UTC ISO-8601, `%Y-%m-%dT%H:%M:%fZ` | Live, not shown | Default on insert |
| `projects.hidden` | INTEGER NOT NULL | `0` or `1`; default `0` | Live as a filter (`hidden = 0` rows are the known Projects); no product code sets it to `1` | Reset to `0` by `add_project` (which `add_terminal_project` calls); only tests write `1` |
| `projects.opened_at` | TEXT, NULL allowed | UTC ISO-8601 or NULL | **Leftover: kept, no longer read** ([ADR-0023](adr/0023-terminals-follow-their-folder-into-projects.md)). Migration 2 copied it once into `last_used_at`; `adopt_legacy` still fills it when it converts an old database | Never written by current code: NULL on rows inserted since the baseline |
| `projects.acted_upon` | INTEGER NOT NULL | `0` or `1`; default `0` | Live: Oxide fetches the Project's remote in the background only when `1` | `mark_project_acted_upon` (a Terminal command, a branch switch, or Oxide creating or cloning the folder); never reset |
| `projects.last_used_at` | TEXT, NULL allowed | UTC ISO-8601 or NULL while never used | Live: orders the New Terminal picker | `mark_project_used`, when the user opens or selects one of the Project's Terminals |
| `projects.trusted` | INTEGER, NULL allowed | NULL (undecided), `0` (restricted), or `1` (trusted); default NULL | Live: Core starts language servers for the Project only when `1` | `create_project` sets `1` for newly created empty folders; `set_project_trusted` writes `1` or `0` from the trust dialog or Language popover |

### app_state

Small app-level facts as text rows. Only the keys below exist; a new key needs a row here.

| Column | Type | Valid values | Status | Written when |
| --- | --- | --- | --- | --- |
| `app_state.key` | TEXT PRIMARY KEY | One of the keys below | Live | On upsert |
| `app_state.value` | TEXT NOT NULL | Text; JSON for every key below | Live | On upsert |

| Key | Value | Status | Written when |
| --- | --- | --- | --- |
| `app_state.terminal_settings` | JSON `{"shell": ..., "loadUserConfig": bool}`; `shell` is `default`, `zsh`, `bash`, `powershell` or `pwsh`, and must be supported on this OS (ADR-0016) or the default is used. Default: `{"shell":"default","loadUserConfig":true}` | Live; read by `terminal_settings` (type `TerminalSettings`, `crates/oxide-core/src/terminal.rs`; `ShellKind`, `crates/oxide-platform/src/terminal.rs`) | `set_terminal_settings`, when the user saves Terminal settings |
| `app_state.project_scan_roots` | JSON array of folder path strings (tilde-expanded against `user_home`). Absent means scan `user_home` | Live; read by `project_scan_roots` and `rescan_projects` (`crates/oxide-core/src/projects.rs`) | `set_project_scan_roots`, when the user edits Project scan folders in Settings |
| `app_state.ssh_hosts` | JSON array of the SSH hosts added in Oxide: `{"alias", "address", "user": string or null, "port", "keyFile": string or null}`; `keyFile` is a path under `~/.ssh`. No password, passphrase or other secret ([ADR-0034](adr/0034-the-footer-reads-the-machine.md)) | Live; read by `oxide_ssh_hosts` (type `SshHost`, `crates/oxide-core/src/ssh_hosts.rs`) | `save_ssh_host` and `delete_ssh_host`, when the user adds, edits or deletes a host |
| `app_state.selection` | JSON `[project_id, terminal_id or null]` | Leftover from the version that kept Terminals per Project; read by nothing | Not written by current code; `adopt_legacy` keeps it |

Other rows an older version left (`favourite_models`, `last_scan`, ...) are not read; `adopt_legacy` drops them when it converts an old database.

## ui-state.json

Owner: `oxide-ui` (`crates/oxide-ui/src/storage.rs`, `UiStorage`). One JSON object, key to JSON value, in the home. Best-effort: a missing or corrupt file reads as empty, a value that does not parse reads as absent, and each write replaces the file atomically through a private temporary file. Interface preferences and the saved session live here; Terminal shell settings are in `oxide.db` (`app_state.terminal_settings`), not here. Keys are declared in `storage::keys`; preferences are read and written through the typed functions of `crates/oxide-ui/src/preferences/`; a `<context>` key is the prefix plus an id.

| Key | Value | Status | Written when |
| --- | --- | --- | --- |
| `oxide:appearance:v1` | `Appearance` (`crates/oxide-ui/src/theme/mod.rs`): `themeName` (`Oxide Dark`, `Oxide Light` or the system theme name), `fonts` and `typography` per role (`ui`, `code`, `terminal`, optional `surfaces`). An invalid value falls back to the default | Live | `preferences::set_appearance`, from Settings |
| `oxide:code-editor:v1` | `CodeEditorSettings` (`crates/oxide-ui/src/preferences/code_editor.rs`): tab size, spaces, wrapping, line numbers, minimap, whether wide tables scroll or wrap in the Markdown preview (`markdownTables`: `scroll` or `wrap`; absent counts as `scroll`) and the other editor options; normalised on load | Live | `preferences::set_code_editor`, from Settings |
| `oxide:cursor-movement:v1` | `instant`, `smooth`, `elastic` or `snappy`; *Cursor movement* in Terminals. Absent or unknown means `smooth` | Live; read at launch | Settings -> Terminal |
| `oxide:auto-open-pull-requests:v1` | bool; whether a new pull request opens in its Terminal's dock on its own (absent counts as `true`) | Live | `set_auto_open_pull_requests`, from Settings -> GitHub |
| `oxide:merged-pr-linger-secs:v1` | u64; seconds a newly merged PR stays visible in the PR list before disappearing (`0`, `3`, `5`, `10`, `15` or `30`; default `5`) | Live | `set_merged_pr_linger_secs`, from Settings -> GitHub |
| `oxide:shortcuts:v1` | `ShortcutOverrides`: map of shortcut action id to key string | Live | Settings, when the user changes a shortcut |
| `oxide:oxygen:v1` | `off`, `always` or `while-working`; absent means off | Live; read at launch | The Footer's Oxygen popover, the command palette and Settings |
| `oxide:oxygen-keep-display-on:v1` | bool; whether Oxygen also keeps the display on while keeping the system awake; absent means false | Live; read at launch | The Footer's Oxygen popover |
| `oxide:local-servers-others:v1` | bool; absent or `false` means hidden | Live; read at launch | The *Show servers started outside Oxide* switch of the Footer's Local servers and of Settings |
| `oxide:show-footer:v1` | bool; absent or `true` means shown | Live; read at launch | Settings, when the user switches *Show footer* or resets it |
| `oxide:show-conda-env:v1` | bool; absent or `false` means hidden | Live; read at launch | Settings -> Terminal, when the user switches *Show conda env* |
| `oxide:restore-session:v1` | bool; absent or `true` means on | Live | `set_restore_session`; turning it off also removes `oxide:session:v2`, every `oxide:terminal-session:` key, every per-Terminal `oxide:terminal-history:` key (preserving global history), and every `oxide:code-tabs:` key |
| `oxide:session:v2` | `SessionSnapshot` (`crates/oxide-app/src/workspace/session.rs`): `terminals` (`tabs`, `selectedId`, `nextId`), `lastHalf`, `folded`, `foldedSsh`. Up to v1.0.7 it also had `code`, always empty and ignored now | Live; read at launch only when restore is on | `write_session`, as the workbench changes, only when restore is on |
| `oxide:terminal-session:<context>` | `TerminalSession` (`crates/oxide-terminal-ui/src/saved_session.rs`): `cwd` and the last Command blocks (`SESSION_BLOCKS` = 10, output capped at `SESSION_OUTPUT` = 16 KiB). `<context>` is the Terminal's id | Live | While the Terminal runs (`terminal/model/lifecycle.rs`); removed when the Terminal closes or restore is turned off |
| `oxide:terminal-history:global:v1` | List of `CommandHistory` (`command`, `at`, `exitCode`), newest last, at most 300 | Live: chronological history across all Terminals for the history search modal (`Ctrl+R` / `Cmd+R`) and for seeding new Terminals | When a command starts and again when its exit code is known; kept when restore is turned off |
| `oxide:terminal-history:<context>` | List of `CommandHistory` (`command`, `at`, `exitCode`), newest last, at most 300; `<context>` is the Terminal's id | Live: per-Terminal command history for Up/Down navigation and inline suggestions (seeded from `oxide:terminal-history:global:v1` when a new Terminal opens) | While the Terminal runs (`terminal/model/`) when restore is on; removed when the Terminal closes or restore is turned off |
| `oxide:window:v1` | `SavedWindow` (`crates/oxide-app/src/workspace/window_state.rs`): `mode` (`windowed`, `maximized` or `fullscreen`), `display` (the display's UUID) and the bounds `x`, `y`, `width`, `height`, relative to that display. A `fullscreen` placement reopens maximized, filling the display without a fullscreen space of its own. Absent on a first launch, which opens the window maximized; a placement on a display that is gone, or no longer usable, does the same | Live; read at launch | When the main window has stopped moving, resizing or changing mode for 300 ms, and when it closes |
| `oxide:panel-hover:v1` | Boolean fields `sidebar` and `dock`, both enabled by default | Live | When the user changes Reveal panels on hover in General settings |
| `oxide:sidebar-visible:v1` | Boolean, defaults to visible | Live | When the sidebar is opened or closed. Focus mode and window fitting leave it unchanged |
| `oxide:split-layouts:v1` | Map of Project id to `{divider, maximized}`; `maximized` is `terminal` or `code` | Live | When the user moves a divider or maximises a half |
| `oxide.layout.<panel>` | f32; `<panel>` is `sidebar` or `tools` (width in pixels) or `sidebar-files` (the Files view's share of the sidebar's height, a fraction; read back clamped to 0.15 to 0.85, written rounded to 3 decimals, default 0.5, [ADR-0026](adr/0026-files-follow-the-terminal-in-a-split-sidebar.md)) | Live | When the user resizes the panel or drags the sidebar divider; removed when it returns to the default |
| `oxide:code-tabs:<context>` | `PersistedCodeSession` (`crates/oxide-code-ui/src/workbench/model.rs`): open file tabs, active tab, side-by-side editor groups, divider ratio, and per-tab cursor/scroll positions; `<context>` is a Project id or `ssh:<connectionKey>` (legacy string lists are still accepted on read) | Live; read on Project/SSH workbench creation when restore is on | When tabs, layout, or cursor/scroll change while restore is on; removed when restore is turned off |
| `oxide:language-dismissed:<language>` | bool; `<language>` is `python`, `cpp`, `typescript` or `rust` | Live | When the user dismisses the first-use language support offer ([docs/workbench.md](workbench.md)) |

## processes.json

Owner: `oxide-platform` (`crates/oxide-platform/src/registry.rs`, `ProcessRegistry`); Core opens it as `processes.json` in the home (`PROCESSES_FILE`, `crates/oxide-core/src/lib.rs`). A runtime file, not user data: the process groups of the Terminals' shells and language servers that are running, so the next launch can stop what a crash left behind. A JSON array of entries.

| Field | Type | Valid values | Status | Written when |
| --- | --- | --- | --- | --- |
| `pgid` | integer | Process group id (the leader's pid) | Live | A shell or language server starts; the entry is removed when it ends |
| `executable` | string | The program the leader was started from, as given to the spawn call | Live | With `pgid` |
| `identity` | object, optional | OS-specific proof of which process the pid was (`ProcessIdentity`); omitted when unavailable | Live | With `pgid` |
| `owner` | integer | Pid of the Oxide that started the group; `0` in files written before owners were recorded | Live | With `pgid` |

At launch, entries whose owner is another running Oxide are left alone; the rest are stale and `reap_stale` stops a group only if its leader still runs the recorded executable. Several Oxides can share one home, so each rewrites only its own entries.

## language-servers.json

Owner: `oxide-core` (`crates/oxide-core/src/language_server.rs`). Optional: absent until a language server is configured. A JSON object from language id to `LanguageServerConfig`.

| Field | Type | Valid values | Status | Written when |
| --- | --- | --- | --- | --- |
| key | string | `python`, `cpp`, `typescript`, `rust` (`LANGUAGES`) | Live | See below |
| `command` | string | Absolute path of an existing executable file, no control characters | Live | `configure`, when the user saves a custom server in Settings and at the end of a first-use install |
| `args` | array of strings | No control characters | Live | With `command` |
| `interpreter` | string or null | Free text, kept across an install | Live | With `command` |

A file that does not parse reads as empty, and `configure` refuses to overwrite it until repaired. Without an entry the built-in command for the language is used.

## tools/

Owner: `oxide-core` (`crates/oxide-core/src/language_install.rs`, `language_server.rs`). Programs downloaded on first use of a language, after a SHA-256 check against pins (`language_pins.rs`). Not user data: deleting a folder only makes Oxide offer the install again.

| Path under `tools/` | Content | Written when |
| --- | --- | --- |
| `node/` | Pinned private Node.js runtime (`node.exe` on Windows, `bin/node` elsewhere) | First npm-based install (Python, TypeScript) |
| `language-servers/python/`, `language-servers/typescript/` | An npm prefix: `package.json`, `package-lock.json`, `node_modules/` (the `.bin` shims are looked up first when starting a server) | Install of that language |
| `language-servers/bin/` | Downloaded server executables (C/C++, Rust) | Install of that language |

## Keeping it current

Two Rust tests fail until this file names what they find:

- `crates/oxide-core/tests/data_dictionary.rs`: every entry of `MIGRATIONS` needs a row in "Migrations" (the text `user_version` N), every column of every table in `oxide.db` needs a `table.column` row, and `terminal_settings` and `selection` need an `app_state.<key>` row.
- `every_ui_state_key_is_listed_in_the_data_dictionary` in `crates/oxide-ui/src/storage.rs`: every constant and key builder in `storage::keys` needs a row.

No test covers a new `app_state` key outside those two, the files other than `oxide.db` and `ui-state.json`, or the status and "written when" cells. The pull request that adds a migration, an `app_state` key, a `ui-state.json` key, a field of `processes.json` or `language-servers.json`, or a path under `tools/` updates this file; so does the one that stops reading or writing one (mark it leftover, do not delete the row while the data can still be on a user's disk).
