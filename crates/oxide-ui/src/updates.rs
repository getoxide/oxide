//! The window's side of in-app updates (ADR-0021): the state the UI reads, the timer that checks at
//! launch and then hourly, and the check, install and restart triggers. Core does the work.

use std::sync::Arc;
use std::time::Duration;

use gpui_kit::{App, AppContext as _, AsyncApp, Context, Entity, Global, Task};
use oxide_core::diag::SenderExt as _;
use oxide_core::{Core, UpdateState, diag};

use crate::bridge::CoreGlobal;

/// How often the poll loop asks Core whether a check is due. Timers stand still while the computer
/// sleeps, so the loop waits briefly and Core compares wall-clock times: a check that fell due
/// during sleep runs within a minute of waking.
const DUE_POLL_INTERVAL: Duration = Duration::from_secs(60);

/// How a restart to update asks the app to quit, given at start-up by whoever owns the windows.
/// Returns false when nothing could be asked, so the restart is dropped.
pub type RestartHook = fn(&mut App) -> bool;

/// Global handle to the [`UpdateModel`] entity.
#[derive(Clone)]
pub struct UpdatesGlobal {
    pub model: Entity<UpdateModel>,
    restart: RestartHook,
}

impl Global for UpdatesGlobal {}

impl UpdatesGlobal {
    pub fn read(cx: &App) -> &Self {
        cx.global::<Self>()
    }
}

/// Reactive update state owned by one entity per application.
pub struct UpdateModel {
    state: UpdateState,
    _poll_task: Option<Task<()>>,
}

impl UpdateModel {
    pub fn state(&self) -> &UpdateState {
        &self.state
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn set_state_for_test(&mut self, next: UpdateState, cx: &mut Context<Self>) {
        self.state = next;
        cx.notify();
    }

    fn set_state(&mut self, next: UpdateState, cx: &mut Context<Self>) {
        self.state = next;
        cx.notify();
    }
}

/// Configures Core's updates, creates [`UpdatesGlobal`], and starts the loop that runs each
/// check when Core says it is due.
pub(crate) fn init(core: &Arc<Core>, restart: RestartHook, cx: &mut App) {
    core.init_updates(env!("CARGO_PKG_VERSION"));
    let initial_state = core.update_state();
    let checks_enabled = initial_state.channel.checks();

    let model = cx.new(|cx| {
        let poll_task = checks_enabled.then(|| poll_checks(cx));
        UpdateModel {
            state: initial_state,
            _poll_task: poll_task,
        }
    });

    cx.set_global(UpdatesGlobal { model, restart });
}

/// Runs each periodic check once Core says it is due, for as long as the model lives.
fn poll_checks(cx: &mut Context<UpdateModel>) -> Task<()> {
    cx.spawn(async move |this, cx: &mut AsyncApp| {
        loop {
            let core = cx.update(|cx| Arc::clone(&CoreGlobal::read(cx).core));
            if core.update_check_due() {
                let next_state = cx
                    .background_executor()
                    .spawn(async move { core.check_for_updates() })
                    .await;
                if this
                    .update(cx, |model: &mut UpdateModel, cx| {
                        model.set_state(next_state, cx)
                    })
                    .is_err()
                {
                    break;
                }
            }
            cx.background_executor().timer(DUE_POLL_INTERVAL).await;
        }
    })
}

/// Triggers an on-demand update check from Settings.
pub fn check_now(cx: &mut App) {
    let global = UpdatesGlobal::read(cx).clone();
    let core = Arc::clone(&CoreGlobal::read(cx).core);
    let Ok(begin_state) = core.begin_update_check() else {
        return;
    };
    global
        .model
        .update(cx, |model, cx| model.set_state(begin_state, cx));
    global.model.clone().update(cx, |_, cx| {
        cx.spawn(async move |this, cx: &mut AsyncApp| {
            let next_state = cx
                .background_executor()
                .spawn(async move { core.check_for_updates() })
                .await;
            diag::best_effort(
                "update model after check",
                this.update(cx, |model, cx| model.set_state(next_state, cx)),
            );
        })
        .detach();
    });
}

/// Downloads, verifies, and installs (or stages on Windows) the available update.
pub fn install_now(cx: &mut App) {
    let global = UpdatesGlobal::read(cx).clone();
    let core = Arc::clone(&CoreGlobal::read(cx).core);
    let Ok((_, begin_state)) = core.begin_update_install() else {
        return;
    };
    global
        .model
        .update(cx, |model, cx| model.set_state(begin_state, cx));

    let core_after_install = Arc::clone(&core);

    global.model.clone().update(cx, |_, cx| {
        cx.spawn(async move |this, cx: &mut AsyncApp| {
            let (tx, rx) = crossbeam_channel::unbounded::<UpdateState>();
            let bg = cx.background_executor().spawn(async move {
                core.install_update(|state| {
                    tx.tell(state);
                })
            });

            let progress_task = cx.spawn(async move |cx: &mut AsyncApp| {
                loop {
                    let mut latest = None;
                    while let Ok(state) = rx.try_recv() {
                        latest = Some(state);
                    }
                    if let Some(state) = latest
                        && this
                            .update(cx, |model: &mut UpdateModel, cx| {
                                model.set_state(state, cx);
                            })
                            .is_err()
                    {
                        break;
                    }
                    cx.background_executor()
                        .timer(Duration::from_millis(50))
                        .await;
                }
            });

            let finished = bg.await;
            drop(progress_task);
            global.model.update(cx, |model: &mut UpdateModel, cx| {
                model.set_state(finished, cx)
            });
            // The update is in: restart by itself, asking first only when quitting would lose
            // unsaved files or running programs.
            cx.update(|cx| restart_with(&core_after_install, cx));
        })
        .detach();
    });
}

/// "Restart to apply": quits through the usual quit flow (which asks about unsaved files and
/// running programs) and reopens Oxide once it is gone.
pub fn restart_to_apply(cx: &mut App) {
    let core = Arc::clone(&CoreGlobal::read(cx).core);
    restart_with(&core, cx);
}

/// The post-install restart callback, public so integration tests exercise the same path.
pub fn restart_with(core: &Arc<Core>, cx: &mut App) {
    if !core.request_update_restart() {
        return;
    }
    show_core_state(cx);
    let restart = UpdatesGlobal::read(cx).restart;
    // Defer past the caller's synchronous `Window` / shell borrow (e.g. titlebar or settings
    // `on_click`), otherwise the hook's window update fails re-entrantly and silently cancels.
    cx.defer(move |cx| {
        if !restart(cx) {
            cancel_restart(cx);
        }
    });
}

/// The quit that was meant to restart Oxide will not happen: a later quit is a plain quit, and the
/// window offers "Restart to update" so the user can restart when it suits them.
pub fn cancel_restart(cx: &mut App) {
    CoreGlobal::read(cx).core.cancel_update_restart_request();
    show_core_state(cx);
}

/// Copies Core's update state to the model the window draws from.
fn show_core_state(cx: &mut App) {
    let state = CoreGlobal::read(cx).core.update_state();
    let model = UpdatesGlobal::read(cx).model.clone();
    model.update(cx, |model, cx| model.set_state(state, cx));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::UiStorage;

    /// The sleep bug: one long timer stands still while the computer sleeps. The loop has to ask
    /// again every minute, and Core's wall-clock answer decides.
    #[gpui_kit::test]
    fn an_overdue_check_runs_within_a_minute_and_an_early_one_does_not(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let temp = tempfile::tempdir().unwrap();
        let core = Arc::new(Core::open(temp.path()).unwrap());
        cx.update(|cx| crate::init(&core, UiStorage::in_memory(), |_| false, cx));
        // Nothing listens on this port any more, so a check that runs is recorded as failed.
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .and_then(|listener| listener.local_addr())
            .unwrap()
            .port();
        let feed = format!("http://127.0.0.1:{port}/latest.json");
        let last_check_succeeded = || core.update_state().last_check.unwrap().succeeded;

        core.set_last_update_check_for_test(&feed, Duration::ZERO);
        let model = cx.update(|cx| UpdatesGlobal::read(cx).model.clone());
        model.update(cx, |model, cx| model._poll_task = Some(poll_checks(cx)));
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_secs(60));
        cx.run_until_parked();
        assert!(last_check_succeeded(), "checked again too early");

        core.set_last_update_check_for_test(&feed, Duration::from_secs(3_600));
        cx.executor().advance_clock(Duration::from_secs(60));
        cx.run_until_parked();
        assert!(!last_check_succeeded(), "the overdue check did not run");
        model.read_with(cx, |model, _| {
            assert_eq!(model.state().last_check, core.update_state().last_check);
        });
    }
}
