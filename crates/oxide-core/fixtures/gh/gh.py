#!/usr/bin/env python3
"""A scripted stand-in for the GitHub CLI, placed on PATH in tests.

State lives next to this script in `state.json`, which the test writes:
  {"auth": "ok" | "logged_out", "default_branch": "main", "next_number": 7, "prs": {"<branch>": {...}},
   "repo": {"mergeCommitAllowed": true, ...}}
A PR may also carry "author", "body", "comments", "statusCheckRollup" and "diff" (a unified diff).
"issue_create_error", "pr_create_error" and "templates_error" fail those calls with their text.
A "review_error" fails every submitted review, and "review_submissions" records the ones accepted.
Every invocation is recorded in its own file under `calls/` as {"args": [...], "cwd": "...", "git_config": {GIT_CONFIG_*: ...}}:
concurrent invocations must not share a file, appends are not atomic on Windows.
"""
import datetime
import json
import os
import subprocess
import sys
import time

# Real gh speaks UTF-8 on every OS, and so does Core. Python would otherwise use the locale code
# page on Windows (cp1252), turning a UTF-8 body read from stdin into mojibake. Real gh also writes
# LF line endings everywhere; Python's text mode would turn them into CRLF on Windows.
sys.stdin.reconfigure(encoding="utf-8")
for stream in (sys.stdout, sys.stderr):
    stream.reconfigure(encoding="utf-8", newline="\n")

here = os.path.dirname(os.path.abspath(__file__))
state_path = os.path.join(here, "state.json")
args = sys.argv[1:]

calls_dir = os.path.join(here, "calls")
os.makedirs(calls_dir, exist_ok=True)
call_name = "%020d-%d.json" % (time.time_ns(), os.getpid())
call_tmp = os.path.join(here, ".tmp-" + call_name)
with open(call_tmp, "w", encoding="utf-8") as f:
    git_config = {k: v for k, v in os.environ.items() if k.startswith("GIT_CONFIG_")}
    f.write(json.dumps({"args": args, "cwd": os.getcwd(), "git_config": git_config}))
os.replace(call_tmp, os.path.join(calls_dir, call_name))

with open(state_path, encoding="utf-8") as f:
    state = json.load(f)


def now():
    return datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def flag(name):
    return args[args.index(name) + 1] if name in args else None


def read_body():
    if flag("--body-file") == "-":
        return sys.stdin.read()
    return flag("--body") or ""


def save():
    with open(state_path, "w", encoding="utf-8") as f:
        json.dump(state, f)


def by_number(n):
    for pr in state.get("prs", {}).values():
        if str(pr["number"]) == str(n):
            return pr
    sys.stderr.write("GraphQL: Could not resolve to a PullRequest with the number of %s.\n" % n)
    sys.exit(1)


def number_arg():
    return args[2] if len(args) > 2 and not args[2].startswith("-") else None


def branch():
    out = subprocess.run(["git", "branch", "--show-current"], capture_output=True, text=True, encoding="utf-8")
    return out.stdout.strip()


def head_oid(pr):
    """The commit GitHub would report for the pull request's head, as the remote has it."""
    head = pr.get("headRefName")
    if head:
        out = subprocess.run(
            ["git", "rev-parse", "--verify", "--quiet", "refs/remotes/origin/%s" % head],
            capture_output=True, text=True, encoding="utf-8",
        )
        if out.returncode == 0 and out.stdout.strip():
            return out.stdout.strip()
    out = subprocess.run(
        ["git", "rev-parse", "--verify", "--quiet", "HEAD"],
        capture_output=True, text=True, encoding="utf-8",
    )
    return out.stdout.strip() if out.returncode == 0 else ""


if args[:2] == ["auth", "status"]:
    # "auth_delay" seconds stand for a gh that hangs while checking.
    time.sleep(state.get("auth_delay", 0))
    if state.get("auth") == "ok":
        print("Logged in to github.com account fake (keyring)")
        sys.exit(0)
    sys.stderr.write("You are not logged into any GitHub hosts. To log in, run: gh auth login\n")
    sys.exit(1)

if args[:2] == ["repo", "view"]:
    repo = {
        "mergeCommitAllowed": True,
        "squashMergeAllowed": True,
        "rebaseMergeAllowed": True,
        "deleteBranchOnMerge": False,
    }
    repo.update(state.get("repo", {}))
    repo["defaultBranchRef"] = {"name": state.get("default_branch", "main")}
    repo.setdefault("nameWithOwner", "fake/repo")
    print(json.dumps(repo))
    sys.exit(0)

if args[:2] == ["api", "user"]:
    print(state.get("viewer", "me"))
    sys.exit(0)

if len(args) > 1 and args[0] == "api" and args[1].startswith("users/"):
    import urllib.parse
    handle = urllib.parse.unquote(args[1][len("users/"):])
    avatars = state.get("user_avatars", {})
    if handle in avatars:
        print(avatars[handle])
        sys.exit(0)
    sys.stderr.write(f"Not Found ({handle})\n")
    sys.exit(1)

REVIEWS = "repos/{owner}/{repo}/pulls/"
if len(args) > 1 and args[0] == "api" and args[1].startswith(REVIEWS) and args[1].endswith("/reviews"):
    # A submitted review, read as JSON from stdin through `--input -`.
    if flag("--method") != "POST":
        print("[]")
        sys.exit(0)
    if state.get("review_error"):
        sys.stderr.write(state["review_error"] + "\n")
        sys.exit(1)
    review = json.load(sys.stdin)
    review.setdefault("submittedAt", now())
    state.setdefault("review_submissions", []).append(review)
    save()
    print(json.dumps(dict(review, id=len(state["review_submissions"]))))
    sys.exit(0)

if len(args) > 1 and args[0] == "api" and args[-1].endswith("/rerun-failed-jobs"):
    # The failed jobs of a workflow run started again; `rerun_error` refuses it, for the run
    # `rerun_refused` only when that is set.
    run = args[-1].split("/")[-2]
    if state.get("rerun_error") and state.get("rerun_refused", run) == run:
        sys.stderr.write(state["rerun_error"] + "\n")
        sys.exit(1)
    state.setdefault("reruns", []).append([flag("--method"), args[-1]])
    save()
    print("{}")
    sys.exit(0)

if args[:2] == ["api", "graphql"]:
    if any("annotations(" in a for a in args):
        # Why checks failed, one {"url", "messages"} object per line through --jq.
        # `state["check_annotations"]` unset refuses the query.
        if "check_annotations" not in state:
            sys.stderr.write("GraphQL: Resource not accessible\n")
            sys.exit(1)
        for check in state["check_annotations"]:
            print(json.dumps(check))
        sys.exit(0)
    if any("isRequired" in a for a in args):
        # The names of the checks branch protection requires, one per line through --jq.
        print("\n".join(state.get("required_checks", [])))
        sys.exit(0)
    if any("addReaction" in a or "removeReaction" in a for a in args):
        # A reaction added or removed, recorded in `state["reactions"]`; `reaction_error` refuses it.
        if state.get("reaction_error"):
            sys.stderr.write(state["reaction_error"] + "\n")
            sys.exit(1)
        field = lambda name: next(a[len(name) + 1:] for a in args if a.startswith(name + "="))
        add = any("addReaction" in a for a in args)
        state.setdefault("reactions", []).append(
            {"subject": field("subject"), "content": field("content"), "add": add}
        )
        save()
        print("{}")
        sys.exit(0)
    if any("timelineItems" in a for a in args):
        # An issue's or pull request's node, timeline and participants, printed through --jq.
        # `state["timelines"]` maps numbers to that node; absent, GitHub refuses the query.
        number = next(a[len("number="):] for a in args if a.startswith("number="))
        node = state.get("timelines", {}).get(number)
        if node is None:
            sys.stderr.write("GraphQL: Could not resolve to an Issue with the number of %s.\n" % number)
            sys.exit(1)
        # Pages of 100 items; the cursor, passed as `-f cursor=<offset>`, is the offset.
        start = int(next((a[len("cursor="):] for a in args if a.startswith("cursor=")), "0"))
        items = node.get("timelineItems", {}).get("nodes", [])
        end = start + 100
        node = dict(node, timelineItems={
            "nodes": items[start:end],
            "pageInfo": {"hasNextPage": end < len(items), "endCursor": str(end)},
        })
        print(json.dumps(node))
        sys.exit(0)
    if any("planningStatuses" in a for a in args):
        # The statuses of the repository and of one issue; `state["statuses"]` unset refuses them.
        if "statuses" not in state:
            sys.stderr.write("GraphQL: Field 'planningStatuses' doesn't exist on type 'Repository'\n")
            sys.exit(1)
        number = next(a[len("number="):] for a in args if a.startswith("number="))
        issue = next((i for i in state.get("issues", []) if str(i.get("number")) == number), {})
        print(json.dumps({
            "planningStatuses": {"nodes": state["statuses"]},
            "issue": {"viewerCanSetStatus": True, "status": issue.get("status")},
        }))
        sys.exit(0)
    if any("setIssueStatus" in a for a in args):
        field = lambda name: next((a[len(name) + 1:] for a in args if a.startswith(name + "=")), None)
        state.setdefault("status_changes", []).append(
            {"issue": field("issue"), "status": field("status"), "duplicate": field("duplicate")}
        )
        save()
        print("{}")
        sys.exit(0)
    if any("{id}" in a and "repository(" in a for a in args):
        # The node ids of an issue and, for a duplicate, of the one it repeats.
        query_arg = next(a for a in args if "repository(" in a)
        import re
        found = re.findall(r"(?:(duplicate):)?issue\(number:(\d+)\)\{id\}", query_arg)
        print(json.dumps({alias or "issue": {"id": "I_%s" % num} for alias, num in found}))
        sys.exit(0)
    if any("subIssuesSummary" in a for a in args):
        if state.get("status_unsupported") and any("status{id name}" in a for a in args):
            sys.stderr.write("GraphQL: Field 'status' doesn't exist on type 'Issue'\n")
            sys.exit(1)
        if state.get("relationships_error"):
            sys.stderr.write(state["relationships_error"] + "\n")
            sys.exit(1)
        query_arg = next((a for a in args if "subIssuesSummary" in a), "")
        by_num = {str(i.get("number")): i for i in state.get("issues", [])}
        result = {}
        import re
        for alias, num in re.findall(r"(i\d+):issue\(number:(\d+)\)", query_arg):
            issue = by_num.get(num, {})
            result[alias] = {
                "parent": issue.get("parent"),
                "subIssuesSummary": issue.get("subIssuesSummary"),
                "issueDependenciesSummary": issue.get("issueDependenciesSummary"),
                "status": issue.get("status"),
            }
        print(json.dumps(result))
        sys.exit(0)
    if any("reviewThreads" in a for a in args):
        # The inline review threads, printed through --jq as the nodes array.
        if state.get("review_threads_error"):
            sys.stderr.write(state["review_threads_error"] + "\n")
            sys.exit(1)
        print(json.dumps(state.get("review_threads", [])))
        sys.exit(0)
    # viewerDefaultMergeMethod, printed through --jq; empty when the test sets none.
    print(state.get("default_merge", ""))
    sys.exit(0)

if args[:2] == ["pr", "ready"]:
    by_number(number_arg())["isDraft"] = "--undo" in args
    save()
    sys.exit(0)

if args[:2] == ["pr", "update-branch"]:
    by_number(number_arg())["updated"] = True
    save()
    sys.exit(0)

if args[:2] == ["pr", "edit"]:
    if state.get("pr_edit_error"):
        sys.stderr.write(state["pr_edit_error"] + "\n")
        sys.exit(1)
    # "pr_edit_refused" maps a flag to the message that refuses any edit carrying it.
    for refused, message in state.get("pr_edit_refused", {}).items():
        if refused in args:
            sys.stderr.write(message + "\n")
            sys.exit(1)
    pr = by_number(number_arg())
    if "--body-file" in args or "--body" in args:
        pr["body"] = read_body()
    csv = lambda name: [v for v in (flag(name) or "").split(",") if v]
    pr["assignees"] = [
        a for a in pr.get("assignees", []) if a["login"] not in csv("--remove-assignee")
    ] + [{"login": login} for login in csv("--add-assignee")]
    pr["labels"] = [
        l for l in pr.get("labels", []) if l["name"] not in csv("--remove-label")
    ] + [{"name": name, "color": "ededed"} for name in csv("--add-label")]
    pr["reviewRequests"] = [
        r for r in pr.get("reviewRequests", []) if r["login"] not in csv("--remove-reviewer")
    ] + [{"__typename": "User", "login": login} for login in csv("--add-reviewer")]
    save()
    sys.exit(0)

if len(args) > 1 and args[0] == "api" and args[1].startswith("repos/") and "/contents/" in args[1] \
        and flag("-H") == "Accept: application/vnd.github.raw":
    # `state["raw_files"]` maps endpoints to base64 file contents; "big" stands for a file
    # larger than any image Oxide reads.
    content = state.get("raw_files", {}).get(args[1])
    if content is None:
        sys.stderr.write("gh: Not Found (HTTP 404)")
        sys.exit(1)
    if content == "big":
        chunk = b"\0" * 65536
        for _ in range(6 * 16):
            sys.stdout.buffer.write(chunk)
    else:
        import base64
        sys.stdout.buffer.write(base64.b64decode(content))
    sys.stdout.buffer.flush()
    sys.exit(0)

if len(args) > 1 and args[0] == "api" and args[1].startswith("repos/") and args[1].endswith("/releases/latest"):
    # `state["latest_releases"]` maps `owner/repo` to the tag of its latest release.
    tag = state.get("latest_releases", {}).get(args[1][len("repos/"):-len("/releases/latest")])
    if tag is None:
        sys.stderr.write("gh: Not Found (HTTP 404)")
        sys.exit(1)
    print(tag)
    sys.exit(0)

TEMPLATES_DIR = "repos/{owner}/{repo}/contents/.github/ISSUE_TEMPLATE"
if len(args) > 1 and args[0] == "api" and args[1].startswith(TEMPLATES_DIR):
    # `state["issue_templates"]` maps file names to their text; absent, the directory is missing.
    if state.get("templates_error"):
        sys.stderr.write(state["templates_error"])
        sys.exit(1)
    files = state.get("issue_templates")
    if files is None:
        sys.stderr.write("gh: Not Found (HTTP 404)")
        sys.exit(1)
    if args[1] == TEMPLATES_DIR:
        print("\n".join(sorted(files)))
    else:
        sys.stdout.write(files[args[1][len(TEMPLATES_DIR) + 1:]])
    sys.exit(0)

if args[:2] == ["api", "repos/{owner}/{repo}/branches?per_page=100"]:
    if state.get("branches_error"):
        sys.stderr.write(state["branches_error"])
        sys.exit(1)
    print("\n".join(state.get("branches", [])))
    sys.exit(0)

if args[:2] == ["pr", "list"]:
    wanted = flag("--state") or "open"
    prs = [
        p for p in state.get("prs", {}).values()
        if wanted == "all" or p.get("state", "").lower() == wanted
    ]
    head = flag("--head")
    if head:
        prs = [p for p in prs if p.get("headRefName") == head]
    base = flag("--base")
    if base:
        prs = [p for p in prs if p.get("baseRefName") == base]
    prs.sort(key=lambda p: p["number"])
    if flag("--author") == "@me":
        prs = [p for p in prs if p.get("author", {}).get("login") == "me"]
    query = flag("--search") or ""
    if "review-requested:@me" in query.split():
        prs = [p for p in prs if any(r.get("login") == "me" for r in p.get("reviewRequests", []))]
        query = " ".join(word for word in query.split() if word != "review-requested:@me")
    if query:
        prs = [p for p in prs if query.lower() in p["title"].lower()]
    print(json.dumps(prs))
    sys.exit(0)

if args[:2] == ["pr", "diff"]:
    print(by_number(number_arg()).get("diff", ""), end="")
    sys.exit(0)

if args[:2] == ["pr", "comment"]:
    pr = by_number(number_arg())
    pr.setdefault("comments", []).append(
        {"author": {"login": "me"}, "body": read_body(), "createdAt": now()}
    )
    save()
    sys.exit(0)

if args[:2] == ["pr", "merge"]:
    merged = by_number(number_arg())
    merged["state"] = "MERGED"
    merged["mergedAt"] = now()
    # GitHub preselects the method the viewer used last.
    for method in ("merge", "squash", "rebase"):
        if "--" + method in args:
            state["default_merge"] = method.upper()
    save()
    sys.exit(0)

if args[:2] == ["pr", "close"]:
    by_number(number_arg())["state"] = "CLOSED"
    save()
    sys.exit(0)

if args[:2] == ["pr", "checkout"]:
    head = by_number(number_arg())["headRefName"]
    for cmd in (
        ["git", "fetch", "-q", "origin", head],
        ["git", "checkout", "-q", "-B", head, "FETCH_HEAD"],
    ):
        out = subprocess.run(cmd, capture_output=True, text=True, encoding="utf-8")
        if out.returncode != 0:
            sys.stderr.write(out.stderr)
            sys.exit(1)
    sys.exit(0)

if args[:2] == ["repo", "list"]:
    print(json.dumps([
        {k: v for k, v in r.items() if k != "source"} for r in state.get("repos", [])
    ]))
    sys.exit(0)

if args[:2] == ["repo", "clone"]:
    name, dest = args[2], args[3]
    source = next((r["source"] for r in state.get("repos", []) if r["nameWithOwner"] == name), None)
    if source is None:
        sys.stderr.write("repository %s not found\n" % name)
        sys.exit(1)
    sys.exit(subprocess.run(["git", "clone", "-q", source, dest]).returncode)

# "view_error" refuses to show any pull request or issue.
if args[:2] in (["pr", "view"], ["issue", "view"]) and state.get("view_error"):
    sys.stderr.write(state["view_error"] + "\n")
    sys.exit(1)

if args[:2] == ["pr", "view"]:
    n = number_arg()
    pr = by_number(n) if n else state.get("prs", {}).get(branch())
    if pr is None:
        sys.stderr.write('no pull requests found for branch "%s"\n' % branch())
        sys.exit(1)
    pr = dict(pr)
    if "headRefOid" not in pr:
        pr["headRefOid"] = head_oid(pr)
    print(json.dumps(pr))
    sys.exit(0)

def issue_by_number(n):
    for issue in state.get("issues", []):
        if str(issue.get("number")) == str(n):
            return issue
    sys.stderr.write(f"issue {n} not found\n")
    sys.exit(1)


csv = lambda name: [v for v in (flag(name) or "").split(",") if v]

if args[:2] == ["issue", "create"]:
    if state.get("issue_create_error"):
        sys.stderr.write(state["issue_create_error"] + "\n")
        sys.exit(1)
    title = flag("--title")
    body = read_body()
    num = state.get("next_number", 1)
    state["next_number"] = num + 1
    issue = {
        "number": num,
        "title": title,
        "body": body,
        "state": "OPEN",
        "stateReason": "",
        "author": {"login": state.get("viewer", "me")},
        "url": f"https://github.com/fake/repo/issues/{num}",
        "createdAt": "2026-01-01T00:00:00Z",
        "comments": [],
        "assignees": [{"login": login} for login in csv("--assignee")],
        "labels": [{"name": name, "color": "ededed"} for name in csv("--label")],
    }
    state.setdefault("issues", []).append(issue)
    save()
    print(issue["url"])
    sys.exit(0)

if args[:2] == ["issue", "comment"]:
    issue = issue_by_number(args[2])
    issue.setdefault("comments", []).append({
        "author": {"login": state.get("viewer", "me")},
        "body": read_body(),
        "createdAt": "2026-01-01T00:00:00Z"
    })
    save()
    sys.exit(0)

if args[:2] == ["issue", "close"]:
    issue = issue_by_number(args[2])
    issue["state"] = "CLOSED"
    issue["stateReason"] = "NOT_PLANNED" if flag("--reason") == "not planned" else "COMPLETED"
    if flag("--comment"):
        issue.setdefault("comments", []).append({
            "author": {"login": state.get("viewer", "me")},
            "body": flag("--comment"),
            "createdAt": "2026-01-01T00:00:00Z"
        })
    save()
    sys.exit(0)

if args[:2] == ["issue", "reopen"]:
    issue = issue_by_number(args[2])
    issue["state"] = "OPEN"
    issue["stateReason"] = "REOPENED"
    save()
    sys.exit(0)

if args[:2] == ["issue", "edit"]:
    issue = issue_by_number(args[2])
    if "--title" in args:
        issue["title"] = flag("--title")
    if "--body" in args:
        issue["body"] = flag("--body")
    issue["assignees"] = [
        a for a in issue.get("assignees", []) if a["login"] not in csv("--remove-assignee")
    ] + [{"login": login} for login in csv("--add-assignee")]
    issue["labels"] = [
        l for l in issue.get("labels", []) if l["name"] not in csv("--remove-label")
    ] + [{"name": name, "color": "ededed"} for name in csv("--add-label")]
    save()
    sys.exit(0)

if args[:2] == ["issue", "view"]:
    print(json.dumps(issue_by_number(args[2])))
    sys.exit(0)

if args[:2] == ["issue", "list"]:
    wanted_state = flag("--state")
    issues = [i for i in state.get("issues", []) if wanted_state == "all" or i.get("state", "").lower() == (wanted_state or "open")]
    issues.sort(key=lambda i: i["number"])
    author = flag("--author")
    if author:
        login = state.get("viewer", "me") if author == "@me" else author
        issues = [i for i in issues if i.get("author", {}).get("login") == login]
    query = flag("--search")
    if query:
        words = query.removesuffix(" in:title").lower()
        fields = ("title",) if query.endswith(" in:title") else ("title", "body")
        issues = [i for i in issues if any(words in i.get(field, "").lower() for field in fields)]
    issues = issues[: int(flag("--limit") or len(issues))]
    print(json.dumps(issues))
    sys.exit(0)

if args[:2] == ["run", "view"] and "--log-failed" in args:
    logs = state.get("run_logs", {})
    if args[2] not in logs:
        sys.stderr.write("could not find run %s\n" % args[2])
        sys.exit(1)
    sys.stdout.write(logs[args[2]])
    sys.exit(0)

if args[:2] == ["pr", "create"]:
    if state.get("pr_create_error"):
        sys.stderr.write(state["pr_create_error"] + "\n")
        sys.exit(1)
    number = state.get("next_number", 1)
    head = flag("--head") or branch()
    pr = {
        "number": number,
        "title": flag("--title"),
        "body": read_body(),
        "url": "https://github.com/fake/repo/pull/%d" % number,
        "state": "OPEN",
        "isDraft": "--draft" in args,
        "baseRefName": flag("--base"),
        "headRefName": head,
    }
    state.setdefault("prs", {})[head] = pr
    state["next_number"] = number + 1
    save()
    print(pr["url"])
    sys.exit(0)

sys.stderr.write("fake gh: unsupported arguments %r\n" % args)
sys.exit(2)
