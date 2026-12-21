//! The latest release tags that release badges show, read through `Core::latest_release_tag`.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::{App, AppContext as _, Context, Entity, Global};

use crate::bridge::CoreGlobal;

/// How long an answer, or a failure, is shown before the tag is asked for again.
const REFRESH_AFTER: Duration = Duration::from_secs(5 * 60);

/// What is known of a repository's latest release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReleaseTag {
    Loading,
    Tag(String),
    Unavailable,
}

struct Entry {
    tag: ReleaseTag,
    asked_at: Instant,
}

/// Latest release tags by `owner/repo`, read one at a time so a file full of badges never starts
/// many `gh` processes.
#[derive(Default)]
pub struct ReleaseTags {
    entries: HashMap<String, Entry>,
    queue: VecDeque<String>,
    reading: bool,
}

struct ReleaseTagsGlobal(Entity<ReleaseTags>);

impl Global for ReleaseTagsGlobal {}

impl ReleaseTags {
    pub(crate) fn init(cx: &mut App) {
        let tags = cx.new(|_| Self::default());
        cx.set_global(ReleaseTagsGlobal(tags));
    }

    pub fn try_entity(cx: &App) -> Option<Entity<Self>> {
        cx.try_global::<ReleaseTagsGlobal>().map(|g| g.0.clone())
    }

    /// What is known of the latest release of `repo`, asking for it when it was never read or is
    /// old. While an old answer is read again it stays the one shown.
    pub fn latest(repo: &str, cx: &mut App) -> ReleaseTag {
        let Some(tags) = Self::try_entity(cx) else {
            return ReleaseTag::Unavailable;
        };
        let now = cx.background_executor().now();
        let known = tags.read(cx).entries.get(repo);
        if let Some(entry) = known
            && now.saturating_duration_since(entry.asked_at) < REFRESH_AFTER
        {
            return entry.tag.clone();
        }
        let shown = known.map_or(ReleaseTag::Loading, |entry| entry.tag.clone());
        tags.update(cx, |this, cx| {
            this.entries.insert(
                repo.to_string(),
                Entry {
                    tag: shown.clone(),
                    asked_at: now,
                },
            );
            this.queue.push_back(repo.to_string());
            this.read_next(cx);
        });
        shown
    }

    /// Keeps the answer for `repo` and tells the views that show it.
    pub fn record(&mut self, repo: String, tag: ReleaseTag, cx: &mut Context<Self>) {
        let asked_at = cx.background_executor().now();
        self.entries.insert(repo, Entry { tag, asked_at });
        cx.notify();
    }

    fn read_next(&mut self, cx: &mut Context<Self>) {
        if self.reading {
            return;
        }
        let Some(repo) = self.queue.pop_front() else {
            return;
        };
        self.reading = true;
        let core = Arc::clone(&CoreGlobal::read(cx).core);
        cx.spawn(async move |weak, cx| {
            let slug = repo.clone();
            let read = cx
                .background_executor()
                .spawn(async move { core.latest_release_tag(&slug) })
                .await;
            let _updated = weak.update(cx, |this, cx| {
                this.reading = false;
                let tag = read.map_or(ReleaseTag::Unavailable, ReleaseTag::Tag);
                this.record(repo, tag, cx);
                this.read_next(cx);
            });
        })
        .detach();
    }
}
