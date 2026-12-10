//! A GitHub error shown next to the action it concerns: one sentence that says what to do, a
//! Reload command when the failure may pass on its own, and a way to dismiss it.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Icon, IconName, Sizable as _, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, ClickEvent, InteractiveElement as _, IntoElement, ParentElement as _,
    SharedString, Styled as _, TestSupportExt as _, Window, div,
};

use crate::assets::LucideIcon;
use crate::theme::OxideTheme;
use crate::theme::scale::{ButtonRole, icon, space, text};

/// Where in a Surface an error is shown: beside the action that failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorPlace {
    /// Loading the list or the open object, or editing it from its header.
    Page,
    /// The New issue / New pull request form, by its create button.
    Create,
    /// The comment box.
    Comment,
    /// The sticky footer: close, reopen, merge, ready for review.
    Footer,
}

/// An error a Surface shows until it is dismissed or the action works.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionError {
    place: ErrorPlace,
    message: SharedString,
    reload: bool,
}

impl ActionError {
    /// The error Core returned for an action at `place`; a transient one offers Reload.
    pub fn from_core(place: ErrorPlace, error: &oxide_core::Error) -> Self {
        Self {
            place,
            message: error.to_string().into(),
            reload: matches!(error, oxide_core::Error::GithubTransient(_)),
        }
    }

    /// An error the Surface words itself, such as a missing field.
    pub fn said(place: ErrorPlace, message: impl Into<SharedString>) -> Self {
        Self {
            place,
            message: message.into(),
            reload: false,
        }
    }

    pub fn place(&self) -> ErrorPlace {
        self.place
    }

    pub fn message(&self) -> &SharedString {
        &self.message
    }

    /// Whether the failure may pass on its own, so Reload is offered.
    pub fn offers_reload(&self) -> bool {
        self.reload
    }
}

type Handler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

/// `error` as one line under or above its action. Ids: `{prefix}-error`, `{prefix}-error-reload`
/// and `{prefix}-error-dismiss`.
pub fn render_action_error(
    prefix: &'static str,
    error: &ActionError,
    on_dismiss: Handler,
    on_reload: Handler,
    cx: &App,
) -> AnyElement {
    let palette = OxideTheme::read(cx).palette;
    h_flex()
        .id(SharedString::from(format!("{prefix}-error")))
        .test_support()
        .w_full()
        .px(space::MD)
        .py(space::XS)
        .gap(space::SM)
        .items_center()
        .child(
            Icon::new(LucideIcon::CircleAlert)
                .size(icon::SM)
                .flex_shrink_0()
                .text_color(palette.error),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(text::XS)
                .text_color(palette.error)
                .child(error.message.clone()),
        )
        .when(error.reload, |row| {
            row.child(
                Button::new(SharedString::from(format!("{prefix}-error-reload")))
                    .outline()
                    .with_size(ButtonRole::Toolbar.size())
                    .label("Reload")
                    .on_click(on_reload),
            )
        })
        .child(
            Button::new(SharedString::from(format!("{prefix}-error-dismiss")))
                .ghost()
                .with_size(ButtonRole::Toolbar.size())
                .icon(IconName::Close)
                .accessibility_label("Dismiss error")
                .tooltip("Dismiss")
                .on_click(on_dismiss),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_transient_github_error_offers_reload() {
        let transient = oxide_core::Error::GithubTransient(
            "GitHub could not be reached. Check your connection, then reload.".into(),
        );
        let lasting = oxide_core::Error::Github("Resource not accessible by integration".into());
        assert!(ActionError::from_core(ErrorPlace::Page, &transient).offers_reload());
        assert!(!ActionError::from_core(ErrorPlace::Footer, &lasting).offers_reload());
        assert!(!ActionError::said(ErrorPlace::Create, "Enter an issue title.").offers_reload());
    }
}
