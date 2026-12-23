//! Per-project retained GitHub cache (`IssuesState`, Issues, Pull Requests, details,
//! templates, candidates) with background prefetch on terminal open.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::{App, AppContext as _, Context, Entity, Global};
use oxide_core::{
    GithubAvailability, GithubTarget, IssueDetail, IssueSummary, IssueTemplateSet, IssuesState,
    PullRequest, PullRequestCandidates, PullRequestDetail, PullRequestFilter,
};

use oxide_ui::bridge::CoreGlobal;

/// Cached entries younger than this are served without background revalidation.
pub const FRESH_TTL: Duration = Duration::from_secs(60);
pub const MAX_CACHED_ISSUE_DETAILS: usize = 24;
pub const MAX_CACHED_PR_DETAILS: usize = 24;
pub const MAX_CACHED_LIST_KEYS_PER_PROJECT: usize = 8;

pub type IssueListKey = (bool, bool, String);
pub type PrListKey = (PullRequestFilter, String);

fn touch_lru<K: PartialEq>(order: &mut VecDeque<K>, key: K) {
    if let Some(pos) = order.iter().position(|existing| existing == &key) {
        order.remove(pos);
    }
    order.push_back(key);
}

#[derive(Clone, Default)]
pub struct ProjectGithubData {
    pub state: Option<(IssuesState, Instant)>,
    pub issues_lists: HashMap<IssueListKey, (Vec<IssueSummary>, Instant)>,
    issues_lists_order: VecDeque<IssueListKey>,
    pub issue_details: HashMap<u32, (IssueDetail, Instant)>,
    pub issue_templates: Option<(IssueTemplateSet, Instant)>,
    pub prs_lists: HashMap<PrListKey, (Vec<PullRequest>, Instant)>,
    prs_lists_order: VecDeque<PrListKey>,
    pub pr_details: HashMap<u32, (PullRequestDetail, Instant)>,
    pub candidates: Option<(PullRequestCandidates, Instant)>,
}

/// Global wrapper holding the retained [`GithubProjectCache`] entity.
pub struct GithubProjectCacheGlobal(pub Entity<GithubProjectCache>);

impl Global for GithubProjectCacheGlobal {}

/// Retained per-repository cache of GitHub Issues and Pull Requests data.
pub struct GithubProjectCache {
    projects: HashMap<GithubTarget, ProjectGithubData>,
    issue_detail_order: VecDeque<(GithubTarget, u32)>,
    pr_detail_order: VecDeque<(GithubTarget, u32)>,
    in_flight_prefetch: HashSet<GithubTarget>,
    last_updated_project: Option<GithubTarget>,
}

impl GithubProjectCache {
    pub fn init(cx: &mut App) -> GithubProjectCacheGlobal {
        GithubProjectCacheGlobal(cx.new(|_| Self::new()))
    }

    pub fn try_entity(cx: &App) -> Option<Entity<Self>> {
        cx.try_global::<GithubProjectCacheGlobal>()
            .map(|g| g.0.clone())
    }

    pub fn new() -> Self {
        Self {
            projects: HashMap::new(),
            issue_detail_order: VecDeque::new(),
            pr_detail_order: VecDeque::new(),
            in_flight_prefetch: HashSet::new(),
            last_updated_project: None,
        }
    }

    /// Convenience helper to trigger background GitHub prefetch for `project_id`.
    pub fn prefetch(project_id: u32, cx: &mut App) {
        Self::prefetch_for_target(GithubTarget::Project(project_id), cx);
    }

    /// Convenience helper to trigger background GitHub prefetch for `target`.
    pub fn prefetch_for_target(target: GithubTarget, cx: &mut App) {
        if let Some(cache) = Self::try_entity(cx) {
            cache.update(cx, |c, cx| c.prefetch_target(target, cx));
        }
    }

    pub fn is_fresh(fetched_at: Instant) -> bool {
        fetched_at.elapsed() < FRESH_TTL
    }

    pub fn is_prefetching(&self, project_id: u32) -> bool {
        self.is_prefetching_target(&GithubTarget::Project(project_id))
    }

    pub fn is_prefetching_target(&self, target: &GithubTarget) -> bool {
        self.in_flight_prefetch.contains(target)
    }

    pub fn last_updated_project(&self) -> Option<u32> {
        match &self.last_updated_project {
            Some(GithubTarget::Project(id)) => Some(*id),
            _ => None,
        }
    }

    pub fn last_updated_target(&self) -> Option<&GithubTarget> {
        self.last_updated_project.as_ref()
    }

    pub fn get_state(&self, project_id: u32) -> Option<&(IssuesState, Instant)> {
        self.get_state_for_target(&GithubTarget::Project(project_id))
    }

    pub fn get_state_for_target(&self, target: &GithubTarget) -> Option<&(IssuesState, Instant)> {
        self.projects.get(target)?.state.as_ref()
    }

    pub fn get_issues_list(
        &self,
        project_id: u32,
        key: &IssueListKey,
    ) -> Option<&(Vec<IssueSummary>, Instant)> {
        self.get_issues_list_for_target(&GithubTarget::Project(project_id), key)
    }

    pub fn get_issues_list_for_target(
        &self,
        target: &GithubTarget,
        key: &IssueListKey,
    ) -> Option<&(Vec<IssueSummary>, Instant)> {
        self.projects.get(target)?.issues_lists.get(key)
    }

    pub fn get_issue_detail(
        &self,
        project_id: u32,
        number: u32,
    ) -> Option<&(IssueDetail, Instant)> {
        self.get_issue_detail_for_target(&GithubTarget::Project(project_id), number)
    }

    pub fn get_issue_detail_for_target(
        &self,
        target: &GithubTarget,
        number: u32,
    ) -> Option<&(IssueDetail, Instant)> {
        self.projects.get(target)?.issue_details.get(&number)
    }

    pub fn get_issue_templates(&self, project_id: u32) -> Option<&(IssueTemplateSet, Instant)> {
        self.get_issue_templates_for_target(&GithubTarget::Project(project_id))
    }

    pub fn get_issue_templates_for_target(
        &self,
        target: &GithubTarget,
    ) -> Option<&(IssueTemplateSet, Instant)> {
        self.projects.get(target)?.issue_templates.as_ref()
    }

    pub fn get_prs_list(
        &self,
        project_id: u32,
        key: &PrListKey,
    ) -> Option<&(Vec<PullRequest>, Instant)> {
        self.get_prs_list_for_target(&GithubTarget::Project(project_id), key)
    }

    pub fn get_prs_list_for_target(
        &self,
        target: &GithubTarget,
        key: &PrListKey,
    ) -> Option<&(Vec<PullRequest>, Instant)> {
        self.projects.get(target)?.prs_lists.get(key)
    }

    pub fn get_pr_detail(
        &self,
        project_id: u32,
        number: u32,
    ) -> Option<&(PullRequestDetail, Instant)> {
        self.get_pr_detail_for_target(&GithubTarget::Project(project_id), number)
    }

    pub fn get_pr_detail_for_target(
        &self,
        target: &GithubTarget,
        number: u32,
    ) -> Option<&(PullRequestDetail, Instant)> {
        self.projects.get(target)?.pr_details.get(&number)
    }

    pub fn get_candidates(&self, project_id: u32) -> Option<&(PullRequestCandidates, Instant)> {
        self.get_candidates_for_target(&GithubTarget::Project(project_id))
    }

    pub fn get_candidates_for_target(
        &self,
        target: &GithubTarget,
    ) -> Option<&(PullRequestCandidates, Instant)> {
        self.projects.get(target)?.candidates.as_ref()
    }

    pub fn put_state(&mut self, project_id: u32, state: IssuesState) {
        self.put_state_for_target(GithubTarget::Project(project_id), state);
    }

    pub fn put_state_for_target(&mut self, target: GithubTarget, state: IssuesState) {
        self.projects.entry(target).or_default().state = Some((state, Instant::now()));
    }

    pub fn put_issues_list(&mut self, project_id: u32, key: IssueListKey, list: Vec<IssueSummary>) {
        self.put_issues_list_for_target(GithubTarget::Project(project_id), key, list);
    }

    pub fn put_issues_list_for_target(
        &mut self,
        target: GithubTarget,
        key: IssueListKey,
        list: Vec<IssueSummary>,
    ) {
        let data = self.projects.entry(target).or_default();
        data.issues_lists
            .insert(key.clone(), (list, Instant::now()));
        touch_lru(&mut data.issues_lists_order, key);
        while data.issues_lists.len() > MAX_CACHED_LIST_KEYS_PER_PROJECT {
            let Some(oldest) = data.issues_lists_order.pop_front() else {
                break;
            };
            data.issues_lists.remove(&oldest);
        }
    }

    pub fn put_issue_detail(&mut self, project_id: u32, number: u32, detail: IssueDetail) {
        self.put_issue_detail_for_target(GithubTarget::Project(project_id), number, detail);
    }

    pub fn put_issue_detail_for_target(
        &mut self,
        target: GithubTarget,
        number: u32,
        detail: IssueDetail,
    ) {
        self.projects
            .entry(target.clone())
            .or_default()
            .issue_details
            .insert(number, (detail, Instant::now()));
        touch_lru(&mut self.issue_detail_order, (target, number));
        while self.issue_detail_order.len() > MAX_CACHED_ISSUE_DETAILS {
            let Some((old_target, old_num)) = self.issue_detail_order.pop_front() else {
                break;
            };
            if let Some(data) = self.projects.get_mut(&old_target) {
                data.issue_details.remove(&old_num);
            }
        }
    }

    pub fn put_issue_templates(&mut self, project_id: u32, templates: IssueTemplateSet) {
        self.put_issue_templates_for_target(GithubTarget::Project(project_id), templates);
    }

    pub fn put_issue_templates_for_target(
        &mut self,
        target: GithubTarget,
        templates: IssueTemplateSet,
    ) {
        self.projects.entry(target).or_default().issue_templates =
            Some((templates, Instant::now()));
    }

    pub fn put_prs_list(&mut self, project_id: u32, key: PrListKey, list: Vec<PullRequest>) {
        self.put_prs_list_for_target(GithubTarget::Project(project_id), key, list);
    }

    pub fn put_prs_list_for_target(
        &mut self,
        target: GithubTarget,
        key: PrListKey,
        list: Vec<PullRequest>,
    ) {
        let data = self.projects.entry(target).or_default();
        data.prs_lists.insert(key.clone(), (list, Instant::now()));
        touch_lru(&mut data.prs_lists_order, key);
        while data.prs_lists.len() > MAX_CACHED_LIST_KEYS_PER_PROJECT {
            let Some(oldest) = data.prs_lists_order.pop_front() else {
                break;
            };
            data.prs_lists.remove(&oldest);
        }
    }

    pub fn put_pr_detail(&mut self, project_id: u32, number: u32, detail: PullRequestDetail) {
        self.put_pr_detail_for_target(GithubTarget::Project(project_id), number, detail);
    }

    pub fn put_pr_detail_for_target(
        &mut self,
        target: GithubTarget,
        number: u32,
        detail: PullRequestDetail,
    ) {
        self.projects
            .entry(target.clone())
            .or_default()
            .pr_details
            .insert(number, (detail, Instant::now()));
        touch_lru(&mut self.pr_detail_order, (target, number));
        while self.pr_detail_order.len() > MAX_CACHED_PR_DETAILS {
            let Some((old_target, old_num)) = self.pr_detail_order.pop_front() else {
                break;
            };
            if let Some(data) = self.projects.get_mut(&old_target) {
                data.pr_details.remove(&old_num);
            }
        }
    }

    pub fn put_candidates(&mut self, project_id: u32, candidates: PullRequestCandidates) {
        self.put_candidates_for_target(GithubTarget::Project(project_id), candidates);
    }

    pub fn put_candidates_for_target(
        &mut self,
        target: GithubTarget,
        candidates: PullRequestCandidates,
    ) {
        self.projects.entry(target).or_default().candidates = Some((candidates, Instant::now()));
    }

    pub fn invalidate_issues_lists(&mut self, project_id: u32) {
        self.invalidate_issues_lists_for_target(&GithubTarget::Project(project_id));
    }

    pub fn invalidate_issues_lists_for_target(&mut self, target: &GithubTarget) {
        if let Some(data) = self.projects.get_mut(target) {
            data.issues_lists.clear();
            data.issues_lists_order.clear();
        }
    }

    pub fn invalidate_prs_lists(&mut self, project_id: u32) {
        self.invalidate_prs_lists_for_target(&GithubTarget::Project(project_id));
    }

    pub fn invalidate_prs_lists_for_target(&mut self, target: &GithubTarget) {
        if let Some(data) = self.projects.get_mut(target) {
            data.prs_lists.clear();
            data.prs_lists_order.clear();
        }
    }

    fn has_fresh_defaults(&self, target: &GithubTarget) -> bool {
        let Some(data) = self.projects.get(target) else {
            return false;
        };
        let Some((state, state_at)) = &data.state else {
            return false;
        };
        if !Self::is_fresh(*state_at) {
            return false;
        }
        if state.availability != GithubAvailability::Ready {
            return true;
        }
        let issues_ok = data
            .issues_lists
            .get(&(false, false, String::new()))
            .is_some_and(|(_, at)| Self::is_fresh(*at));
        let prs_ok = data
            .prs_lists
            .get(&(PullRequestFilter::All, String::new()))
            .is_some_and(|(_, at)| Self::is_fresh(*at));
        issues_ok && prs_ok
    }

    /// Background-fetches `IssuesState`, default open issues, and default open PRs for `project_id`
    /// unless already in-flight or fresh.
    pub fn prefetch_project(&mut self, project_id: u32, cx: &mut Context<Self>) {
        self.prefetch_target(GithubTarget::Project(project_id), cx);
    }

    /// Background-fetches `IssuesState`, default open issues, and default open PRs for `target`
    /// unless already in-flight or fresh.
    pub fn prefetch_target(&mut self, target: GithubTarget, cx: &mut Context<Self>) {
        if self.in_flight_prefetch.contains(&target) || self.has_fresh_defaults(&target) {
            return;
        }
        self.in_flight_prefetch.insert(target.clone());

        let cached_state = self
            .get_state_for_target(&target)
            .filter(|(_, at)| Self::is_fresh(*at))
            .map(|(st, _)| st.clone());
        let core = Arc::clone(&CoreGlobal::read(cx).core);

        cx.spawn(async move |weak, cx| {
            let state_res = match cached_state {
                Some(st) => Ok(st),
                None => {
                    let core_st = Arc::clone(&core);
                    let target_st = target.clone();
                    cx.background_executor()
                        .spawn(async move { core_st.issues_state_for_target(&target_st) })
                        .await
                }
            };

            let (state_opt, issues_opt, prs_opt) = match state_res {
                Ok(st) if st.availability == GithubAvailability::Ready => {
                    let core_issues = Arc::clone(&core);
                    let core_prs = Arc::clone(&core);
                    let target_issues = target.clone();
                    let target_prs = target.clone();
                    let issues_task = cx.background_executor().spawn(async move {
                        core_issues.list_issues_for_target(&target_issues, false, false, "")
                    });
                    let prs_task = cx.background_executor().spawn(async move {
                        core_prs.list_pull_requests_for_target(
                            &target_prs,
                            PullRequestFilter::All,
                            "",
                        )
                    });
                    let (issues_res, prs_res) = (issues_task.await, prs_task.await);
                    (Some(st), issues_res.ok(), prs_res.ok())
                }
                Ok(st) => (Some(st), None, None),
                Err(_) => (None, None, None),
            };

            let _updated = weak.update(cx, |this, cx| {
                this.in_flight_prefetch.remove(&target);
                if let Some(st) = state_opt {
                    this.put_state_for_target(target.clone(), st);
                }
                if let Some(issues) = issues_opt {
                    this.put_issues_list_for_target(
                        target.clone(),
                        (false, false, String::new()),
                        issues,
                    );
                }
                if let Some(prs) = prs_opt {
                    this.put_prs_list_for_target(
                        target.clone(),
                        (PullRequestFilter::All, String::new()),
                        prs,
                    );
                }
                this.last_updated_project = Some(target);
                cx.notify();
            });
        })
        .detach();
    }
}

impl Default for GithubProjectCache {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ready_state() -> IssuesState {
        IssuesState {
            availability: GithubAvailability::Ready,
            guidance: None,
        }
    }

    #[test]
    fn stores_retrieves_and_invalidates_project_entries() {
        let mut cache = GithubProjectCache::new();
        let p1 = GithubTarget::Project(1);
        assert!(cache.get_state(1).is_none());
        assert!(!cache.has_fresh_defaults(&p1));

        cache.put_state(1, ready_state());
        cache.put_issues_list(1, (false, false, String::new()), Vec::new());
        cache.put_prs_list(1, (PullRequestFilter::All, String::new()), Vec::new());
        assert!(cache.has_fresh_defaults(&p1));
        assert_eq!(
            cache.get_state(1).map(|(s, _)| s.availability),
            Some(GithubAvailability::Ready)
        );
        assert!(
            cache
                .get_issues_list(1, &(false, false, String::new()))
                .is_some()
        );
        assert!(
            cache
                .get_prs_list(1, &(PullRequestFilter::All, String::new()))
                .is_some()
        );

        cache.invalidate_issues_lists(1);
        assert!(
            cache
                .get_issues_list(1, &(false, false, String::new()))
                .is_none()
        );
        assert!(!cache.has_fresh_defaults(&p1));
        assert!(
            cache
                .get_prs_list(1, &(PullRequestFilter::All, String::new()))
                .is_some()
        );
    }

    #[test]
    fn ttl_freshness_respects_threshold() {
        let now = Instant::now();
        assert!(GithubProjectCache::is_fresh(now));
        let stale = now - FRESH_TTL - Duration::from_secs(1);
        assert!(!GithubProjectCache::is_fresh(stale));
    }

    #[test]
    fn tracks_in_flight_prefetch_deduplication() {
        let mut cache = GithubProjectCache::new();
        let p42 = GithubTarget::Project(42);
        assert!(!cache.is_prefetching(42));
        cache.in_flight_prefetch.insert(p42.clone());
        assert!(cache.is_prefetching(42));
        cache.in_flight_prefetch.remove(&p42);
        assert!(!cache.is_prefetching(42));
    }

    #[test]
    fn evicts_details_and_search_lists_past_capacity_caps() {
        use oxide_core::{MergeMethod, MergeState, PullRequestPhase};
        let mut cache = GithubProjectCache::new();
        for idx in 0..200u32 {
            let pid = (idx % 20) + 1;
            cache.put_issue_detail(
                pid,
                idx,
                IssueDetail {
                    number: idx,
                    title: format!("Issue {idx}"),
                    body: String::new(),
                    state: "OPEN".to_string(),
                    state_reason: String::new(),
                    author: "a".to_string(),
                    url: String::new(),
                    created_at: String::new(),
                    labels: vec![],
                    assignees: vec![],
                    viewer: "me".to_string(),
                    node_id: String::new(),
                    participants: vec![],
                    timeline: vec![],
                    timeline_truncated: false,
                    reactions: vec![],
                    signed_images: vec![],
                    parent: None,
                    sub_issues_total: 0,
                    sub_issues_completed: 0,
                    sub_issues: vec![],
                    blocked_by_count: 0,
                    blocked_by: vec![],
                    blocking: vec![],
                    status: None,
                    statuses: vec![],
                },
            );
            cache.put_pr_detail(
                pid,
                idx,
                PullRequestDetail {
                    pull_request: PullRequest {
                        number: idx,
                        title: format!("PR {idx}"),
                        url: String::new(),
                        draft: false,
                        base: "main".to_string(),
                        head: "feat".to_string(),
                        cross_repository: false,
                        author: "a".to_string(),
                        created_at: String::new(),
                        status: None,
                    },
                    phase: PullRequestPhase::Open,
                    body: String::new(),
                    head_sha: String::new(),
                    checks: vec![],
                    merge_state: MergeState::Clean,
                    review_decision: None,
                    reviewers: vec![],
                    assignees: vec![],
                    labels: vec![],
                    additions: 0,
                    deletions: 0,
                    viewer: "me".to_string(),
                    merge_methods: vec![MergeMethod::Squash],
                    default_merge_method: Some(MergeMethod::Squash),
                    delete_branch_on_merge: false,
                    viewer_can_merge: true,
                    viewer_is_admin: false,
                    changed_files: 0,
                    node_id: String::new(),
                    participants: vec![],
                    timeline: vec![],
                    timeline_truncated: false,
                    reactions: vec![],
                    signed_images: vec![],
                },
            );
            cache.put_issues_list(1, (false, false, format!("q-{idx}")), Vec::new());
            cache.put_prs_list(1, (PullRequestFilter::All, format!("q-{idx}")), Vec::new());
        }

        let total_issue_details: usize =
            cache.projects.values().map(|p| p.issue_details.len()).sum();
        let total_pr_details: usize = cache.projects.values().map(|p| p.pr_details.len()).sum();
        assert!(total_issue_details <= MAX_CACHED_ISSUE_DETAILS);
        assert!(total_pr_details <= MAX_CACHED_PR_DETAILS);
        let p1 = GithubTarget::Project(1);
        assert!(cache.projects[&p1].issues_lists.len() <= MAX_CACHED_LIST_KEYS_PER_PROJECT);
        assert!(cache.projects[&p1].prs_lists.len() <= MAX_CACHED_LIST_KEYS_PER_PROJECT);

        // Oldest entries were evicted; newest entries remain.
        assert!(cache.get_issue_detail(1, 0).is_none());
        assert!(cache.get_issue_detail(20, 199).is_some());
        assert!(cache.get_pr_detail(1, 0).is_none());
        assert!(cache.get_pr_detail(20, 199).is_some());
        assert!(
            cache
                .get_issues_list(1, &(false, false, "q-0".to_string()))
                .is_none()
        );
        assert!(
            cache
                .get_issues_list(1, &(false, false, "q-199".to_string()))
                .is_some()
        );
    }
}
