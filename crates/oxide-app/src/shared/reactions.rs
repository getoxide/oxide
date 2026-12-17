//! GitHub reaction bar for issue/PR descriptions, comments, and reviews.

use std::sync::Arc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::{ActiveTheme as _, Sizable as _, h_flex};
use gpui_kit::{
    AnyElement, App, InteractiveElement as _, IntoElement as _, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled as _, div, px,
};
use oxide_core::{ReactionContent, ReactionGroup};

use oxide_ui::assets::LucideIcon;
use oxide_ui::theme::OxideTheme;

pub const ALL_REACTIONS: &[(ReactionContent, &str, &str)] = &[
    (ReactionContent::ThumbsUp, "👍", "Thumbs up"),
    (ReactionContent::ThumbsDown, "👎", "Thumbs down"),
    (ReactionContent::Laugh, "😄", "Laugh"),
    (ReactionContent::Hooray, "🎉", "Hooray"),
    (ReactionContent::Confused, "😕", "Confused"),
    (ReactionContent::Heart, "❤️", "Heart"),
    (ReactionContent::Rocket, "🚀", "Rocket"),
    (ReactionContent::Eyes, "👀", "Eyes"),
];

pub type ReactionToggleCallback =
    Arc<dyn Fn(String, ReactionContent, bool, &mut App) + Send + Sync>;

pub fn reaction_emoji(content: ReactionContent) -> &'static str {
    ALL_REACTIONS
        .iter()
        .find(|(c, _, _)| *c == content)
        .map(|(_, emoji, _)| *emoji)
        .unwrap_or("👍")
}

/// Applies an optimistic toggle to `groups`, dropping empty groups and preserving GitHub's order.
pub fn toggle_reaction_groups(
    groups: &[ReactionGroup],
    content: ReactionContent,
    add: bool,
) -> Vec<ReactionGroup> {
    let mut next: Vec<ReactionGroup> = groups.to_vec();
    if !next.iter().any(|g| g.content == content) {
        next.push(ReactionGroup {
            content,
            count: 0,
            viewer_has_reacted: false,
        });
    }
    for g in &mut next {
        if g.content == content && g.viewer_has_reacted != add {
            g.viewer_has_reacted = add;
            if add {
                g.count += 1;
            } else {
                g.count = g.count.saturating_sub(1);
            }
        }
    }
    next.retain(|g| g.count > 0);
    next.sort_by_key(|g| {
        ALL_REACTIONS
            .iter()
            .position(|(c, _, _)| *c == g.content)
            .unwrap_or(usize::MAX)
    });
    next
}

/// Renders active reaction counts (`count > 0`) as rounded-full pills plus a smiley Popover picker.
pub fn render_reaction_bar(
    id_prefix: &str,
    subject_id: &str,
    reactions: &[ReactionGroup],
    on_toggle: &ReactionToggleCallback,
    cx: &App,
) -> AnyElement {
    let existing: Vec<ReactionGroup> = reactions.iter().filter(|r| r.count > 0).cloned().collect();
    if subject_id.is_empty() && existing.is_empty() {
        return div().into_any_element();
    }
    let theme = cx.theme();
    let palette = OxideTheme::read(cx).palette;
    let editable = !subject_id.is_empty();
    let sid_pop = subject_id.to_string();
    let cb_pop = Arc::clone(on_toggle);
    let reactions_owned: Vec<ReactionGroup> = reactions.to_vec();
    let pop_id = SharedString::from(format!("{id_prefix}-react-pop"));
    let trigger_id = SharedString::from(format!("{id_prefix}-react-add"));
    let prefix_owned = id_prefix.to_string();

    let mut row = h_flex().flex_wrap().gap(px(4.0)).items_center().children(
        existing.into_iter().enumerate().map(|(idx, group)| {
            let sid = subject_id.to_string();
            let cb = Arc::clone(on_toggle);
            let content = group.content;
            let next_add = !group.viewer_has_reacted;
            let reacted = group.viewer_has_reacted;
            let pill_id = SharedString::from(format!("{id_prefix}-react-{idx}"));

            let mut pill = h_flex()
                .id(pill_id)
                .h(px(24.0))
                .px(px(8.0))
                .gap(px(4.0))
                .items_center()
                .rounded_full()
                .border_1()
                .text_xs()
                .border_color(if reacted {
                    palette.accent
                } else {
                    palette.element_border
                })
                .bg(if reacted {
                    palette.tint(palette.accent, 0.14)
                } else {
                    theme.transparent
                })
                .text_color(if reacted {
                    palette.text_bright
                } else {
                    palette.text_muted
                });
            if editable {
                let hover_bg = if reacted {
                    palette.tint(palette.accent, 0.22)
                } else {
                    palette.element_hover
                };
                pill = pill
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover_bg))
                    .active(|s| s.bg(palette.element_active))
                    .on_click(move |_, _, cx| {
                        cb(sid.clone(), content, next_add, cx);
                    });
            }
            pill.child(reaction_emoji(content))
                .child(div().child(group.count.to_string()))
        }),
    );

    if editable {
        row = row.child(
            Popover::new(pop_id)
                .trigger(
                    // GitHub's round, outlined "add reaction" button.
                    Button::new(trigger_id)
                        .ghost()
                        .xsmall()
                        .size(px(26.0))
                        .rounded_full()
                        .border_1()
                        .border_color(palette.element_border)
                        .bg(palette.surface)
                        .text_color(palette.text_muted)
                        .icon(LucideIcon::FaceSlightlySmiling)
                        .tooltip("Add reaction"),
                )
                .content(move |_, _, _| {
                    let reactions_snapshot = reactions_owned.clone();
                    let sid_base = sid_pop.clone();
                    let cb_base = Arc::clone(&cb_pop);
                    let prefix = prefix_owned.clone();
                    h_flex()
                        .gap(px(2.0))
                        .on_key_down(|ev, window, cx| match ev.keystroke.key.as_str() {
                            "right" | "down" => {
                                window.focus_next(cx);
                                cx.stop_propagation();
                            }
                            "left" | "up" => {
                                window.focus_prev(cx);
                                cx.stop_propagation();
                            }
                            _ => {}
                        })
                        .children(ALL_REACTIONS.iter().enumerate().map(
                            move |(idx, &(content, emoji, label))| {
                                let already_reacted = reactions_snapshot
                                    .iter()
                                    .any(|r| r.content == content && r.viewer_has_reacted);
                                let sid = sid_base.clone();
                                let cb = Arc::clone(&cb_base);
                                let btn = Button::new(SharedString::from(format!(
                                    "{prefix}-add-react-{idx}"
                                )))
                                .xsmall()
                                .tooltip(label);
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
        );
    }

    row.text_color(theme.foreground).into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toggles_reactions_optimistically() {
        let initial = vec![ReactionGroup {
            content: ReactionContent::ThumbsUp,
            count: 1,
            viewer_has_reacted: false,
        }];
        let added = toggle_reaction_groups(&initial, ReactionContent::ThumbsUp, true);
        assert_eq!(added[0].count, 2);
        assert!(added[0].viewer_has_reacted);

        let removed = toggle_reaction_groups(&added, ReactionContent::ThumbsUp, false);
        assert_eq!(removed[0].count, 1);
        assert!(!removed[0].viewer_has_reacted);

        let rocket = toggle_reaction_groups(&removed, ReactionContent::Rocket, true);
        assert_eq!(rocket.len(), 2);
        assert_eq!(rocket[1].content, ReactionContent::Rocket);
    }
}
