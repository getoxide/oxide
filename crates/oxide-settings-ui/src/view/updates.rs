//! The Updates group: the version, the last check, and each step of an update.

use gpui_kit::component::progress::Progress;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    ClipboardItem, Context, IntoElement as _, ParentElement as _, SharedString, Styled as _,
    Window, div, rems,
};
use oxide_core::{InstallChannel, InstallLocation, UpdateOperation, UpdateState};
use oxide_ui::theme::OxideTheme;
use oxide_ui::updates::{self, UpdatesGlobal};

use super::SettingsView;
use super::page::Drawn;
use crate::components::{
    ButtonKind, button, code_text, controls, error_text, label, note_text, row,
};

/// The command that updates a Package install (deb via APT, rpm via DNF); `None` for in-app updates.
pub fn package_manager_command(channel: InstallChannel) -> Option<&'static str> {
    match channel {
        InstallChannel::Apt => Some("sudo apt update && sudo apt upgrade"),
        InstallChannel::Dnf => Some("sudo dnf upgrade"),
        InstallChannel::InApp | InstallChannel::Development => None,
    }
}

/// Seconds since the Unix epoch as `2026-12-01 19:26 UTC`; Oxide has no local-time source yet.
fn format_utc(seconds: i64) -> String {
    let days = seconds.div_euclid(86_400);
    let rest = seconds.rem_euclid(86_400);
    // Civil date from the day count (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02} UTC",
        rest / 3_600,
        rest % 3_600 / 60
    )
}

/// What the last check found.
fn check_text(state: &UpdateState) -> String {
    if state.channel == InstallChannel::Development {
        return "This is a development build: it does not check for updates.".to_string();
    }
    if state.checking {
        return "Checking…".to_string();
    }
    match (state.last_check, &state.available) {
        (None, _) => "Not checked yet".to_string(),
        (Some(check), _) if !check.succeeded => format!(
            "Last check failed on {}. Oxide could not reach the update server.",
            format_utc(check.at)
        ),
        (Some(check), Some(available)) => format!(
            "Version {} is available. Checked {}.",
            available.version,
            format_utc(check.at)
        ),
        (Some(check), None) => format!("Up to date. Checked {}.", format_utc(check.at)),
    }
}

/// How much of the update is downloaded, from 0 to 100, when its size is known.
fn downloaded_percent(operation: &UpdateOperation) -> Option<f32> {
    match *operation {
        UpdateOperation::Downloading {
            downloaded,
            total: Some(total),
        } if total > 0 => Some((downloaded as f64 / total as f64 * 100.0) as f32),
        _ => None,
    }
}

fn operation_text(state: &UpdateState) -> Option<String> {
    let operation = &state.operation;
    Some(match operation {
        UpdateOperation::Idle => return None,
        UpdateOperation::Downloading { .. } => match downloaded_percent(operation) {
            Some(percent) => format!("Downloading update ({percent:.0}%)…"),
            None => "Downloading update…".to_string(),
        },
        UpdateOperation::Installing => "Installing update…".to_string(),
        UpdateOperation::Installed { .. } if state.restarting => {
            "Update installed. Restarting Oxide…".to_string()
        }
        UpdateOperation::Installed { staged: true } => {
            "Update staged. Restart Oxide to apply.".to_string()
        }
        UpdateOperation::Installed { staged: false } => {
            "Update installed. Restart Oxide to apply.".to_string()
        }
    })
}

impl SettingsView {
    pub(super) fn draw_updates(
        &mut self,
        drawn: &mut Vec<Drawn>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let p = OxideTheme::read(cx).palette;
        let state = UpdatesGlobal::read(cx).model.read(cx).state().clone();
        let development = state.channel == InstallChannel::Development;
        let idle = matches!(state.operation, UpdateOperation::Idle);
        let version = if state.current_version.is_empty() {
            env!("CARGO_PKG_VERSION")
        } else {
            &state.current_version
        };
        let last_success = match (state.last_check, state.last_checked_at) {
            (Some(check), Some(at)) if !development && !check.succeeded => {
                Some(format!("Last successful check: {}.", format_utc(at)))
            }
            _ => None,
        };
        let check = (!development).then(|| {
            button(
                p,
                "updates-check-now",
                if state.checking {
                    "Checking…"
                } else {
                    "Check for updates"
                },
                ButtonKind::Normal,
                state.checking || !idle || !state.channel.checks(),
                Self::click(cx, |_, _, cx| updates::check_now(cx)),
                window,
                cx,
            )
        });
        drawn.push(Drawn::Row(row(
            label(p, format!("Oxide {version}"))
                .child(note_text(p, SharedString::from(check_text(&state))))
                .children(
                    (!development).then(|| note_text(p, "Oxide checks at launch and every hour.")),
                )
                .children(last_success.map(|text| note_text(p, SharedString::from(text)))),
            controls().children(check),
        )));
        if development || state.available.is_none() {
            return;
        }

        let must_move = state.install_location == InstallLocation::MoveToApplications;
        let installed = matches!(state.operation, UpdateOperation::Installed { .. });
        let can_install = state.channel == InstallChannel::InApp && !must_move && idle;
        let copied = self.copied_update_command;
        let command = package_manager_command(state.channel).map(|command| {
            h_flex()
                .flex_wrap()
                .gap(rems(0.5))
                .child(code_text(p, command).text_color(p.text))
                .child(button(
                    p,
                    "updates-copy-cmd",
                    if copied { "Copied" } else { "Copy" },
                    ButtonKind::Normal,
                    false,
                    Self::click(cx, move |this, _, cx| this.copy_update_command(command, cx)),
                    window,
                    cx,
                ))
        });
        let step = if can_install {
            Some(button(
                p,
                "updates-install-now",
                "Install update",
                ButtonKind::Primary,
                false,
                Box::new(|_, _, cx| updates::install_now(cx)),
                window,
                cx,
            ))
        } else if installed && !state.restarting {
            Some(button(
                p,
                "updates-restart-now",
                "Restart to apply",
                ButtonKind::Primary,
                false,
                Box::new(|_, _, cx| updates::restart_to_apply(cx)),
                window,
                cx,
            ))
        } else {
            None
        };
        drawn.push(Drawn::Row(
            v_flex()
                .w_full()
                .gap(rems(0.625))
                .children(operation_text(&state).map(|text| note_text(p, SharedString::from(text))))
                .children(
                    downloaded_percent(&state.operation)
                        .map(|percent| Progress::new("updates-download-progress").value(percent)),
                )
                .when(must_move, |steps| {
                    steps.child(
                        note_text(
                            p,
                            "Move Oxide.app to Applications to enable in-app updates.",
                        )
                        .text_color(p.warning),
                    )
                })
                .children(
                    state
                        .error
                        .map(|error| error_text(p, format!("Update failed: {error}"))),
                )
                .children(command)
                .children(step.map(|step| div().child(h_flex().child(step))))
                .into_any_element(),
        ));
    }

    fn copy_update_command(&mut self, command: &'static str, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(command.to_string()));
        self.copied_update_command = true;
        cx.notify();
        self._copy_reset_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(1500))
                .await;
            // Settings may be gone by now.
            let _updated = this.update(cx, |this, cx| {
                this.copied_update_command = false;
                cx.notify();
            });
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_package_manager_commands_by_channel() {
        assert_eq!(
            package_manager_command(InstallChannel::Apt),
            Some("sudo apt update && sudo apt upgrade")
        );
        assert_eq!(
            package_manager_command(InstallChannel::Dnf),
            Some("sudo dnf upgrade")
        );
        assert_eq!(package_manager_command(InstallChannel::InApp), None);
        assert_eq!(package_manager_command(InstallChannel::Development), None);
    }

    #[test]
    fn formats_unix_seconds_as_utc() {
        assert_eq!(format_utc(0), "1970-01-01 00:00 UTC");
        assert_eq!(format_utc(1_764_620_803), "2025-12-01 20:26 UTC");
        assert_eq!(format_utc(1_709_251_199), "2024-02-29 23:59 UTC");
    }
}
