//! Canonical GPUI <-> `oxide-core` bridge: global ownership, background task offloading, and channel streaming.

use std::sync::Arc;
use std::time::Duration;

use crossbeam_channel::{Receiver, TryRecvError};
use gpui_kit::{App, AsyncApp, Context, Global, Task};
use oxide_core::Core;

use crate::storage::UiStorage;

/// Application-wide handle to [`Core`] and [`UiStorage`].
pub struct CoreGlobal {
    pub core: Arc<Core>,
    pub storage: UiStorage,
}

impl Global for CoreGlobal {}

impl CoreGlobal {
    pub fn read(cx: &App) -> &Self {
        cx.global::<Self>()
    }
}

/// Runs a blocking [`Core`] operation on GPUI's background executor and delivers the result to `cx`'s
/// entity on the foreground thread if the entity is still alive.
pub fn run_core<V, T, F, G>(cx: &mut Context<V>, work: F, apply: G) -> Task<()>
where
    V: 'static,
    T: Send + 'static,
    F: FnOnce(Arc<Core>) -> T + Send + 'static,
    G: FnOnce(&mut V, T, &mut Context<V>) + 'static,
{
    let core = Arc::clone(&CoreGlobal::read(cx).core);
    cx.spawn(async move |this, cx: &mut AsyncApp| {
        let result = cx
            .background_executor()
            .spawn(async move { work(core) })
            .await;
        let _updated = this.update(cx, |view, cx| {
            apply(view, result, cx);
        });
    })
}

/// Drains a synchronous `crossbeam_channel::Receiver<T>` in batches without blocking the GPUI
/// foreground thread, stopping cleanly when the channel disconnects or the owning entity drops.
pub fn bridge_channel<V, T, F>(rx: Receiver<T>, cx: &mut Context<V>, mut on_batch: F) -> Task<()>
where
    V: 'static,
    T: Send + 'static,
    F: FnMut(&mut V, Vec<T>, &mut Context<V>) + 'static,
{
    cx.spawn(async move |this, cx: &mut AsyncApp| {
        loop {
            let (batch, disconnected) = cx
                .background_executor()
                .spawn({
                    let rx = rx.clone();
                    async move {
                        let mut batch = Vec::new();
                        match rx.recv_timeout(Duration::from_millis(16)) {
                            Ok(first) => {
                                batch.push(first);
                                while batch.len() < 256 {
                                    match rx.try_recv() {
                                        Ok(item) => batch.push(item),
                                        Err(TryRecvError::Empty) => break,
                                        Err(TryRecvError::Disconnected) => return (batch, true),
                                    }
                                }
                                (batch, false)
                            }
                            Err(crossbeam_channel::RecvTimeoutError::Timeout) => (batch, false),
                            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => (batch, true),
                        }
                    }
                })
                .await;

            if !batch.is_empty()
                && this
                    .update(cx, |view, cx| {
                        on_batch(view, batch, cx);
                    })
                    .is_err()
            {
                break;
            }
            if disconnected {
                break;
            }
        }
    })
}
