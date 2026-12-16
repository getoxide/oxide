//! The window's side of in-app updates (ADR-0021): the state the UI reads, the timer that checks at
//! launch and every 4 hours, and the check, install and restart triggers. Core does the work.

use std::sync::Arc;
use std::time::Duration;

use gpui_kit::{App, AppContext as _, AsyncApp, Context, Entity, Global, Task};
use oxide_core::diag::SenderExt as _;
use oxide_core::{Core, UpdateState, diag};

use crate::bridge::CoreGlobal;

/// Global handle to the [`UpdateModel`] entity.
#[derive(Clone)]
pub struct UpdatesGlobal {
    pub model: Entity<UpdateModel>,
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

    fn set_state(&mut self, next: UpdateState, cx: &mut Context<Self>) {
        self.state = next;
        cx.notify();
    }
}

/// Configures Core's updates, creates [`UpdatesGlobal`], and starts the 4-hour poll loop.
pub fn init(core: &Arc<Core>, cx: &mut App) {
    core.init_updates(env!("CARGO_PKG_VERSION"));
    let initial_state = core.update_state();
    let checks_enabled = initial_state.channel.checks();

    let model = cx.new(|cx| {
        let poll_task = if checks_enabled {
            Some(cx.spawn(async move |this, cx: &mut AsyncApp| {
                loop {
                    let core = cx.update(|cx| Arc::clone(&CoreGlobal::read(cx).core));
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
                    cx.background_executor()
                        .timer(oxide_core::CHECK_INTERVAL)
                        .await;
                }
            }))
        } else {
            None
        };

        UpdateModel {
            state: initial_state,
            _poll_task: poll_task,
        }
    });

    cx.set_global(UpdatesGlobal { model });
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

fn restart_with(core: &Arc<Core>, cx: &mut App) {
    if !core.request_update_restart() {
        return;
    }
    let core = Arc::clone(core);
    // Defer past the caller's synchronous `Window` / `WorkspaceShell` borrow (e.g. titlebar or
    // settings `on_click`), otherwise `shell.update` fails re-entrantly and silently cancels.
    cx.defer(move |cx| {
        let shell = cx
            .windows()
            .into_iter()
            .find_map(|window| window.downcast::<crate::workspace::shell::WorkspaceShell>());
        let asked = shell.is_some_and(|shell| {
            shell
                .update(cx, |shell, window, cx| shell.request_quit(window, cx))
                .is_ok()
        });
        if !asked {
            core.cancel_update_restart_request();
        }
    });
}
