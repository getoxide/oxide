//! What Core does with GitHub for a Project.

use crate::{
    Core, GithubAccountStatus, GithubRepository, IssueCloseReason, IssueDetail, IssueEdit,
    IssueSummary, IssueTemplateFile, IssuesState, MergeMethod, NewPullRequest, PullRequest,
    PullRequestCandidates, PullRequestDetail, PullRequestDraft, PullRequestEdit, PullRequestInput,
    ReactionContent, Result, branch, github,
};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

impl Core {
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
        github::pull_request_base_branches(&self.gh, &self.main_checkout(project_id)?)
    }

    /// Availability of GitHub CLI for issues, and guidance if missing/logged out.
    pub fn issues_state(&self, project_id: u32) -> Result<IssuesState> {
        Ok(github::issues_state(
            &self.gh,
            &self.main_checkout(project_id)?,
        ))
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
        github::list_issues(
            &self.gh,
            &self.main_checkout(project_id)?,
            closed,
            mine,
            search,
        )
    }

    /// Detailed issue with its description, status and comments.
    pub fn issue_detail(&self, project_id: u32, number: u32) -> Result<IssueDetail> {
        github::issue_detail(&self.gh, &self.main_checkout(project_id)?, number, false)
    }

    /// [`Core::issue_detail`] for a background poll: it reads only the first page of the
    /// Activity Timeline, reusing the rest from a full read made in the last few minutes.
    pub fn poll_issue_detail(&self, project_id: u32, number: u32) -> Result<IssueDetail> {
        github::issue_detail(&self.gh, &self.main_checkout(project_id)?, number, true)
    }

    /// The files of the repository's issue templates directory on GitHub.
    pub fn issue_templates(&self, project_id: u32) -> Result<Vec<IssueTemplateFile>> {
        github::issue_templates(&self.gh, &self.main_checkout(project_id)?)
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
        github::create_issue(
            &self.gh,
            &self.main_checkout(project_id)?,
            title,
            body,
            assignees,
            labels,
        )
    }

    /// Rewrites a comment of a pull request or an issue.
    pub fn edit_comment(&self, project_id: u32, id: &str, body: &str) -> Result<()> {
        github::edit_comment(&self.gh, &self.main_checkout(project_id)?, id, body)
    }

    /// Deletes a comment of a pull request or an issue.
    pub fn delete_comment(&self, project_id: u32, id: &str) -> Result<()> {
        github::delete_comment(&self.gh, &self.main_checkout(project_id)?, id)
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
        github::toggle_reaction(
            &self.gh,
            &self.main_checkout(project_id)?,
            subject_id,
            content,
            add,
        )
    }

    /// Adds a comment to an issue.
    pub fn comment_issue(&self, project_id: u32, number: u32, body: &str) -> Result<()> {
        github::comment_issue(&self.gh, &self.main_checkout(project_id)?, number, body)
    }

    /// Closes an issue with a reason, and a comment when given.
    pub fn close_issue(
        &self,
        project_id: u32,
        number: u32,
        reason: IssueCloseReason,
        comment: &str,
    ) -> Result<()> {
        github::close_issue(
            &self.gh,
            &self.main_checkout(project_id)?,
            number,
            reason,
            comment,
        )
    }

    /// Reopens a closed issue.
    pub fn reopen_issue(&self, project_id: u32, number: u32) -> Result<()> {
        github::reopen_issue(&self.gh, &self.main_checkout(project_id)?, number)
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
        github::set_issue_status(
            &self.gh,
            &self.main_checkout(project_id)?,
            number,
            status_id,
            duplicate_of,
        )
    }

    /// Changes an issue's title, description, assignees and labels.
    pub fn edit_issue(&self, project_id: u32, number: u32, edit: &IssueEdit) -> Result<()> {
        github::edit_issue(&self.gh, &self.main_checkout(project_id)?, number, edit)
    }

    /// Updates a pull request's description body.
    pub fn edit_pull_request_body(&self, project_id: u32, number: u32, body: &str) -> Result<()> {
        github::edit_pull_request_body(&self.gh, &self.main_checkout(project_id)?, number, body)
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
        github::fetch_github_image(&self.gh, &self.main_checkout(project_id)?, url)
    }

    /// Resolves and fetches the avatar for a GitHub user or GitHub App bot (`app/<slug>` or
    /// `<slug>[bot]`) as a `data:` URL.
    pub fn fetch_github_avatar(
        &self,
        project_id: u32,
        login: &str,
        size_px: u32,
    ) -> Result<String> {
        github::fetch_github_avatar(&self.gh, &self.main_checkout(project_id)?, login, size_px)
    }

    /// Opens a link on a host outside the allowlist, after the user confirmed the host.
    pub fn open_confirmed_link(&self, url: &str) -> Result<()> {
        self.system().open_url(github::confirmed_url(url)?);
        Ok(())
    }

    /// Open pull requests of the Project's repository: only the user's own, if
    /// `mine`, and matching the search, if not empty: titles and numbers, or GitHub
    /// qualifiers such as `label:bug`.
    pub fn list_pull_requests(
        &self,
        project_id: u32,
        mine: bool,
        search: &str,
    ) -> Result<Vec<PullRequest>> {
        github::list_pull_requests(&self.gh, &self.main_checkout(project_id)?, mine, search)
    }

    /// A pull request's description, checks, conversation, allowed merge
    /// methods and changed files.
    pub fn pull_request_detail(&self, project_id: u32, number: u32) -> Result<PullRequestDetail> {
        github::pull_request_detail(&self.gh, &self.main_checkout(project_id)?, number, false)
    }

    /// [`Core::pull_request_detail`] for a background poll: it reads only the first page of the
    /// Activity Timeline, reusing the rest from a full read made in the last few minutes.
    pub fn poll_pull_request_detail(
        &self,
        project_id: u32,
        number: u32,
    ) -> Result<PullRequestDetail> {
        github::pull_request_detail(&self.gh, &self.main_checkout(project_id)?, number, true)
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
    /// `head` is validated as an existing local branch that is not a main one. Starts `git`.
    pub fn pull_request_draft(
        &self,
        project_id: u32,
        head: Option<&str>,
    ) -> Result<PullRequestDraft> {
        let cwd = self.main_checkout(project_id)?;
        github::pull_request_draft(&self.gh, &cwd, head)
    }

    /// How many commits the Project's local branch `head` has beyond `base`, from local Git
    /// only; `None` when `base` is unknown locally. Both are validated as branch names and
    /// `head` must exist locally. Starts `git`.
    pub fn pull_request_commits_beyond(
        &self,
        project_id: u32,
        head: &str,
        base: &str,
    ) -> Result<Option<u32>> {
        github::pull_request_commits_beyond(&self.main_checkout(project_id)?, head, base)
    }

    /// Pushes the chosen head branch of the Project's folder if needed, without checking it
    /// out, then opens a pull request for it.
    pub fn create_pull_request(
        &self,
        project_id: u32,
        input: &PullRequestInput,
    ) -> Result<PullRequest> {
        let cwd = self.main_checkout(project_id)?;
        self.git
            .mutate(&cwd, || github::create_pull_request(&self.gh, &cwd, input))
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
        let cwd = self.main_checkout(project_id)?;
        self.git.mutate(&cwd, || {
            github::merge_pull_request(&self.gh, &cwd, number, method, delete_branch, auto)
        })
    }

    /// Disables auto-merge on a pull request.
    pub fn disable_pull_request_auto_merge(&self, project_id: u32, number: u32) -> Result<()> {
        let cwd = self.main_checkout(project_id)?;
        github::disable_auto_merge(&self.gh, &cwd, number)
    }

    /// Adds a conversation comment to a pull request.
    pub fn comment_pull_request(&self, project_id: u32, number: u32, body: &str) -> Result<()> {
        github::comment_pull_request(&self.gh, &self.main_checkout(project_id)?, number, body)
    }

    /// Moves a pull request out of draft (`draft` false), or back into it.
    pub fn set_pull_request_draft(&self, project_id: u32, number: u32, draft: bool) -> Result<()> {
        github::set_pull_request_draft(&self.gh, &self.main_checkout(project_id)?, number, draft)
    }

    /// Brings a pull request's branch up to date with its base.
    pub fn update_pull_request_branch(&self, project_id: u32, number: u32) -> Result<()> {
        github::update_pull_request_branch(&self.gh, &self.main_checkout(project_id)?, number)
    }

    /// The people and labels a pull request's settings can pick from.
    pub fn pull_request_candidates(&self, project_id: u32) -> Result<PullRequestCandidates> {
        github::pull_request_candidates(&self.gh, &self.main_checkout(project_id)?)
    }

    /// Changes a pull request's reviewers, assignees and labels.
    pub fn edit_pull_request(
        &self,
        project_id: u32,
        number: u32,
        edit: &PullRequestEdit,
    ) -> Result<()> {
        github::edit_pull_request(&self.gh, &self.main_checkout(project_id)?, number, edit)
    }

    /// Closes a pull request on GitHub without merging it.
    pub fn close_pull_request(&self, project_id: u32, number: u32) -> Result<()> {
        github::close_pull_request(&self.gh, &self.main_checkout(project_id)?, number)
    }
}
