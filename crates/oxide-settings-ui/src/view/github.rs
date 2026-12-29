//! The GitHub account and the command line tools it needs.

use gpui_kit::component::{Icon, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    ClipboardItem, Context, IntoElement as _, ParentElement as _, SharedString, Styled as _,
    Window, div, rems,
};
use oxide_core::GithubAccountStatus;
use oxide_ui::assets::LucideIcon;
use oxide_ui::bridge::run_core;
use oxide_ui::theme::OxideTheme;

use super::SettingsView;
use super::page::Drawn;
use crate::components::{
    ButtonKind, PillKind, button, code_text, controls, error_text, label, note_text, pill, row,
};

const SIGN_IN_COMMAND: &str = "gh auth login --web --git-protocol https";

/// A command line tool (a plain copy of Core's developer tool).
#[derive(Clone)]
struct Tool {
    id: String,
    name: String,
    installed: bool,
    path: Option<String>,
    can_install: bool,
    documentation: String,
}

#[derive(Default)]
pub(super) struct GithubPage {
    tools: Option<Vec<Tool>>,
    account: Option<GithubAccountStatus>,
    checking: bool,
    /// The tool being installed.
    installing: Option<String>,
    sign_in_copied: bool,
    error: Option<String>,
}

impl GithubPage {
    fn busy(&self) -> bool {
        self.checking || self.installing.is_some()
    }

    fn gh_installed(&self) -> bool {
        self.tools
            .iter()
            .flatten()
            .any(|tool| tool.id == "gh" && tool.installed)
    }

    /// The account's state in a word or two, and in a sentence.
    fn account_text(&self) -> (PillKind, &'static str, String) {
        if self.tools.is_some() && !self.gh_installed() {
            return (
                PillKind::Muted,
                "Setup required",
                "Install Git and the GitHub CLI below to connect your account.".to_string(),
            );
        }
        match &self.account {
            Some(status) if status.authenticated => {
                let host = status.host.as_deref().unwrap_or("github.com");
                (
                    PillKind::Ok,
                    "Connected",
                    match status.username.as_deref() {
                        Some(user) => format!("Signed in as @{user} on {host}."),
                        None => format!("Signed in on {host}."),
                    },
                )
            }
            Some(_) => (
                PillKind::Warn,
                "Not signed in",
                "Run gh auth login in a Terminal to sign in.".to_string(),
            ),
            None => (
                PillKind::Muted,
                "Checking…",
                "Asking the GitHub CLI for your account…".to_string(),
            ),
        }
    }
}

impl SettingsView {
    pub(super) fn load_github(&mut self, cx: &mut Context<Self>) {
        if self.github.checking {
            return;
        }
        self.github.checking = true;
        self.github.error = None;
        cx.notify();
        run_core(
            cx,
            |core| {
                let tools: Vec<Tool> = oxide_core::desktop_tools::developer_tools()
                    .into_iter()
                    .map(|tool| Tool {
                        id: tool.id,
                        name: tool.name,
                        installed: tool.installed,
                        path: tool.path,
                        can_install: tool.can_install,
                        documentation: tool.documentation,
                    })
                    .collect();
                (tools, core.github_account_status())
            },
            |this, (tools, account), cx| {
                this.github.checking = false;
                this.github.tools = Some(tools);
                this.github.account = Some(account);
                cx.notify();
            },
        )
        .detach();
    }

    fn install_tool(&mut self, id: String, cx: &mut Context<Self>) {
        if self.github.installing.is_some() {
            return;
        }
        self.github.installing = Some(id.clone());
        self.github.error = None;
        cx.notify();
        run_core(
            cx,
            move |_| oxide_core::desktop_tools::install_developer_tool(&id),
            |this, installed, cx| {
                this.github.installing = None;
                this.github.checking = false;
                this.load_github(cx);
                this.github.error = installed.err().map(|error| error.to_string());
            },
        )
        .detach();
    }

    fn open_guide(&mut self, url: String, cx: &mut Context<Self>) {
        run_core(
            cx,
            move |core| core.open_link(&url),
            |this, opened, cx| {
                if let Err(error) = opened {
                    this.github.error = Some(error.to_string());
                    cx.notify();
                }
            },
        )
        .detach();
    }

    pub(super) fn draw_github_account(
        &mut self,
        drawn: &mut Vec<Drawn>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let p = OxideTheme::read(cx).palette;
        let (kind, state, sentence) = self.github.account_text();
        let signed_out = self.github.gh_installed()
            && self
                .github
                .account
                .as_ref()
                .is_some_and(|status| !status.authenticated);
        let text = label(
            p,
            h_flex()
                .flex_wrap()
                .gap(rems(0.5))
                .child("GitHub account")
                .child(pill(p, kind, state, None)),
        )
        .child(note_text(p, SharedString::from(sentence)));
        let actions = controls()
            .when(signed_out, |actions| {
                actions.child(button(
                    p,
                    "github-copy-sign-in",
                    if self.github.sign_in_copied {
                        "Copied: run it in a Terminal"
                    } else {
                        "Copy sign-in command"
                    },
                    ButtonKind::Primary,
                    false,
                    Self::click(cx, |this, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(
                            SIGN_IN_COMMAND.to_string(),
                        ));
                        this.github.sign_in_copied = true;
                        cx.notify();
                    }),
                    window,
                    cx,
                ))
            })
            .child(button(
                p,
                "settings-gh-recheck",
                if self.github.checking {
                    "Checking…"
                } else {
                    "Check again"
                },
                ButtonKind::Normal,
                self.github.busy(),
                Self::click(cx, |this, _, cx| this.load_github(cx)),
                window,
                cx,
            ));
        drawn.push(Drawn::Row(row(text, actions)));
    }

    pub(super) fn draw_tools(
        &mut self,
        drawn: &mut Vec<Drawn>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let p = OxideTheme::read(cx).palette;
        let Some(tools) = self.github.tools.clone() else {
            drawn.push(Drawn::Row(
                note_text(p, "Looking for the tools…").into_any_element(),
            ));
            return;
        };
        let guide_needed = tools
            .iter()
            .any(|tool| !tool.installed && !tool.can_install);
        for tool in tools {
            let purpose = if tool.id == "git" {
                "Version control and local repositories."
            } else {
                "Pull requests, issues, and your GitHub account."
            };
            let (id, guide) = (tool.id.clone(), tool.documentation);
            let action = if tool.installed {
                pill(
                    p,
                    PillKind::Ok,
                    "Installed",
                    Some(Icon::new(LucideIcon::CircleCheck)),
                )
            } else if tool.can_install {
                button(
                    p,
                    SharedString::from(format!("install-tool-{id}")),
                    if self.github.installing.as_deref() == Some(id.as_str()) {
                        "Installing…".to_string()
                    } else {
                        format!("Install {}", tool.name)
                    },
                    ButtonKind::Normal,
                    self.github.busy(),
                    Self::click(cx, move |this, _, cx| this.install_tool(id.clone(), cx)),
                    window,
                    cx,
                )
            } else {
                button(
                    p,
                    SharedString::from(format!("guide-tool-{id}")),
                    "Installation guide ↗",
                    ButtonKind::Normal,
                    self.github.installing.is_some(),
                    Self::click(cx, move |this, _, cx| this.open_guide(guide.clone(), cx)),
                    window,
                    cx,
                )
            };
            let path = tool.path.filter(|_| tool.installed);
            drawn.push(Drawn::Row(row(
                label(p, tool.name)
                    .child(note_text(p, purpose))
                    .children(path.map(|path| code_text(p, path).truncate())),
                controls().child(action),
            )));
        }

        let notes = [
            self.github.installing.is_some().then_some(
                "Installing with your system package manager. It may ask for permission and take a few minutes.",
            ),
            guide_needed.then_some(
                "Use the official installer, then choose Check again. If the tool is still missing, restart Oxide.",
            ),
        ];
        for note in notes.into_iter().flatten() {
            drawn.push(Drawn::Between(
                div()
                    .pt(rems(0.5))
                    .child(note_text(p, note))
                    .into_any_element(),
            ));
        }
        if let Some(error) = self.github.error.clone() {
            drawn.push(Drawn::Between(
                div()
                    .pt(rems(0.5))
                    .child(error_text(p, error))
                    .into_any_element(),
            ));
        }
    }
}
