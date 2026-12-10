//! What a Surface shows when the GitHub CLI cannot be used yet: a title, one sentence, and an
//! action that opens a Terminal with the fix typed but not run.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, ClickEvent, IntoElement, ParentElement as _, SharedString, Styled as _,
    Window, div,
};
use oxide_core::GithubAvailability;

use crate::theme::OxideTheme;
use crate::theme::scale::{ButtonRole, space, text};

/// The command that signs the GitHub CLI in.
pub const SIGN_IN_COMMAND: &str = "gh auth login";

/// How to get the GitHub CLI working, for a Surface that needs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GhSetup {
    pub title: &'static str,
    pub sentence: &'static str,
    pub action_label: &'static str,
    /// Typed in a new Terminal, never run: the user reads it and presses Enter.
    pub command: &'static str,
}

/// What to show for `availability`; `None` when the GitHub CLI is ready.
pub fn gh_setup(availability: GithubAvailability) -> Option<GhSetup> {
    match availability {
        GithubAvailability::Ready => None,
        GithubAvailability::LoggedOut => Some(GhSetup {
            title: "Sign in to GitHub",
            sentence: "The GitHub CLI is installed but not signed in to a GitHub account.",
            action_label: "Sign in in a terminal",
            command: SIGN_IN_COMMAND,
        }),
        GithubAvailability::Missing => Some(GhSetup {
            title: "Install the GitHub CLI",
            sentence: "Issues and pull requests come from the GitHub CLI, which is not installed.",
            action_label: "Install in a terminal",
            command: install_command(),
        }),
    }
}

/// The command that installs the GitHub CLI with the OS's usual package manager. Linux has no
/// single one, so there it is a comment pointing to the guide: harmless if run.
fn install_command() -> &'static str {
    if cfg!(windows) {
        "winget install --id GitHub.cli"
    } else if cfg!(target_os = "macos") {
        "brew install gh"
    } else {
        "# Install the GitHub CLI for your distribution: https://cli.github.com"
    }
}

type Handler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

/// The Surface body for `setup`. Button ids are `{prefix}-gh-fix` and `{prefix}-gh-recheck`.
pub fn render_gh_setup(
    prefix: &'static str,
    setup: &GhSetup,
    checking: bool,
    on_fix: Handler,
    on_recheck: Handler,
    cx: &App,
) -> AnyElement {
    let palette = OxideTheme::read(cx).palette;
    v_flex()
        .size_full()
        .p(space::LG)
        .gap(space::SM)
        .child(
            div()
                .text_size(text::MD)
                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                .text_color(palette.text_bright)
                .child(setup.title),
        )
        .child(
            div()
                .text_size(text::SM)
                .text_color(palette.text_muted)
                .child(setup.sentence),
        )
        .child(
            div()
                .text_size(text::XS)
                .font_family(cx.theme().mono_font_family.clone())
                .text_color(palette.text_muted)
                .child(setup.command),
        )
        .child(
            h_flex()
                .gap(space::SM)
                .pt(space::XS)
                .child(
                    Button::new(SharedString::from(format!("{prefix}-gh-fix")))
                        .outline()
                        .with_size(ButtonRole::Command.size())
                        .label(setup.action_label)
                        .on_click(on_fix),
                )
                .child(
                    Button::new(SharedString::from(format!("{prefix}-gh-recheck")))
                        .ghost()
                        .with_size(ButtonRole::Command.size())
                        .disabled(checking)
                        .label(if checking {
                            "Checking…"
                        } else {
                            "Check again"
                        })
                        .on_click(on_recheck),
                ),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_signed_out_cli_offers_to_type_the_sign_in_command() {
        let setup = gh_setup(GithubAvailability::LoggedOut).expect("setup");
        assert_eq!(setup.command, "gh auth login");
        assert_eq!(setup.sentence.matches(". ").count(), 0, "one sentence");
    }

    #[test]
    fn a_missing_cli_offers_an_install_step_and_a_ready_one_nothing() {
        let setup = gh_setup(GithubAvailability::Missing).expect("setup");
        let command = setup.command.to_lowercase();
        assert!(
            command.contains("gh") || command.contains("github"),
            "names the GitHub CLI on every OS: {command}"
        );
        assert_eq!(gh_setup(GithubAvailability::Ready), None);
    }
}
