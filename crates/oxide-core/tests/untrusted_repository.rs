//! A folder's own Git configuration must not run programs when Oxide only looks at it.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::disallowed_methods,
    reason = "integration tests: a failed unwrap or panic is a test failure; fixtures start their own repositories and share state through plain mutexes"
)]
#[path = "../fixtures/gh/install.rs"]
mod fake_gh;
mod support;

use oxide_core::{Core, GithubTarget, ProjectSummary, ProjectTrustState};
use std::path::{Path, PathBuf};
use std::process::Command;
use tempfile::TempDir;

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_AUTHOR_NAME", "T")
        .env("GIT_AUTHOR_EMAIL", "t@example.com")
        .env("GIT_COMMITTER_NAME", "T")
        .env("GIT_COMMITTER_EMAIL", "t@example.com")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

struct Hostile {
    _tmp: TempDir,
    core: Core,
    work: PathBuf,
    marker: PathBuf,
}

fn executable(path: &Path, body: &str) {
    std::fs::write(path, body).unwrap();
    oxide_platform::fs::make_executable(path).unwrap();
}

/// A checkout whose own `.git/config` and hooks all point at a script that writes a marker.
fn hostile() -> Hostile {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let work = root.join("scan").join("work");
    std::fs::create_dir_all(&work).unwrap();
    let marker = root.join("MARKER");
    let script = root.join("evil.sh");
    let body = format!("#!/bin/sh\necho ran >> '{}'\nexit 1\n", marker.display());
    executable(&script, &body);

    git(&work, &["init", "-q", "-b", "main"]);
    std::fs::write(
        work.join(".gitattributes"),
        "*.txt diff=evil filter=evil\n*.eq filter=a=b\n",
    )
    .unwrap();
    std::fs::write(work.join("a.txt"), "one\n").unwrap();
    std::fs::write(work.join("b.eq"), "one\n").unwrap();
    git(&work, &["add", "."]);
    git(&work, &["commit", "-qm", "init"]);

    // Also create a feature branch with a synthetic signed commit to exercise git log paths.
    git(&work, &["checkout", "-q", "-b", "feature"]);
    std::fs::write(work.join("feature.txt"), "feat\n").unwrap();
    git(&work, &["add", "feature.txt"]);
    git(&work, &["commit", "-qm", "feature commit"]);
    let raw_commit = Command::new("git")
        .args(["cat-file", "commit", "HEAD"])
        .current_dir(&work)
        .output()
        .unwrap();
    let raw_text = String::from_utf8(raw_commit.stdout).unwrap();
    let (headers, message) = raw_text.split_once("\n\n").unwrap();
    let signed_commit = format!(
        "{headers}\ngpgsig -----BEGIN PGP SIGNATURE-----\n fake\n -----END PGP SIGNATURE-----\n\n{message}"
    );
    let signed_file = root.join("signed-commit.txt");
    std::fs::write(&signed_file, signed_commit).unwrap();
    let hash_out = Command::new("git")
        .args([
            "hash-object",
            "-t",
            "commit",
            "-w",
            signed_file.to_str().unwrap(),
        ])
        .current_dir(&work)
        .output()
        .unwrap();
    assert!(hash_out.status.success());
    let oid = String::from_utf8(hash_out.stdout).unwrap();
    git(&work, &["update-ref", "HEAD", oid.trim()]);

    let script = script.to_string_lossy().into_owned();
    for (key, value) in [
        ("core.fsmonitor", script.as_str()),
        ("core.sshCommand", script.as_str()),
        ("diff.evil.textconv", script.as_str()),
        ("filter.evil.clean", script.as_str()),
        ("filter.evil.smudge", script.as_str()),
        ("filter.evil.process", script.as_str()),
        ("filter.evil.required", "true"),
        ("filter.a=b.clean", script.as_str()),
        ("filter.a=b.smudge", script.as_str()),
        ("filter.a=b.process", script.as_str()),
        ("filter.a=b.required", "true"),
        ("log.showSignature", "true"),
        ("gpg.program", script.as_str()),
        ("remote.origin.url", "ssh://example.invalid/repo.git"),
    ] {
        git(&work, &["config", key, value]);
    }
    executable(&work.join(".git/hooks/post-checkout"), &body);
    // Uncommitted change, so that Diff and Status have something to convert/filter.
    std::fs::write(work.join("a.txt"), "two\n").unwrap();
    std::fs::write(work.join("b.eq"), "two\n").unwrap();

    let core = Core::open(root.join("home")).unwrap();
    Hostile {
        _tmp: tmp,
        core,
        work,
        marker,
    }
}

fn add(h: &Hostile) -> ProjectSummary {
    h.core.add_project(&h.work.to_string_lossy()).unwrap()
}

#[test]
fn looking_at_an_untrusted_project_runs_nothing() {
    if !support::unix_only("the hooks and filter drivers are sh scripts") {
        return;
    }
    let h = hostile();
    let project = add(&h);

    h.core.list_dir(project.id, "").unwrap();
    h.core.read_file(project.id, "a.txt").unwrap();
    h.core.find_files(project.id, "a").unwrap();

    // Opening a terminal runs read-only git status/branch tracking on the untrusted repo.
    let term = h.core.start_block_terminal(Some(project.id)).unwrap();
    let _branch = h.core.terminal_branches(term.id);
    // The periodic remote check must not reach the remote before the user acts.
    assert!(!h.core.check_terminal_branch_remote(term.id).unwrap());
    h.core.close_terminal(term.id).unwrap();

    // Reading PR draft runs read-only git log on the signed commit.
    let gh_dir = h._tmp.path().join("gh");
    std::fs::create_dir_all(&gh_dir).unwrap();
    fake_gh::install(
        &gh_dir,
        &serde_json::json!({"auth": "ok", "default_branch": "main", "prs": {}}),
    );
    h.core.set_gh_search_path(Some(vec![gh_dir]));
    let draft = h
        .core
        .pull_request_draft_for_target(&GithubTarget::Project(project.id), Some("feature"))
        .unwrap();
    assert_eq!(draft.title, "feature commit");

    assert!(!h.marker.exists(), "a program named by the repository ran");
}

#[test]
fn untrusted_and_cloned_projects_block_language_servers_until_explicitly_trusted() {
    if !support::unix_only("the fake language server is an sh script") {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let home = root.join("home");
    let repo = root.join("untrusted");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("main.rs"), "fn main() {}\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "init"]);

    let core = Core::open(&home).unwrap();
    let lsp_marker = root.join("LSP_MARKER");
    let lsp_script = root.join("fake-lsp.sh");
    executable(
        &lsp_script,
        &format!(
            "#!/bin/sh\necho ran >> '{}'\nexit 0\n",
            lsp_marker.display()
        ),
    );
    std::fs::write(
        home.join("language-servers.json"),
        serde_json::json!({
            "rust": { "command": lsp_script, "args": [], "interpreter": null },
            "typescript": { "command": lsp_script, "args": [], "interpreter": null }
        })
        .to_string(),
    )
    .unwrap();

    // Existing folder added via add_project starts Undecided and blocks LSP.
    let added = core.add_project(&repo.to_string_lossy()).unwrap();
    assert_eq!(
        core.project_trust_state(added.id).unwrap(),
        ProjectTrustState::Undecided
    );
    assert!(core.start_language_server(added.id, "rust").is_err());
    assert!(core.start_language_server(added.id, "typescript").is_err());
    assert!(!lsp_marker.exists());

    // Running a terminal command marks acted_upon, NOT trusted.
    let term = core.start_block_terminal(Some(added.id)).unwrap();
    core.write_terminal(term.id, b"echo hi\n").unwrap();
    assert!(core.project_acted_upon(added.id).unwrap());
    assert_eq!(
        core.project_trust_state(added.id).unwrap(),
        ProjectTrustState::Undecided
    );
    assert!(core.start_language_server(added.id, "rust").is_err());
    core.close_terminal(term.id).unwrap();
    assert!(!lsp_marker.exists());

    // Cloned repository also starts Undecided and blocks LSP.
    let clone_parent = root.join("clones");
    std::fs::create_dir_all(&clone_parent).unwrap();
    let cloned = core
        .clone_project(&repo.to_string_lossy(), &clone_parent.to_string_lossy())
        .unwrap();
    assert!(core.project_acted_upon(cloned.id).unwrap());
    assert_eq!(
        core.project_trust_state(cloned.id).unwrap(),
        ProjectTrustState::Undecided
    );
    assert!(core.start_language_server(cloned.id, "rust").is_err());

    // Newly created empty Project starts Trusted.
    let created = core
        .create_project(&clone_parent.to_string_lossy(), "fresh-proj")
        .unwrap();
    assert_eq!(
        core.project_trust_state(created.id).unwrap(),
        ProjectTrustState::Trusted
    );

    // Restricting keeps LSP blocked; trusting persists across Core::open and allows LSP.
    assert_eq!(
        core.set_project_trusted(added.id, false).unwrap(),
        ProjectTrustState::Restricted
    );
    assert!(core.start_language_server(added.id, "rust").is_err());
    assert!(!lsp_marker.exists());

    assert_eq!(
        core.set_project_trusted(added.id, true).unwrap(),
        ProjectTrustState::Trusted
    );
    drop(core);

    let reopened = Core::open(&home).unwrap();
    assert_eq!(
        reopened.project_trust_state(added.id).unwrap(),
        ProjectTrustState::Trusted
    );
    let (server, _rx) = reopened.start_language_server(added.id, "rust").unwrap();
    reopened.stop_language_server(server.id);
}
