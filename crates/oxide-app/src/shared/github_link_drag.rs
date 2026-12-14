//! Dragging an issue or pull request row onto a Terminal, which types its URL there.

use gpui_kit::component::{ActiveTheme as _, Icon, h_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AppContext as _, Context, IntoElement, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement, Styled as _, Window, div, px,
};

use crate::assets::LucideIcon;

/// Drag payload of an issue or pull request row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DraggedGithubLink {
    is_pull_request: bool,
    number: u32,
    title: SharedString,
    url: SharedString,
}

impl DraggedGithubLink {
    pub fn issue(number: u32, title: &str, url: &str) -> Self {
        Self::new(false, number, title, url)
    }

    pub fn pull_request(number: u32, title: &str, url: &str) -> Self {
        Self::new(true, number, title, url)
    }

    fn new(is_pull_request: bool, number: u32, title: &str, url: &str) -> Self {
        Self {
            is_pull_request,
            number,
            title: title.to_string().into(),
            url: url.to_string().into(),
        }
    }

    pub fn url(&self) -> &str {
        &self.url
    }
}

/// What follows the pointer while the row is dragged.
struct DraggedGithubLinkGhost(DraggedGithubLink);

impl Render for DraggedGithubLinkGhost {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let icon = if self.0.is_pull_request {
            LucideIcon::GitPullRequest
        } else {
            LucideIcon::CircleDot
        };
        h_flex()
            .max_w(px(280.))
            .px_2p5()
            .py_1()
            .gap_1p5()
            .items_center()
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .text_color(theme.popover_foreground)
            .shadow_md()
            .text_xs()
            .child(Icon::new(icon).size_3p5().flex_none())
            .child(div().flex_none().child(format!("#{}", self.0.number)))
            .child(div().min_w_0().truncate().child(self.0.title.clone()))
    }
}

pub(crate) trait GithubLinkDragExt:
    StatefulInteractiveElement + FluentBuilder + Sized
{
    /// Lets the element be dragged onto a Terminal as `link`. A link without a URL has nothing to
    /// drop, so its element stays put.
    fn draggable_github_link(self, link: DraggedGithubLink) -> Self {
        self.when(!link.url.is_empty(), |element| {
            element.on_drag(link, |link, _, _, cx| {
                cx.new(|_| DraggedGithubLinkGhost(link.clone()))
            })
        })
    }
}

impl<E: StatefulInteractiveElement + FluentBuilder> GithubLinkDragExt for E {}

#[cfg(test)]
pub(crate) mod test_support {
    use std::cell::RefCell;
    use std::rc::Rc;

    use gpui_kit::{
        AnyView, Context, InteractiveElement as _, IntoElement, ParentElement as _, Render,
        Styled as _, TestSupportExt as _, Window, div, px,
    };

    use super::DraggedGithubLink;

    /// The view under test beside a drop target that records the link it receives.
    struct Probe {
        view: AnyView,
        dropped: Rc<RefCell<Option<DraggedGithubLink>>>,
    }

    impl Render for Probe {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let dropped = self.dropped.clone();
            gpui_kit::component::h_flex()
                .size_full()
                .child(div().w(px(360.)).h_full().child(self.view.clone()))
                .child(
                    div()
                        .id("drop-probe")
                        .test_support()
                        .flex_1()
                        .h_full()
                        .on_drop(move |link: &DraggedGithubLink, _, _| {
                            *dropped.borrow_mut() = Some(link.clone());
                        }),
                )
        }
    }

    /// Drags the element `id` of `view` onto a drop target and returns the link it gave.
    pub(crate) fn drag_onto_probe(
        view: impl Into<AnyView>,
        id: &'static str,
        window: &mut Window,
        cx: &mut gpui_kit::App,
    ) -> Option<DraggedGithubLink> {
        use gpui_kit::test::TestWindowExt as _;

        let dropped = Rc::new(RefCell::new(None));
        let probe = Probe {
            view: view.into(),
            dropped: dropped.clone(),
        };
        window.replace_root(cx, |_, _| probe);
        window.drag_to(id, "drop-probe", cx);
        dropped.borrow_mut().take()
    }
}
