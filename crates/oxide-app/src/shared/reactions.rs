//! GitHub reaction bar for issue/PR descriptions, comments, and reviews.

use std::sync::Arc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, IntoElement as _, ParentElement as _, SharedString, Styled as _, div, px,
};
use oxide_core::{ReactionContent, ReactionGroup};

pub const ALL_REACTIONS: &[(ReactionContent, &str)] = &[
    (ReactionContent::ThumbsUp, "👍"),
    (ReactionContent::ThumbsDown, "👎"),
    (ReactionContent::Laugh, "😄"),
    (ReactionContent::Hooray, "🎉"),
    (ReactionContent::Confused, "😕"),
    (ReactionContent::Heart, "❤️"),
    (ReactionContent::Rocket, "🚀"),
    (ReactionContent::Eyes, "👀"),
];

pub type ReactionToggleCallback =
    Arc<dyn Fn(String, ReactionContent, bool, &mut App) + Send + Sync>;

pub fn reaction_emoji(content: ReactionContent) -> &'static str {
    ALL_REACTIONS
        .iter()
        .find(|(c, _)| *c == content)
        .map(|(_, emoji)| *emoji)
        .unwrap_or("👍")
}

/// Renders active reaction counts and a compact picker row to toggle any of the 8 reactions.
pub fn render_reaction_bar(
    id_prefix: &str,
    subject_id: &str,
    reactions: &[ReactionGroup],
    on_toggle: &ReactionToggleCallback,
    cx: &App,
) -> AnyElement {
    if subject_id.is_empty() {
        return div().into_any_element();
    }
    let theme = cx.theme();
    let existing: Vec<ReactionGroup> = reactions.iter().filter(|r| r.count > 0).cloned().collect();

    h_flex()
        .flex_wrap()
        .gap(px(4.0))
        .items_center()
        .children(existing.into_iter().enumerate().map(|(idx, group)| {
            let sid = subject_id.to_string();
            let cb = Arc::clone(on_toggle);
            let content = group.content;
            let next_add = !group.viewer_has_reacted;
            let btn = Button::new(SharedString::from(format!("{id_prefix}-react-{idx}"))).xsmall();
            let btn = if group.viewer_has_reacted {
                btn.primary()
            } else {
                btn.outline()
            };
            btn.label(format!("{} {}", reaction_emoji(content), group.count))
                .on_click(move |_, _, cx| {
                    cb(sid.clone(), content, next_add, cx);
                })
        }))
        .child(
            h_flex()
                .gap(px(2.0))
                .pl(px(2.0))
                .when(reactions.is_empty(), |row| row.pl(px(0.0)))
                .children(
                    ALL_REACTIONS
                        .iter()
                        .enumerate()
                        .map(|(idx, &(content, emoji))| {
                            let already_reacted = reactions
                                .iter()
                                .any(|r| r.content == content && r.viewer_has_reacted);
                            let sid = subject_id.to_string();
                            let cb = Arc::clone(on_toggle);
                            Button::new(SharedString::from(format!("{id_prefix}-add-react-{idx}")))
                                .ghost()
                                .xsmall()
                                .label(emoji)
                                .on_click(move |_, _, cx| {
                                    cb(sid.clone(), content, !already_reacted, cx);
                                })
                        }),
                ),
        )
        .text_color(theme.foreground)
        .into_any_element()
}
