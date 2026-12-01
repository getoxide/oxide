//! GitHub reaction bar for issue/PR descriptions, comments, and reviews.

use std::sync::Arc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::{ActiveTheme as _, IconName, Sizable as _, h_flex};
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

/// Renders active reaction counts (`count > 0`) as compact pills plus a quiet `+` Popover picker.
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
    let sid_pop = subject_id.to_string();
    let cb_pop = Arc::clone(on_toggle);
    let reactions_owned: Vec<ReactionGroup> = reactions.to_vec();
    let pop_id = SharedString::from(format!("{id_prefix}-react-pop"));
    let trigger_id = SharedString::from(format!("{id_prefix}-react-add"));
    let prefix_owned = id_prefix.to_string();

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
            Popover::new(pop_id)
                .trigger(
                    Button::new(trigger_id)
                        .ghost()
                        .xsmall()
                        .icon(IconName::Plus),
                )
                .content(move |_, _, _| {
                    let reactions_snapshot = reactions_owned.clone();
                    let sid_base = sid_pop.clone();
                    let cb_base = Arc::clone(&cb_pop);
                    let prefix = prefix_owned.clone();
                    h_flex()
                        .gap(px(2.0))
                        .children(ALL_REACTIONS.iter().enumerate().map(
                            move |(idx, &(content, emoji))| {
                                let already_reacted = reactions_snapshot
                                    .iter()
                                    .any(|r| r.content == content && r.viewer_has_reacted);
                                let sid = sid_base.clone();
                                let cb = Arc::clone(&cb_base);
                                let btn = Button::new(SharedString::from(format!(
                                    "{prefix}-add-react-{idx}"
                                )))
                                .xsmall();
                                let btn = if already_reacted {
                                    btn.primary()
                                } else {
                                    btn.ghost()
                                };
                                btn.label(emoji).on_click(move |_, _, cx| {
                                    cb(sid.clone(), content, !already_reacted, cx);
                                })
                            },
                        ))
                }),
        )
        .text_color(theme.foreground)
        .into_any_element()
}
