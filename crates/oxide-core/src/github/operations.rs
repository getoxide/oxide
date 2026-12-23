//! What Core does with GitHub for a Project.

use crate::{
    Core, CreatedPullRequest, Error, GithubAccountStatus, GithubRepository, GithubTarget,
    IssueCloseReason, IssueDetail, IssueEdit, IssueSummary, IssueTemplateFile, IssuesState,
    MergeMethod, NewPullRequest, PullRequest, PullRequestCandidates, PullRequestDetail,
    PullRequestDraft, PullRequestEdit, PullRequestFilter, PullRequestInput, PullRequestReadiness,
    ReactionContent, Result, branch, github,
};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

enum OwnedRepoLocation {
    Local(PathBuf),
    Remote { cwd: PathBuf, slug: String },
}

impl OwnedRepoLocation {
    fn as_loc(&self) -> github::RepoLocation<'_> {
        match self {
            Self::Local(cwd) => github::RepoLocation::Local(cwd),
            Self::Remote { cwd, slug } => github::RepoLocation::Remote { cwd, slug },
        }
    }
}

impl Core {
    fn resolve_github_location(&self, target: &GithubTarget) -> Result<OwnedRepoLocation> {
        match target {
            GithubTarget::Project(project_id) => {
                Ok(OwnedRepoLocation::Local(self.main_checkout(*project_id)?))
            }
            GithubTarget::RemoteRepo(slug) => {
                github::validate_github_slug(slug).map_err(Error::Github)?;
                Ok(OwnedRepoLocation::Remote {
                    cwd: self.home.clone(),
                    slug: slug.clone(),
                })
            }
        }
    }

    /// Resolves a GitHub `owner/repo` slug for a Terminal's current folder (for managed SSH
    /// Terminals, by inspecting `git remote` over the active SSH connection). Returns `None` when
    /// outside Git or when no GitHub remote is configured.
    pub fn terminal_github_repo(&self, terminal_id: u32) -> Result<Option<String>> {
        let session = self.terminal(terminal_id)?;
        let Some(ssh) = session.summary.ssh.clone() else {
            return Ok(None);
        };
        let folder = session.place.current().folder;
        if !folder.starts_with('/') || folder.contains('\0') {
            return Ok(None);
        }
        let quoted_folder = branch::posix_shell_quote(&folder)?;
        if let Ok(url) = self.exec_ssh_command_bounded(
            &ssh.connection_key,
            &format!("git -C {quoted_folder} remote get-url origin"),
            16 * 1024,
            Duration::from_secs(3),
        ) && let Some(slug) = github::parse_github_owner_repo(&url)
        {
            return Ok(Some(slug));
        }
        let Ok(remotes) = self.exec_ssh_command_bounded(
            &ssh.connection_key,
            &format!("git -C {quoted_folder} remote -v"),
            32 * 1024,
            Duration::from_secs(3),
        ) else {
            return Ok(None);
        };
        for line in remotes.lines() {
            let mut parts = line.split_whitespace();
            let _name = parts.next();
            let Some(url) = parts.next() else { continue };
            let kind = parts.next().unwrap_or_default();
            if kind == "(fetch)"
                && let Some(slug) = github::parse_github_owner_repo(url)
            {
                return Ok(Some(slug));
            }
        }
        Ok(None)
    }

    /// The user's GitHub repositories matching `query`, found through `gh`.
    pub fn search_github_repositories(&self, query: &str) -> Result<Vec<GithubRepository>> {
        github::search_repositories(&self.gh, &self.home, query)
    }

    /// Replaces the directories `gh` is looked up in (default: the process PATH
    /// plus Homebrew's). Tests put a fake `gh` alone on it.
    pub fn set_gh_search_path(&self, dirs: Option<Vec<PathBuf>>) {
        self.gh.set_search_path(dirs);
    }

    /// Branches on GitHub that can be selected as a pull request's base.
    pub fn pull_request_base_branches(&self, project_id: u32) -> Result<Vec<String>> {
        self.pull_request_base_branches_for_target(&GithubTarget::Project(project_id))
    }

    /// Branches on GitHub that can be selected as a pull request's base for `target`.
    pub fn pull_request_base_branches_for_target(
        &self,
        target: &GithubTarget,
    ) -> Result<Vec<String>> {
        let loc = self.resolve_github_location(target)?;
        github::pull_request_base_branches(&self.gh, loc.as_loc())
    }

    /// Availability of GitHub CLI for issues, and guidance if missing/logged out.
    pub fn issues_state(&self, project_id: u32) -> Result<IssuesState> {
        self.issues_state_for_target(&GithubTarget::Project(project_id))
    }

    /// Availability of GitHub CLI for issues/PRs for `target`.
    pub fn issues_state_for_target(&self, target: &GithubTarget) -> Result<IssuesState> {
        let loc = self.resolve_github_location(target)?;
        Ok(github::issues_state(&self.gh, loc.as_loc().cwd()))
    }

    /// Global GitHub CLI authentication status (username and host when signed in).
    pub fn github_account_status(&self) -> GithubAccountStatus {
        github::account_status(&self.gh, &self.home)
    }

    /// Open or closed issues of the repository, optionally only the user's own and
    /// narrowed by a search of titles and numbers, or by GitHub qualifiers such as `label:bug`.
    pub fn list_issues(
        &self,
        project_id: u32,
        closed: bool,
        mine: bool,
        search: &str,
    ) -> Result<Vec<IssueSummary>> {
        self.list_issues_for_target(&GithubTarget::Project(project_id), closed, mine, search)
    }

    /// Open or closed issues of `target`.
    pub fn list_issues_for_target(
        &self,
        target: &GithubTarget,
        closed: bool,
        mine: bool,
        search: &str,
    ) -> Result<Vec<IssueSummary>> {
        let loc = self.resolve_github_location(target)?;
        github::list_issues(&self.gh, loc.as_loc(), closed, mine, search)
    }

    /// Detailed issue with its description, status and comments.
    pub fn issue_detail(&self, project_id: u32, number: u32) -> Result<IssueDetail> {
        self.issue_detail_for_target(&GithubTarget::Project(project_id), number)
    }

    /// Detailed issue for `target`.
    pub fn issue_detail_for_target(
        &self,
        target: &GithubTarget,
        number: u32,
    ) -> Result<IssueDetail> {
        let loc = self.resolve_github_location(target)?;
        github::issue_detail(&self.gh, loc.as_loc(), number, false)
    }

    /// [`Core::issue_detail`] for a background poll: it reads only the first page of the
    /// Activity Timeline, reusing the rest from a full read made in the last few minutes.
    pub fn poll_issue_detail(&self, project_id: u32, number: u32) -> Result<IssueDetail> {
        self.poll_issue_detail_for_target(&GithubTarget::Project(project_id), number)
    }

    /// [`Core::issue_detail_for_target`] for a background poll.
    pub fn poll_issue_detail_for_target(
        &self,
        target: &GithubTarget,
        number: u32,
    ) -> Result<IssueDetail> {
        let loc = self.resolve_github_location(target)?;
        github::issue_detail(&self.gh, loc.as_loc(), number, true)
    }

    /// The files of the repository's issue templates directory on GitHub.
    pub fn issue_templates(&self, project_id: u32) -> Result<Vec<IssueTemplateFile>> {
        self.issue_templates_for_target(&GithubTarget::Project(project_id))
    }

    /// The files of the `target` repository's issue templates directory on GitHub.
    pub fn issue_templates_for_target(
        &self,
        target: &GithubTarget,
    ) -> Result<Vec<IssueTemplateFile>> {
        let loc = self.resolve_github_location(target)?;
        github::issue_templates(&self.gh, loc.as_loc())
    }

    /// Creates an issue with title, body, assignees and labels.
    pub fn create_issue(
        &self,
        project_id: u32,
        title: &str,
        body: &str,
        assignees: &[String],
        labels: &[String],
    ) -> Result<IssueSummary> {
        self.create_issue_for_target(
            &GithubTarget::Project(project_id),
            title,
            body,
            assignees,
            labels,
        )
    }

    /// Creates an issue on `target` with title, body, assignees and labels.
    pub fn create_issue_for_target(
        &self,
        target: &GithubTarget,
        title: &str,
        body: &str,
        assignees: &[String],
        labels: &[String],
    ) -> Result<IssueSummary> {
        let loc = self.resolve_github_location(target)?;
        github::create_issue(&self.gh, loc.as_loc(), title, body, assignees, labels)
    }

    /// Rewrites a comment of a pull request or an issue.
    pub fn edit_comment(&self, project_id: u32, id: &str, body: &str) -> Result<()> {
        self.edit_comment_for_target(&GithubTarget::Project(project_id), id, body)
    }

    /// Rewrites a comment of a pull request or an issue for `target`.
    pub fn edit_comment_for_target(
        &self,
        target: &GithubTarget,
        id: &str,
        body: &str,
    ) -> Result<()> {
        let loc = self.resolve_github_location(target)?;
        github::edit_comment(&self.gh, loc.as_loc().cwd(), id, body)
    }

    /// Deletes a comment of a pull request or an issue.
    pub fn delete_comment(&self, project_id: u32, id: &str) -> Result<()> {
        self.delete_comment_for_target(&GithubTarget::Project(project_id), id)
    }

    /// Deletes a comment of a pull request or an issue for `target`.
    pub fn delete_comment_for_target(&self, target: &GithubTarget, id: &str) -> Result<()> {
        let loc = self.resolve_github_location(target)?;
        github::delete_comment(&self.gh, loc.as_loc().cwd(), id)
    }

    /// Adds or removes the signed-in user's reaction on an issue, a pull request, a comment
    /// or a review, by its GraphQL node id.
    pub fn toggle_reaction(
        &self,
        project_id: u32,
        subject_id: &str,
        content: ReactionContent,
        add: bool,
    ) -> Result<()> {
        self.toggle_reaction_for_target(
            &GithubTarget::Project(project_id),
            subject_id,
            content,
            add,
        )
    }

    /// Adds or removes the signed-in user's reaction for `target`.
    pub fn toggle_reaction_for_target(
        &self,
        target: &GithubTarget,
        subject_id: &str,
        content: ReactionContent,
        add: bool,
    ) -> Result<()> {
        let loc = self.resolve_github_location(target)?;
        github::toggle_reaction(&self.gh, loc.as_loc().cwd(), subject_id, content, add)
    }

    /// Adds a comment to an issue.
    pub fn comment_issue(&self, project_id: u32, number: u32, body: &str) -> Result<()> {
        self.comment_issue_for_target(&GithubTarget::Project(project_id), number, body)
    }

    /// Adds a comment to an issue on `target`.
    pub fn comment_issue_for_target(
        &self,
        target: &GithubTarget,
        number: u32,
        body: &str,
    ) -> Result<()> {
        let loc = self.resolve_github_location(target)?;
        github::comment_issue(&self.gh, loc.as_loc(), number, body)
    }

    /// Closes an issue with a reason, and a comment when given.
    pub fn close_issue(
        &self,
        project_id: u32,
        number: u32,
        reason: IssueCloseReason,
        comment: &str,
    ) -> Result<()> {
        self.close_issue_for_target(&GithubTarget::Project(project_id), number, reason, comment)
    }

    /// Closes an issue on `target`.
    pub fn close_issue_for_target(
        &self,
        target: &GithubTarget,
        number: u32,
        reason: IssueCloseReason,
        comment: &str,
    ) -> Result<()> {
        let loc = self.resolve_github_location(target)?;
        github::close_issue(&self.gh, loc.as_loc(), number, reason, comment)
    }

    /// Reopens a closed issue.
    pub fn reopen_issue(&self, project_id: u32, number: u32) -> Result<()> {
        self.reopen_issue_for_target(&GithubTarget::Project(project_id), number)
    }

    /// Reopens a closed issue on `target`.
    pub fn reopen_issue_for_target(&self, target: &GithubTarget, number: u32) -> Result<()> {
        let loc = self.resolve_github_location(target)?;
        github::reopen_issue(&self.gh, loc.as_loc(), number)
    }

    /// Sets an issue's status; a closing status closes it. `duplicate_of` names the issue a
    /// duplicate repeats.
    pub fn set_issue_status(
        &self,
        project_id: u32,
        number: u32,
        status_id: &str,
        duplicate_of: Option<u32>,
    ) -> Result<()> {
        self.set_issue_status_for_target(
            &GithubTarget::Project(project_id),
            number,
            status_id,
            duplicate_of,
        )
    }

    /// Sets an issue's status on `target`.
    pub fn set_issue_status_for_target(
        &self,
        target: &GithubTarget,
        number: u32,
        status_id: &str,
        duplicate_of: Option<u32>,
    ) -> Result<()> {
        let loc = self.resolve_github_location(target)?;
        github::set_issue_status(&self.gh, loc.as_loc(), number, status_id, duplicate_of)
    }

    /// Changes an issue's title, description, assignees and labels.
    pub fn edit_issue(&self, project_id: u32, number: u32, edit: &IssueEdit) -> Result<()> {
        self.edit_issue_for_target(&GithubTarget::Project(project_id), number, edit)
    }

    /// Changes an issue's title, description, assignees and labels on `target`.
    pub fn edit_issue_for_target(
        &self,
        target: &GithubTarget,
        number: u32,
        edit: &IssueEdit,
    ) -> Result<()> {
        let loc = self.resolve_github_location(target)?;
        github::edit_issue(&self.gh, loc.as_loc(), number, edit)
    }

    /// Updates a pull request's description body.
    pub fn edit_pull_request_body(&self, project_id: u32, number: u32, body: &str) -> Result<()> {
        self.edit_pull_request_body_for_target(&GithubTarget::Project(project_id), number, body)
    }

    /// Updates a pull request's description body on `target`.
    pub fn edit_pull_request_body_for_target(
        &self,
        target: &GithubTarget,
        number: u32,
        body: &str,
    ) -> Result<()> {
        let loc = self.resolve_github_location(target)?;
        github::edit_pull_request_body(&self.gh, loc.as_loc(), number, body)
    }

    /// Opens a GitHub link, such as a check's run, in the system browser.
    pub fn open_link(&self, url: &str) -> Result<()> {
        self.system().open_url(github::checked_url(url)?);
        Ok(())
    }

    /// An image embedded in an issue or pull request of the Project's repository, as a
    /// `data:` URL. Network access: see [`github::fetch_github_image`]; it reads only GitHub's
    /// image hosts, refuses everything else before connecting and returns raster images only.
    pub fn fetch_github_image(&self, project_id: u32, url: &str) -> Result<String> {
        self.fetch_github_image_for_target(&GithubTarget::Project(project_id), url)
    }

    /// An image embedded in an issue or pull request of `target`.
    pub fn fetch_github_image_for_target(
        &self,
        target: &GithubTarget,
        url: &str,
    ) -> Result<String> {
        let loc = self.resolve_github_location(target)?;
        github::fetch_github_image(&self.gh, loc.as_loc().cwd(), url)
    }

    /// Resolves and fetches the avatar for a GitHub user or GitHub App bot (`app/<slug>` or
    /// `<slug>[bot]`) as a `data:` URL.
    pub fn fetch_github_avatar(
        &self,
        project_id: u32,
        login: &str,
        size_px: u32,
    ) -> Result<String> {
        self.fetch_github_avatar_for_target(&GithubTarget::Project(project_id), login, size_px)
    }

    /// Resolves and fetches the avatar for a GitHub user or GitHub App bot for `target`.
    pub fn fetch_github_avatar_for_target(
        &self,
        target: &GithubTarget,
        login: &str,
        size_px: u32,
    ) -> Result<String> {
        let loc = self.resolve_github_location(target)?;
        github::fetch_github_avatar(&self.gh, loc.as_loc().cwd(), login, size_px)
    }

    /// The tag of the latest published release of `slug` (`owner/repo`) on github.com. Network
    /// access through `gh`; it needs no Project, so a README in any folder can name the repository.
    pub fn latest_release_tag(&self, slug: &str) -> Result<String> {
        github::latest_release_tag(&self.gh, &self.home, slug)
    }

    /// Opens a link on a host outside the allowlist, after the user confirmed the host.
    pub fn open_confirmed_link(&self, url: &str) -> Result<()> {
        self.system().open_url(github::confirmed_url(url)?);
        Ok(())
    }

    /// Open pull requests of the Project's repository that `filter` keeps, matching the
    /// search, if not empty: titles and numbers, or GitHub qualifiers such as `label:bug`.
    pub fn list_pull_requests(
        &self,
        project_id: u32,
        filter: PullRequestFilter,
        search: &str,
    ) -> Result<Vec<PullRequest>> {
        self.list_pull_requests_for_target(&GithubTarget::Project(project_id), filter, search)
    }

    /// Open pull requests of `target`.
    pub fn list_pull_requests_for_target(
        &self,
        target: &GithubTarget,
        filter: PullRequestFilter,
        search: &str,
    ) -> Result<Vec<PullRequest>> {
        let loc = self.resolve_github_location(target)?;
        github::list_pull_requests(&self.gh, loc.as_loc(), filter, search)
    }

    /// A pull request's description, checks, conversation, allowed merge
    /// methods and changed files.
    pub fn pull_request_detail(&self, project_id: u32, number: u32) -> Result<PullRequestDetail> {
        self.pull_request_detail_for_target(&GithubTarget::Project(project_id), number)
    }

    /// A pull request's detail for `target`.
    pub fn pull_request_detail_for_target(
        &self,
        target: &GithubTarget,
        number: u32,
    ) -> Result<PullRequestDetail> {
        let loc = self.resolve_github_location(target)?;
        github::pull_request_detail(&self.gh, loc.as_loc(), number, false)
    }

    /// [`Core::pull_request_detail`] for a background poll: it reads only the first page of the
    /// Activity Timeline, reusing the rest from a full read made in the last few minutes.
    pub fn poll_pull_request_detail(
        &self,
        project_id: u32,
        number: u32,
    ) -> Result<PullRequestDetail> {
        self.poll_pull_request_detail_for_target(&GithubTarget::Project(project_id), number)
    }

    /// [`Core::pull_request_detail_for_target`] for a background poll.
    pub fn poll_pull_request_detail_for_target(
        &self,
        target: &GithubTarget,
        number: u32,
    ) -> Result<PullRequestDetail> {
        let loc = self.resolve_github_location(target)?;
        github::pull_request_detail(&self.gh, loc.as_loc(), number, true)
    }

    /// The number of the pull request `link` points at, when the user just opened it in the
    /// Project's repository: open, their own and no older than `since`.
    pub fn new_pull_request(
        &self,
        project_id: u32,
        link: &str,
        since: SystemTime,
    ) -> Result<Option<u32>> {
        github::new_pull_request(&self.gh, &self.main_checkout(project_id)?, link, since)
    }

    /// The pull request the user opened from the branch checked out in `folder`, no earlier
    /// than `since`; `None` when `folder` is in another repository than the Project's.
    pub fn new_pull_request_on_branch(
        &self,
        project_id: u32,
        folder: &Path,
        since: SystemTime,
    ) -> Result<Option<NewPullRequest>> {
        if !branch::same_repository(folder, &self.main_checkout(project_id)?) {
            return Ok(None);
        }
        github::new_pull_request_on_branch(&self.gh, folder, since)
    }

    /// Title, body and base prefilled for a new pull request from `head`, or from the head
    /// the form starts with when `None`, plus the local branches it can be opened from.
    /// `head` is validated as an existing local branch that is not a main one. Starts `git`, and
    /// `gh` for the pull request already open.
    pub fn pull_request_draft(
        &self,
        project_id: u32,
        head: Option<&str>,
    ) -> Result<PullRequestDraft> {
        self.pull_request_draft_for_target(&GithubTarget::Project(project_id), head)
    }

    /// Title, body and base prefilled for a new pull request on `target`.
    pub fn pull_request_draft_for_target(
        &self,
        target: &GithubTarget,
        head: Option<&str>,
    ) -> Result<PullRequestDraft> {
        match target {
            GithubTarget::Project(project_id) => {
                let cwd = self.main_checkout(*project_id)?;
                github::pull_request_draft(&self.gh, &cwd, head)
            }
            GithubTarget::RemoteRepo(_) => Err(Error::Github(
                "Creating a pull request from a remote SSH terminal is not supported yet.".into(),
            )),
        }
    }

    /// What opening a pull request of the Project's local branch `head` into `base` would do.
    /// Both are validated as branch names and `head` must exist locally. Starts `git` and `gh`.
    pub fn pull_request_readiness(
        &self,
        project_id: u32,
        head: &str,
        base: &str,
    ) -> Result<PullRequestReadiness> {
        self.pull_request_readiness_for_target(&GithubTarget::Project(project_id), head, base)
    }

    /// What opening a pull request of `head` into `base` would do on `target`.
    pub fn pull_request_readiness_for_target(
        &self,
        target: &GithubTarget,
        head: &str,
        base: &str,
    ) -> Result<PullRequestReadiness> {
        match target {
            GithubTarget::Project(project_id) => {
                let cwd = self.main_checkout(*project_id)?;
                github::pull_request_readiness(&self.gh, &cwd, head, base)
            }
            GithubTarget::RemoteRepo(_) => Ok(PullRequestReadiness::default()),
        }
    }

    /// Pushes the chosen head branch of the Project's folder if needed, without checking it
    /// out, then opens a pull request for it with its reviewers, assignees and labels. A
    /// setting GitHub refuses is reported in the result: the pull request exists by then.
    pub fn create_pull_request(
        &self,
        project_id: u32,
        input: &PullRequestInput,
    ) -> Result<CreatedPullRequest> {
        self.create_pull_request_for_target(&GithubTarget::Project(project_id), input)
    }

    /// Opens a pull request for `target`.
    pub fn create_pull_request_for_target(
        &self,
        target: &GithubTarget,
        input: &PullRequestInput,
    ) -> Result<CreatedPullRequest> {
        match target {
            GithubTarget::Project(project_id) => {
                let cwd = self.main_checkout(*project_id)?;
                let pull_request = self
                    .git
                    .mutate(&cwd, || github::create_pull_request(&self.gh, &cwd, input))?;
                let not_set = github::apply_new_pull_request_settings(
                    &self.gh,
                    github::RepoLocation::Local(&cwd),
                    pull_request.number,
                    input,
                );
                Ok(CreatedPullRequest {
                    pull_request,
                    not_set,
                })
            }
            GithubTarget::RemoteRepo(_) => Err(Error::Github(
                "Creating a pull request from a remote SSH terminal is not supported yet.".into(),
            )),
        }
    }

    /// Merges a pull request with one of the methods its repository allows,
    /// optionally deleting the branch. With `auto`, GitHub merges it later,
    /// once the checks pass.
    pub fn merge_pull_request(
        &self,
        project_id: u32,
        number: u32,
        method: MergeMethod,
        delete_branch: bool,
        auto: bool,
    ) -> Result<()> {
        self.merge_pull_request_for_target(
            &GithubTarget::Project(project_id),
            number,
            method,
            delete_branch,
            auto,
        )
    }

    /// Merges a pull request on `target`.
    pub fn merge_pull_request_for_target(
        &self,
        target: &GithubTarget,
        number: u32,
        method: MergeMethod,
        delete_branch: bool,
        auto: bool,
    ) -> Result<()> {
        let loc = self.resolve_github_location(target)?;
        match &loc {
            OwnedRepoLocation::Local(cwd) => self.git.mutate(cwd, || {
                github::merge_pull_request(
                    &self.gh,
                    loc.as_loc(),
                    number,
                    method,
                    delete_branch,
                    auto,
                )
            }),
            OwnedRepoLocation::Remote { .. } => github::merge_pull_request(
                &self.gh,
                loc.as_loc(),
                number,
                method,
                delete_branch,
                auto,
            ),
        }
    }

    /// Disables auto-merge on a pull request.
    pub fn disable_pull_request_auto_merge(&self, project_id: u32, number: u32) -> Result<()> {
        self.disable_pull_request_auto_merge_for_target(&GithubTarget::Project(project_id), number)
    }

    /// Disables auto-merge on a pull request on `target`.
    pub fn disable_pull_request_auto_merge_for_target(
        &self,
        target: &GithubTarget,
        number: u32,
    ) -> Result<()> {
        let loc = self.resolve_github_location(target)?;
        github::disable_auto_merge(&self.gh, loc.as_loc(), number)
    }

    /// Adds a conversation comment to a pull request.
    pub fn comment_pull_request(&self, project_id: u32, number: u32, body: &str) -> Result<()> {
        self.comment_pull_request_for_target(&GithubTarget::Project(project_id), number, body)
    }

    /// Adds a conversation comment to a pull request on `target`.
    pub fn comment_pull_request_for_target(
        &self,
        target: &GithubTarget,
        number: u32,
        body: &str,
    ) -> Result<()> {
        let loc = self.resolve_github_location(target)?;
        github::comment_pull_request(&self.gh, loc.as_loc(), number, body)
    }

    /// Moves a pull request out of draft (`draft` false), or back into it.
    pub fn set_pull_request_draft(&self, project_id: u32, number: u32, draft: bool) -> Result<()> {
        self.set_pull_request_draft_for_target(&GithubTarget::Project(project_id), number, draft)
    }

    /// Moves a pull request out of draft, or back into it, on `target`.
    pub fn set_pull_request_draft_for_target(
        &self,
        target: &GithubTarget,
        number: u32,
        draft: bool,
    ) -> Result<()> {
        let loc = self.resolve_github_location(target)?;
        github::set_pull_request_draft(&self.gh, loc.as_loc(), number, draft)
    }

    /// Brings a pull request's branch up to date with its base.
    pub fn update_pull_request_branch(&self, project_id: u32, number: u32) -> Result<()> {
        self.update_pull_request_branch_for_target(&GithubTarget::Project(project_id), number)
    }

    /// Brings a pull request's branch up to date with its base on `target`.
    pub fn update_pull_request_branch_for_target(
        &self,
        target: &GithubTarget,
        number: u32,
    ) -> Result<()> {
        let loc = self.resolve_github_location(target)?;
        github::update_pull_request_branch(&self.gh, loc.as_loc(), number)
    }

    /// Runs the failed jobs of these GitHub Actions workflow runs again, and the jobs that need
    /// them; jobs that passed are kept.
    pub fn rerun_failed_jobs_for_target(
        &self,
        target: &GithubTarget,
        run_ids: &[u64],
    ) -> Result<()> {
        let loc = self.resolve_github_location(target)?;
        github::rerun_failed_jobs(&self.gh, loc.as_loc(), run_ids)
    }

    /// The people and labels a pull request's settings can pick from.
    pub fn pull_request_candidates(&self, project_id: u32) -> Result<PullRequestCandidates> {
        self.pull_request_candidates_for_target(&GithubTarget::Project(project_id))
    }

    /// The people and labels a pull request's settings can pick from for `target`.
    pub fn pull_request_candidates_for_target(
        &self,
        target: &GithubTarget,
    ) -> Result<PullRequestCandidates> {
        let loc = self.resolve_github_location(target)?;
        github::pull_request_candidates(&self.gh, loc.as_loc())
    }

    /// Changes a pull request's reviewers, assignees and labels.
    pub fn edit_pull_request(
        &self,
        project_id: u32,
        number: u32,
        edit: &PullRequestEdit,
    ) -> Result<()> {
        self.edit_pull_request_for_target(&GithubTarget::Project(project_id), number, edit)
    }

    /// Changes a pull request's reviewers, assignees and labels on `target`.
    pub fn edit_pull_request_for_target(
        &self,
        target: &GithubTarget,
        number: u32,
        edit: &PullRequestEdit,
    ) -> Result<()> {
        let loc = self.resolve_github_location(target)?;
        github::edit_pull_request(&self.gh, loc.as_loc(), number, edit)
    }

    /// Closes a pull request on GitHub without merging it.
    pub fn close_pull_request(&self, project_id: u32, number: u32) -> Result<()> {
        self.close_pull_request_for_target(&GithubTarget::Project(project_id), number)
    }

    /// Closes a pull request on `target` without merging it.
    pub fn close_pull_request_for_target(&self, target: &GithubTarget, number: u32) -> Result<()> {
        let loc = self.resolve_github_location(target)?;
        github::close_pull_request(&self.gh, loc.as_loc(), number)
    }
}
