# External contracts

What Oxide reads from systems it does not own, and what it does when that input is missing or wrong. One section per boundary; each one is flow 4, 6 or 7 of the [communication matrix](architecture.md). The code defines the Core API and every type Oxide builds from this input: this file only says what is asked of the outside world and what Oxide does when the answer is short. Security rules for starting a program or opening a file are in [ADR-0016](adr/0016-security-boundaries.md).

## The `gh` CLI

Core runs `gh` as a child process in a Project's folder through one hardened builder (`Gh::command` in `crates/oxide-core/src/github.rs`, ADR-0016). `gh` resolves the repository from the checkout and keeps the token; Oxide never sees it. There is no polling of GitHub in the background: apart from what the user asks, `gh` runs only to check a pull request link a Project's Terminal showed, and to look for the branch's pull request when an agent's turn ends (ADR-0035).

- **Finding `gh`:** the search path is `PATH`, then `/opt/homebrew/bin` and `/usr/local/bin` (a GUI app inherits a minimal `PATH`), then the folders of `git` and `gh` that `desktop_tools::resolve` finds. No minimum `gh` version is checked.
- **Environment:** `GH_PROMPT_DISABLED=1`, `NO_COLOR=1`, the Git hardening variables, no standard input. Windows only: a multi-line `--body` is sent as `--body-file -` on stdin.
- **Output read:** text on stdout, JSON where `--json` is given. A non-zero exit is an error whose message is `gh`'s standard error (standard output if empty), with credentials in URLs removed.

### Availability

| State | How Core decides | What the user sees | What still works |
| --- | --- | --- | --- |
| `Ready` | `gh auth status` exits 0. Reused for 5 minutes (`CACHE_TTL`) | Issues and Pull Requests load | |
| `Missing` | No `gh` on the search path | `INSTALL_GUIDANCE`: install the GitHub CLI, then run `gh auth login` | Everything that does not need `gh`, Git included |
| `LoggedOut` | `gh auth status` exits non-zero | `LOGIN_GUIDANCE`: run `gh auth login` in a terminal | The same |

Every public operation in `github.rs` calls `require_ready` first, so a missing or logged-out `gh` stops it before any other `gh` call and returns that guidance as the error. Only a passing check is cached: a failed one is asked again, so logging in is noticed at the next request. `account_status` (Settings) runs `gh auth status` itself and reports signed-out, never an error, when `gh` is missing or fails.

### Subcommands and `--json` fields

Each row lists every field name Oxide asks for. A test (`every_json_field_asked_of_gh_is_listed_in_the_contracts_doc`) fails until this section names each one.

| Command | Fields requested | Used for |
| --- | --- | --- |
| `gh pr list --state open --limit 100 --json …` (`--author @me` for the user's own, `--search review-requested:@me` for the ones to review; `--search` as below) | `PR_FIELDS`: `number`, `title`, `url`, `state`, `isDraft`, `baseRefName`, `headRefName`, `isCrossRepository`, `author`, `createdAt`, `mergedAt`, plus `PR_LIST_EXTRA_FIELDS`: `mergeable`, `mergeStateStatus`, `reviewDecision`, `statusCheckRollup` | Pull request list |
| `gh pr view <number> --json …`, `gh pr list --head <branch> --author @me --state open --json …` | `ORIGIN_FIELDS`: `number`, `url`, `state`, `author`, `createdAt` | Opening a new pull request a Terminal showed |
| `gh pr list --head <branch> --base <branch> --state open --json …` | `PR_FIELDS` | The pull request already open for the branches a new one would join |
| `gh pr view <n> --json …` | `PR_FIELDS`, plus `PR_DETAIL_EXTRA_FIELDS`: `body`, `comments`, `reviews`, `latestReviews`, `reviewRequests`, `assignees`, `labels`, `additions`, `deletions`, `changedFiles`, `mergeable`, `mergeStateStatus`, `reviewDecision`, `statusCheckRollup` | Pull request detail; `PR_FIELDS` alone for one summary |
| `gh issue list --limit 100 --state open\|closed --json …` (`--author @me`; `--search` as below) | `ISSUE_FIELDS`: `number`, `title`, `state`, `stateReason`, `author`, `url`, `createdAt`, `comments`, `labels`, `assignees` | Issue list |
| `gh issue view <n> --json …` | `ISSUE_DETAIL_FIELDS`: `ISSUE_FIELDS` with `body` | Issue detail |
| `gh repo view --json …` | `defaultBranchRef` (the name is read); `REPO_SETTINGS_FIELDS`: `mergeCommitAllowed`, `squashMergeAllowed`, `rebaseMergeAllowed`, `deleteBranchOnMerge`, `viewerPermission`; `REPO_PEOPLE_FIELDS`: `assignableUsers`, `labels`, `nameWithOwner` | Default branch, allowed merge methods, viewer permission, the assignee and label pickers, the repository a new issue or pull request is created in |
| `gh repo list --limit 200 --json …` | `REPO_LIST_FIELDS`: `nameWithOwner`, `description`, `isPrivate` | Repository picker (clone) |

Without `--json`, Oxide runs `gh auth status`, `gh repo clone`, `gh pr create` (the printed URL is read), `pr ready`, `pr update-branch`, `pr edit`, `pr comment`, `pr merge`, `pr close`, `issue create`, `issue comment`, `issue close`, `issue reopen` and `issue edit`, and reads only the exit status and, for `create`, the URL. It reads through `gh api`: `user` and `users/<slug>[bot]` (login, avatar), `repos/{owner}/{repo}/branches` (base branches, paginated), `repos/{owner}/{repo}/contents/.github/ISSUE_TEMPLATE` (issue templates; a 404 means none), `repos/<owner>/<repo>/releases/latest` (the tag a release badge shows in a Markdown preview, always on github.com) and raw files of private repositories (images, capped by `MAX_IMAGE_BYTES`). GraphQL through `gh api graphql` carries the Activity Timeline and its reactions (`github/timeline.rs`, `github/reactions.rs`), the parent, sub-issue and blocking links of listed issues, the required check names, why checks failed (`detailsUrl` and the `FAILURE` `annotations` of each check run, asked only for a live pull request with a failed workflow job), the user's default merge method, and the edit and delete of a comment. Issue statuses are read with their own query (`planningStatuses`, `viewerCanSetStatus`, `status`) and set with `setIssueStatus`; the list asks for `status` beside the links and asks again without it when the host refuses, so a host without statuses shows open and closed only. Each query's field list is in the code that builds it.

`gh api --method POST repos/{owner}/{repo}/actions/runs/<run id>/rerun-failed-jobs` runs the failed and cancelled jobs of a finished workflow run again, with the jobs that need them; only the exit status is read. It is offered only when time ran out in a job and GitHub reports the merge as blocked. GitHub Actions has no conclusion for that (a job no runner picked up is `CANCELLED`, a step over its limit is `FAILURE`), so Core reads it from the start of the job's annotations (`says_time_ran_out` in `github.rs`): "The job was not acquired by Runner…", "The action … has timed out" and "The job … has exceeded the maximum execution time…". If GitHub rewords them, the job reads as a plain failure and the rerun is not offered.

A list search is split in two. Qualifiers (`key:value`, such as `label:bug` or `no:assignee`) go to GitHub as `--search`; the other words are matched by Core against each row's title and number, ignoring case. A full list (100 rows) may miss older rows, so a second `--search` carries the words too, limited to titles (`in:title`) unless one is a number; if it fails, the listed rows still answer. With an `in:` qualifier the whole text goes to GitHub.

### When the answer is short or wrong

| Case | What Core does |
| --- | --- |
| A requested field is absent, null or of another type | The value reads as empty: text `""`, number `0`, flag `false`, list empty. No error. |
| `gh` rejects a field name (an unknown field in `--json`, an older `gh`) | The command fails and the user sees `gh`'s message |
| Output is not JSON | `Error::Github("unexpected gh output: …")` |
| `defaultBranchRef.name` is missing | `Error::Github("GitHub did not report a default branch.")` |
| The merge settings call fails | The detail fails with that error |
| Timeline, required checks, why checks failed, viewer login, default merge method, issue relationships and the avatar of a bot fail | Best effort: the detail still opens, from the conversation `gh pr view` or `gh issue view` returned (`fallback_timeline`), with no reactions, relationships or required-check marks. A failing timeline query is logged once, not on every poll |
| The latest release cannot be read, or there is none | The release badge of the Markdown preview says `unavailable`; it is asked again after five minutes |
| Output is larger than Oxide reads (`run_bounded`) | The child is stopped and the call fails |

### Executable example

`crates/oxide-core/fixtures/gh/gh.py` is a scripted `gh` (with `gh` and `gh.cmd` launchers) that tests put first on the search path; `fixtures/gh/install.rs` installs it with a `state.json`. It answers the subcommands above from that state and records every call under `calls/`. `"auth": "ok"` or `"logged_out"` selects the states in "Availability"; an empty search path is `Missing`. `crates/oxide-core/tests/github.rs` holds the cases (for example `missing_gh_is_reported_with_install_guidance_and_git_still_works`, `logged_out_gh_is_reported_with_login_guidance_and_git_still_works`). The fake prints the whole state object, so it does not trim a response to the `--json` list: it proves Oxide's reading, not `gh`'s field filtering.

**Kept current by:** the test above for field names. A new subcommand, GraphQL query or `gh api` path is added here in the same pull request and to `gh.py`; the pull request review checks it, no test does.

## The update feeds

The addresses, redirects, deployment and signing key are in [docs/devops.md](devops.md) "The update feeds" and are not repeated here. Which feed an install reads and whether it checks at all is [ADR-0021](adr/0021-update-channels-per-platform.md) (`crates/oxide-core/src/updates.rs`); how packages are built and signed is [ADR-0025](adr/0025-native-packaging-without-bundler.md). This section is the format.

### `latest.json`

The release workflow writes it (`buildUpdateFeed` in `tools/ci/policy.mjs`); the app reads it (`FeedManifest` and `FeedPlatform` in `crates/oxide-core/src/updates/package.rs`). Oxide reads only the fields marked.

| Field | Written | Read by Oxide | Meaning |
| --- | --- | --- | --- |
| `version` | the tag without `v` | yes, required | Offered when newer than the running version (`is_newer`) |
| `notes` | URL of the release page | no | |
| `pub_date` | publish time | no | |
| `platforms` | one entry per key below | yes, may be absent (reads as empty) | |
| `url` (in `platforms.<key>`) | a download URL of this release's own assets | yes, required | The updater package |
| `signature` (in `platforms.<key>`) | contents of the package's `.sig` file | yes, required | Minisign signature of the package |

The keys, one per platform and written by every release: `darwin-aarch64` (`Oxide.app.tar.gz`), `windows-x86_64` (`Oxide-x64.exe`), `windows-aarch64` (`Oxide-arm64.exe`), `linux-x86_64` (`Oxide-x64.AppImage`) and `linux-aarch64` (`Oxide-arm64.AppImage`). The app looks up its own key (`platform_feed_key`). `darwin-x86_64` is a key the app can ask for, but no release writes it, so an Intel Mac gets "No update package for platform darwin-x86_64." when it tries to install. A `.deb` or `.rpm` install has no entry: it only learns the version and updates through APT or DNF.

### What the app does

1. **Check** (at launch, an hour after the last successful check in wall-clock time, and from Settings): GET the feed with a 30 s timeout and the user agent `Oxide/<version>`. The stable feed is tried at `updates.getoxide.dev` and then at the GitHub `releases/latest/download/latest.json` fallback; a pre-release install first asks the releases API for the newest published, non-draft release with a `latest.json` asset. Any HTTP error, network error or body that is not a manifest is "check failed": the failure is recorded and the check is tried again after five minutes. Every outcome is written to the log. No periodic check runs during an install or while an installed update waits for its restart.
2. **Offer:** only a `version` newer than the running one.
3. **Install:** the manifest is fetched again and must still be newer. A missing entry for the app's platform key fails with "No update package for platform <key>." The package downloads with a 300 s timeout and a limit of 512 MiB (by `Content-Length` and by bytes received).
4. **Verify:** the whole package is checked against the compiled-in minisign public key (`UPDATE_PUBKEY_LINE`, `verify_update_signature`) before anything is installed or staged. The signature may be the `.sig` text or its base64. An invalid, malformed or mismatching signature fails the install with nothing written. A debug build may replace the feed address, never the key (ADR-0016).
5. **Install:** `oxide_platform::system::install_update_package`. On Windows the package is held in memory and run when the app quits.

The release workflow checks the other side: it verifies each `.sig` against the same key before the draft exists and checks the published feeds (`checkPublishedFeeds`, [docs/devops.md](devops.md)).

**Kept current by:** `tools/ci/contracts.test.mjs`, which fails when this section does not name a platform key, a field `buildUpdateFeed` writes or a field the app reads. A change to the verification steps updates "What the app does" in the same pull request (`crates/oxide-core/src/updates/` is a high-risk path, see [ADR-0016](adr/0016-security-boundaries.md)).

## Language support downloads

What Oxide downloads on first use of a language, so a server can run. The user-facing behaviour (offer, progress, Later) is [docs/workbench.md](workbench.md) "First-use language support"; where the files land is [docs/data.md](data.md) "tools/". Code: `crates/oxide-core/src/language_pins.rs` (the pins) and `language_install.rs` (the install).

### Sources and pins

| Language | Server | Source | Pinned by |
| --- | --- | --- | --- |
| C / C++ | clangd | `https://github.com/clangd/clangd/releases/download/<tag>/<asset>` | `CLANGD_TAG`, one archive per OS, SHA-256 of the archive and of the unpacked executable. No Linux arm64 build: use a custom server |
| Rust | rust-analyzer | `https://github.com/rust-lang/rust-analyzer/releases/download/<tag>/<asset>` | `RUST_ANALYZER_TAG`, one archive per OS and architecture, the same two hashes |
| Python, JavaScript / TypeScript | Pyright, typescript-language-server | npm registry (`registry.npmjs.org`), through a private Node.js | The `package.json` and `package-lock.json` in `crates/oxide-core/assets/language-servers/<language>/`, with an integrity hash for every package |
| (runtime for the two above) | Node.js | `https://nodejs.org/dist/<version>/<archive>` | `NODE_VERSION`, SHA-256 of the archive and of the unpacked `node` |

`pins::platform()` names the build's OS and architecture: `macos-aarch64`, `macos-x86_64`, `linux-aarch64`, `linux-x86_64`, `windows-aarch64` and `windows-x86_64`. A platform with no pin gets "No official binary is available for this operating system / architecture." and the advice to set a custom executable in `language-servers.json`.

### Rules

- **Pinned, never looked up.** A tag, an asset name and both hashes are constants. A new version is a pull request that takes the digests from the official release page (`SHASUMS256.txt` for Node.js), never from a lookup at install time.
- **A checksum is required.** `download` refuses to run without an expected SHA-256, then hashes while it streams. A mismatch deletes the file and installs nothing. HTTPS only, 300 s timeout, 400 MiB limit (`MAX_DOWNLOAD`).
- **Two hashes per binary.** The archive hash checks the download. The hash of the unpacked executable is checked before it is moved into `tools/`, and again before an existing install is reused (a changed or partial one is removed and installed again). The private Node.js is reused only when its hash matches too.
- **npm runs from the lockfile.** `npm ci --ignore-scripts --no-audit --no-fund`, with the pinned Node.js and its own `npm`, never one found on `PATH`. No package script runs.
- **No elevation, no `latest`.** A test rejects an empty tag or `latest`.
- **A failed install** returns the error to the user, who can retry or set a custom executable in `language-servers.json` ([docs/data.md](data.md)).

**Kept current by:** `the_contracts_doc_names_every_pin_constant_and_platform` in `language_pins.rs`, which fails when this section does not name a pin constant or a platform; `every_pin_is_a_well_formed_hash_for_the_pinned_version` and `shipped_lockfiles_pin_every_package_with_an_integrity_hash` keep the pins themselves well formed. Values (tags, hashes) live only in the code: do not copy them here.
