//! Links in the output: opening them, the hint a plain click shows, and reading the running
//! command for pull requests.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::component::button::Button;
use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    Anchor, AnyElement, App, AsyncApp, Context, Entity, FontWeight, InteractiveElement as _,
    IntoElement, MouseButton, ParentElement as _, Styled as _, TestSupportExt as _, Window,
    anchored, deferred, div, point, px,
};
use oxide_core::diag;

use super::OpenLocalFileCallback;
use super::TerminalSessionView;
use crate::grid_element::TerminalLinkTarget;
use oxide_ui::bridge::CoreGlobal;

/// How long output settles before the screen is read for links, so a redraw or a link split
/// across two reads is read whole.
pub(super) const LINK_SCAN_DELAY: Duration = Duration::from_millis(150);

#[derive(Clone, Debug)]
pub(super) struct TerminalLinkHint {
    pub(super) target: TerminalLinkTarget,
    pub(super) display: String,
    pub(super) resolved_path: Option<PathBuf>,
    pub(super) position: gpui_kit::Point<gpui_kit::Pixels>,
}

/// What a path token is read against: the session kind and the directory relative tokens resolve
/// in. A verdict about a token only holds for the base it was reached from.
#[derive(Clone, Debug, PartialEq, Eq)]
struct PathBase {
    ssh: bool,
    shell_cwd: Option<String>,
    cwd: String,
}

/// Whether each path token in the output names a path that exists. The grid asks about the token
/// under the pointer on every frame and every mouse move, so the disk is read for a token once.
#[derive(Default)]
pub(super) struct PathVerdicts {
    base: Option<PathBase>,
    verdicts: HashMap<String, bool>,
}

pub(super) type PathVerdictCache = Rc<RefCell<PathVerdicts>>;

fn strip_windows_verbatim_prefix(raw: &str) -> std::borrow::Cow<'_, str> {
    if !cfg!(windows) {
        return std::borrow::Cow::Borrowed(raw);
    }
    if let Some(unc) = raw
        .strip_prefix(r"\\?\UNC\")
        .or_else(|| raw.strip_prefix("//?/UNC/"))
    {
        return std::borrow::Cow::Owned(format!(r"\\{unc}"));
    }
    if let Some(local) = raw
        .strip_prefix(r"\\?\")
        .or_else(|| raw.strip_prefix("//?/"))
    {
        return std::borrow::Cow::Borrowed(local);
    }
    std::borrow::Cow::Borrowed(raw)
}

impl TerminalSessionView {
    pub fn set_on_open_file(&mut self, cb: OpenLocalFileCallback) {
        self.on_open_file = Some(cb);
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn on_open_file_for_test(&self) -> Option<OpenLocalFileCallback> {
        self.on_open_file.clone()
    }

    pub(super) fn schedule_link_scan(&mut self, cx: &mut Context<Self>) {
        if !self.model.running || self.model.ssh_session.is_some() || self._link_scan_task.is_some()
        {
            return;
        }
        self._link_scan_task = Some(cx.spawn(async move |this, cx: &mut AsyncApp| {
            cx.background_executor().timer(LINK_SCAN_DELAY).await;
            let _updated = this.update(cx, |this, cx| {
                this._link_scan_task = None;
                this.model.scan_links();
                this.apply_effects(cx);
            });
        }));
    }

    pub(super) fn resolve_local_path_candidate(&self, raw: &str) -> Option<PathBuf> {
        resolve_local_path(&self.path_base(), raw)
    }

    /// The check the grid runs on a path token before it becomes a link, so the pointer only turns
    /// into a hand over a path that exists. Verdicts are remembered for the directory they were
    /// reached in, so a token is read off the disk once and not again on every frame.
    pub(super) fn local_path_check(&self) -> impl Fn(&str) -> bool + 'static {
        let base = self.path_base();
        let cache = Rc::clone(&self.path_verdicts);
        move |raw: &str| {
            let mut verdicts = cache.borrow_mut();
            // A moved directory or a dropped SSH session invalidates every verdict before it.
            if verdicts.base.as_ref() != Some(&base) {
                verdicts.base = Some(base.clone());
                verdicts.verdicts.clear();
            }
            *verdicts
                .verdicts
                .entry(raw.to_owned())
                .or_insert_with(|| resolve_local_path(&base, raw).is_some())
        }
    }

    fn path_base(&self) -> PathBase {
        PathBase {
            ssh: self.model.ssh_session.is_some(),
            shell_cwd: self.model.shell_cwd.clone(),
            cwd: self.model.cwd.clone(),
        }
    }
}

/// Resolves a path token printed in the output to a path that exists: relative tokens against the
/// shell's directory (or the Terminal's), `~` against the home directory. An SSH session has no
/// local path to resolve, because the token names a file on the remote host.
fn resolve_local_path(base: &PathBase, raw: &str) -> Option<PathBuf> {
    if base.ssh {
        return None;
    }
    let raw = strip_windows_verbatim_prefix(raw);
    let expanded = if raw == "~" || raw.starts_with("~/") {
        let home = std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(PathBuf::from)?;
        if raw == "~" {
            home
        } else {
            home.join(&raw[2..])
        }
    } else {
        let p = std::path::Path::new(raw.as_ref());
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            std::path::Path::new(base.shell_cwd.as_deref().unwrap_or(&base.cwd)).join(p)
        }
    };
    dunce::canonicalize(&expanded).ok()
}

impl TerminalSessionView {
    pub(super) fn handle_link_hint(
        &mut self,
        target: TerminalLinkTarget,
        position: gpui_kit::Point<gpui_kit::Pixels>,
        cx: &mut Context<Self>,
    ) {
        let (display, resolved_path) = match &target {
            TerminalLinkTarget::Url(url) => (url.clone(), None),
            TerminalLinkTarget::File(raw) => {
                let Some(path) = self.resolve_local_path_candidate(raw) else {
                    return;
                };
                (path.display().to_string(), Some(path))
            }
        };
        self.link_hint = Some(TerminalLinkHint {
            target,
            display,
            resolved_path,
            position,
        });
        cx.notify();
    }

    pub(super) fn take_link_hint_for_open(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Option<(TerminalLinkHint, Option<OpenLocalFileCallback>)> {
        let hint = self.link_hint.take()?;
        let on_open_file = self.on_open_file.clone();
        cx.notify();
        Some((hint, on_open_file))
    }

    pub(super) fn open_link_hint_action(view: &Entity<Self>, window: &mut Window, cx: &mut App) {
        let taken = view.update(cx, |this, cx| this.take_link_hint_for_open(cx));
        let Some((hint, on_open_file)) = taken else {
            return;
        };
        match hint.target {
            TerminalLinkTarget::Url(url) => {
                diag::best_effort(
                    "open terminal link",
                    CoreGlobal::read(cx).core.open_terminal_link(&url),
                );
            }
            TerminalLinkTarget::File(_) => {
                if let (Some(cb), Some(path)) = (on_open_file, hint.resolved_path) {
                    cb(path, window, cx);
                }
            }
        }
    }

    pub(super) fn render_link_hint_popover(
        &self,
        hint: TerminalLinkHint,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        const MAX_WIDTH: f32 = 340.0;
        const MARGIN: f32 = 12.0;
        const OFFSET_Y: f32 = 14.0;

        let viewport = window.viewport_size();
        let x = f32::from(hint.position.x)
            .clamp(MARGIN, (f32::from(viewport.width) - MARGIN).max(MARGIN));
        let click_y = f32::from(hint.position.y);
        let place_above = click_y > 90.0;
        let anchor = if place_above {
            Anchor::BottomLeft
        } else {
            Anchor::TopLeft
        };
        let y = if place_above {
            click_y - OFFSET_Y
        } else {
            click_y + OFFSET_Y
        };
        let modifier_label = if cfg!(target_os = "macos") {
            "⌘"
        } else {
            "Ctrl"
        };

        deferred(
            anchored()
                .position(point(px(x), px(y)))
                .anchor(anchor)
                .snap_to_window_with_margin(px(MARGIN))
                .child(
                    v_flex()
                        .id(("terminal-link-hint-popover", self.model.tab_id))
                        .test_support()
                        .occlude()
                        .min_w(px(210.))
                        .max_w(px(MAX_WIDTH))
                        .px(px(10.))
                        .py(px(8.))
                        .gap(px(6.))
                        .bg(cx.theme().popover)
                        .border_1()
                        .border_color(cx.theme().border)
                        .rounded(cx.theme().radius_lg)
                        .shadow_lg()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                            cx.stop_propagation();
                        })
                        .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                            if this.link_hint.take().is_some() {
                                cx.notify();
                            }
                        }))
                        .child(
                            h_flex()
                                .items_center()
                                .gap(px(6.))
                                .min_w_0()
                                .child(
                                    Icon::new(IconName::ExternalLink)
                                        .size(px(12.))
                                        .text_color(cx.theme().muted_foreground),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_xs()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(cx.theme().popover_foreground)
                                        .child(hint.display),
                                ),
                        )
                        .child(
                            h_flex()
                                .items_center()
                                .justify_between()
                                .gap(px(12.))
                                .child(
                                    h_flex()
                                        .items_center()
                                        .gap(px(4.))
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground)
                                        .child(Kbd::label(modifier_label))
                                        .child("Click to open"),
                                )
                                .child({
                                    let view_open = cx.entity();
                                    Button::new(("terminal-link-hint-open", self.model.tab_id))
                                        .outline()
                                        .xsmall()
                                        .h(px(20.))
                                        .px(px(8.))
                                        .label("Open")
                                        .on_click(move |_, window, cx| {
                                            Self::open_link_hint_action(&view_open, window, cx);
                                        })
                                }),
                        ),
                ),
        )
        .into_any_element()
    }
}
