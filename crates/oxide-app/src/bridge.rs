//! Canonical GPUI <-> `oxide-core` bridge: global ownership, background task offloading, and channel streaming.

use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context as TaskContext, Poll, Waker};
use std::time::Duration;

use crossbeam_channel::{Receiver, RecvTimeoutError, TryRecvError};
use gpui_kit::{App, AsyncApp, Context, Global, Task};
use oxide_core::{Core, LockExt as _, diag};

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

struct BatchQueueState<T> {
    items: VecDeque<T>,
    closed: bool,
    cancelled: bool,
    waker: Option<Waker>,
}

struct CancelOnDrop<T> {
    state: Arc<Mutex<BatchQueueState<T>>>,
}

impl<T> Drop for CancelOnDrop<T> {
    fn drop(&mut self) {
        let mut guard = self.state.lock_recover();
        guard.cancelled = true;
        guard.waker.take();
    }
}

struct NextBatchFuture<T> {
    state: Arc<Mutex<BatchQueueState<T>>>,
}

impl<T> Future for NextBatchFuture<T> {
    type Output = (Vec<T>, bool);

    fn poll(self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<Self::Output> {
        let mut guard = self.state.lock_recover();
        if !guard.items.is_empty() {
            let batch: Vec<T> = guard.items.drain(..).collect();
            let closed = guard.closed;
            return Poll::Ready((batch, closed));
        }
        if guard.closed || guard.cancelled {
            return Poll::Ready((Vec::new(), true));
        }
        guard.waker = Some(cx.waker().clone());
        Poll::Pending
    }
}

fn spawn_bridge_reader<T: Send + 'static>(
    rx: Receiver<T>,
    state: Arc<Mutex<BatchQueueState<T>>>,
) -> std::io::Result<std::thread::JoinHandle<()>> {
    std::thread::Builder::new()
        .name("oxide-bridge".to_string())
        .spawn(move || {
            loop {
                match rx.recv_timeout(Duration::from_millis(250)) {
                    Ok(first) => {
                        let mut local = Vec::with_capacity(32);
                        local.push(first);
                        let mut disconnected = false;
                        while local.len() < 256 {
                            match rx.try_recv() {
                                Ok(item) => local.push(item),
                                Err(TryRecvError::Empty) => break,
                                Err(TryRecvError::Disconnected) => {
                                    disconnected = true;
                                    break;
                                }
                            }
                        }
                        let waker = {
                            let mut guard = state.lock_recover();
                            if guard.cancelled {
                                break;
                            }
                            guard.items.extend(local);
                            if disconnected {
                                guard.closed = true;
                            }
                            guard.waker.take()
                        };
                        if let Some(waker) = waker {
                            waker.wake();
                        }
                        if disconnected {
                            break;
                        }
                    }
                    Err(RecvTimeoutError::Timeout) => {
                        if state.lock_recover().cancelled {
                            break;
                        }
                    }
                    Err(RecvTimeoutError::Disconnected) => {
                        let waker = {
                            let mut guard = state.lock_recover();
                            guard.closed = true;
                            guard.waker.take()
                        };
                        if let Some(waker) = waker {
                            waker.wake();
                        }
                        break;
                    }
                }
            }
        })
}

/// Drains a synchronous `crossbeam_channel::Receiver<T>` in event-driven batches with zero
/// idle wakeups and no background-executor starvation, stopping when disconnected or dropped.
pub fn bridge_channel<V, T, F>(rx: Receiver<T>, cx: &mut Context<V>, on_batch: F) -> Task<()>
where
    V: 'static,
    T: Send + 'static,
    F: FnMut(&mut V, Vec<T>, &mut Context<V>) + 'static,
{
    bridge_channel_until_end(rx, cx, on_batch, |_, _| {})
}

/// [`bridge_channel`], then `on_end` once the sender side is gone and every item was delivered.
/// Not called when the task is dropped first.
pub fn bridge_channel_until_end<V, T, F, E>(
    rx: Receiver<T>,
    cx: &mut Context<V>,
    on_batch: F,
    on_end: E,
) -> Task<()>
where
    V: 'static,
    T: Send + 'static,
    F: FnMut(&mut V, Vec<T>, &mut Context<V>) + 'static,
    E: FnOnce(&mut V, &mut Context<V>) + 'static,
{
    let state = Arc::new(Mutex::new(BatchQueueState {
        items: VecDeque::new(),
        closed: false,
        cancelled: false,
        waker: None,
    }));
    let reader_state = Arc::clone(&state);
    diag::best_effort("spawn bridge reader", spawn_bridge_reader(rx, reader_state));
    deliver_batches(state, cx, on_batch, on_end)
}

/// The view side of a bridge: hands each batch the reader queued to the view, then calls
/// `on_end` once the reader found the channel ended.
fn deliver_batches<V, T, F, E>(
    state: Arc<Mutex<BatchQueueState<T>>>,
    cx: &mut Context<V>,
    mut on_batch: F,
    on_end: E,
) -> Task<()>
where
    V: 'static,
    T: Send + 'static,
    F: FnMut(&mut V, Vec<T>, &mut Context<V>) + 'static,
    E: FnOnce(&mut V, &mut Context<V>) + 'static,
{
    cx.spawn(async move |this, cx: &mut AsyncApp| {
        let _cancel = CancelOnDrop {
            state: Arc::clone(&state),
        };
        loop {
            let (batch, disconnected) = NextBatchFuture {
                state: Arc::clone(&state),
            }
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
                let _ended = this.update(cx, |view, cx| on_end(view, cx));
                break;
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    use gpui_kit::AppContext as _;

    #[derive(Default)]
    struct Probe {
        batches: Vec<Vec<u32>>,
        ends: u32,
    }

    #[gpui_kit::test]
    async fn an_ended_channel_delivers_what_is_left_then_its_end_once(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let state = Arc::new(Mutex::new(BatchQueueState {
            items: VecDeque::from([1, 2]),
            closed: true,
            cancelled: false,
            waker: None,
        }));
        let probe = cx.new(|_| Probe::default());
        probe.update(cx, |_, cx| {
            deliver_batches(
                state,
                cx,
                |probe: &mut Probe, batch, _| probe.batches.push(batch),
                |probe, _| probe.ends += 1,
            )
            .detach();
        });
        cx.run_until_parked();
        probe.read_with(cx, |probe, _| {
            assert_eq!(probe.batches, vec![vec![1, 2]]);
            assert_eq!(probe.ends, 1);
        });
    }

    #[test]
    fn bridge_reader_delivers_batches_and_stops_on_disconnect_or_cancel() {
        let (tx, rx) = crossbeam_channel::unbounded::<u32>();
        let state = Arc::new(Mutex::new(BatchQueueState {
            items: VecDeque::new(),
            closed: false,
            cancelled: false,
            waker: None,
        }));
        let handle = spawn_bridge_reader(rx, Arc::clone(&state)).expect("spawn bridge reader");

        tx.send(1).expect("send 1");
        tx.send(2).expect("send 2");
        drop(tx);

        handle
            .join()
            .expect("bridge reader should exit on disconnect");
        let guard = state.lock_recover();
        assert!(guard.closed);
        let collected: Vec<u32> = guard.items.iter().copied().collect();
        assert_eq!(collected, vec![1, 2]);
    }

    #[test]
    fn bridge_reader_exits_when_cancelled() {
        let (_tx, rx) = crossbeam_channel::unbounded::<u32>();
        let state = Arc::new(Mutex::new(BatchQueueState {
            items: VecDeque::new(),
            closed: false,
            cancelled: false,
            waker: None,
        }));
        let handle = spawn_bridge_reader(rx, Arc::clone(&state)).expect("spawn bridge reader");
        state.lock_recover().cancelled = true;
        handle.join().expect("bridge reader should exit on cancel");
    }
}
