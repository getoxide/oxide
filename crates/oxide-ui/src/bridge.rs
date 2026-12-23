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

/// Runs a blocking [`Core`] operation on GPUI's background executor and delivers the result to
/// `cx`'s entity on the foreground window thread if the entity and window are still alive.
pub fn run_core_in<V, T, F, G>(
    window: &mut gpui_kit::Window,
    cx: &mut Context<V>,
    work: F,
    apply: G,
) -> Task<()>
where
    V: 'static,
    T: Send + 'static,
    F: FnOnce(Arc<Core>) -> T + Send + 'static,
    G: FnOnce(&mut V, T, &mut gpui_kit::Window, &mut Context<V>) + 'static,
{
    let core = Arc::clone(&CoreGlobal::read(cx).core);
    cx.spawn_in(window, async move |this, cx| {
        let result = cx
            .background_executor()
            .spawn(async move { work(core) })
            .await;
        let _updated = this.update_in(cx, |view, window, cx| {
            apply(view, result, window, cx);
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
    mut on_batch: F,
    on_end: E,
) -> Task<()>
where
    V: 'static,
    T: Send + 'static,
    F: FnMut(&mut V, Vec<T>, &mut Context<V>) + 'static,
    E: FnOnce(&mut V, &mut Context<V>) + 'static,
{
    let main_thread = std::thread::current().id();
    cx.spawn(async move |this, cx: &mut AsyncApp| {
        let bg_thread = cx
            .background_executor()
            .spawn(async { std::thread::current().id() })
            .await;
        if bg_thread == main_thread {
            // Running under GPUI's single-threaded TestScheduler: poll on the test thread so no
            // external OS thread wakes a TestScheduler waker.
            loop {
                let mut batch = Vec::new();
                let mut disconnected = false;
                while batch.len() < 256 {
                    match rx.try_recv() {
                        Ok(item) => batch.push(item),
                        Err(TryRecvError::Empty) => break,
                        Err(TryRecvError::Disconnected) => {
                            disconnected = true;
                            break;
                        }
                    }
                }
                if !batch.is_empty()
                    && this
                        .update(cx, |view, cx| on_batch(view, batch, cx))
                        .is_err()
                {
                    break;
                }
                if disconnected {
                    let _ended = this.update(cx, |view, cx| on_end(view, cx));
                    break;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(10))
                    .await;
            }
            return;
        }

        let state = Arc::new(Mutex::new(BatchQueueState {
            items: VecDeque::new(),
            closed: false,
            cancelled: false,
            waker: None,
        }));
        let reader_state = Arc::clone(&state);
        diag::best_effort("spawn bridge reader", spawn_bridge_reader(rx, reader_state));
        run_deliver_batches(state, this, cx, on_batch, on_end).await;
    })
}

#[cfg(test)]
fn deliver_batches<V, T, F, E>(
    state: Arc<Mutex<BatchQueueState<T>>>,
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
    cx.spawn(async move |this, cx: &mut AsyncApp| {
        run_deliver_batches(state, this, cx, on_batch, on_end).await;
    })
}

async fn run_deliver_batches<V, T, F, E>(
    state: Arc<Mutex<BatchQueueState<T>>>,
    this: gpui_kit::WeakEntity<V>,
    cx: &mut AsyncApp,
    mut on_batch: F,
    on_end: E,
) where
    V: 'static,
    T: Send + 'static,
    F: FnMut(&mut V, Vec<T>, &mut Context<V>) + 'static,
    E: FnOnce(&mut V, &mut Context<V>) + 'static,
{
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
}

const BYTE_BRIDGE_SLAB_BYTES: usize = 64 * 1024;
const BYTE_BRIDGE_MAX_TURN_BYTES: usize = 256 * 1024;
const BYTE_BRIDGE_MAX_QUEUED_BYTES: usize = 4 * 1024 * 1024;

struct ByteQueueState {
    chunks: VecDeque<Vec<u8>>,
    queued_bytes: usize,
    closed: bool,
    cancelled: bool,
    waker: Option<Waker>,
}

struct ByteQueue {
    state: Mutex<ByteQueueState>,
}

struct ByteCancelOnDrop {
    queue: Arc<ByteQueue>,
}

impl Drop for ByteCancelOnDrop {
    fn drop(&mut self) {
        let mut guard = self.queue.state.lock_recover();
        guard.cancelled = true;
        guard.waker.take();
    }
}

struct NextByteBatchFuture {
    queue: Arc<ByteQueue>,
}

impl Future for NextByteBatchFuture {
    type Output = (Vec<u8>, bool, bool);

    fn poll(self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<Self::Output> {
        let mut guard = self.queue.state.lock_recover();
        if !guard.chunks.is_empty() {
            let mut out = Vec::new();
            while let Some(front) = guard.chunks.front() {
                if !out.is_empty() && out.len() + front.len() > BYTE_BRIDGE_MAX_TURN_BYTES {
                    break;
                }
                let chunk = guard.chunks.pop_front().unwrap_or_default();
                guard.queued_bytes = guard.queued_bytes.saturating_sub(chunk.len());
                if out.is_empty() {
                    out = chunk;
                } else {
                    out.extend_from_slice(&chunk);
                }
                if out.len() >= BYTE_BRIDGE_MAX_TURN_BYTES {
                    break;
                }
            }
            let has_more = !guard.chunks.is_empty();
            let closed_and_empty = !has_more && guard.closed;
            return Poll::Ready((out, has_more, closed_and_empty));
        }
        if guard.closed || guard.cancelled {
            return Poll::Ready((Vec::new(), false, true));
        }
        guard.waker = Some(cx.waker().clone());
        Poll::Pending
    }
}

fn spawn_byte_bridge_reader(
    rx: Receiver<Vec<u8>>,
    queue: Arc<ByteQueue>,
) -> std::io::Result<std::thread::JoinHandle<()>> {
    std::thread::Builder::new()
        .name("oxide-byte-bridge".to_string())
        .spawn(move || {
            loop {
                match rx.recv_timeout(Duration::from_millis(250)) {
                    Ok(first) => {
                        let mut slab = if first.len() >= BYTE_BRIDGE_SLAB_BYTES {
                            first
                        } else {
                            let mut buf = Vec::with_capacity(BYTE_BRIDGE_SLAB_BYTES);
                            buf.extend_from_slice(&first);
                            buf
                        };
                        let mut disconnected = false;
                        while slab.len() < BYTE_BRIDGE_SLAB_BYTES {
                            match rx.try_recv() {
                                Ok(item) => slab.extend_from_slice(&item),
                                Err(TryRecvError::Empty) => break,
                                Err(TryRecvError::Disconnected) => {
                                    disconnected = true;
                                    break;
                                }
                            }
                        }

                        let waker = {
                            let mut guard = queue.state.lock_recover();
                            if guard.cancelled {
                                break;
                            }
                            // Evict the oldest unrendered slabs rather than blocking the reader
                            // thread, so `oxide-core`'s bounded view channel never fills and drops
                            // the active terminal view.
                            while !guard.chunks.is_empty()
                                && guard.queued_bytes.saturating_add(slab.len())
                                    > BYTE_BRIDGE_MAX_QUEUED_BYTES
                            {
                                if let Some(dropped) = guard.chunks.pop_front() {
                                    guard.queued_bytes =
                                        guard.queued_bytes.saturating_sub(dropped.len());
                                }
                            }
                            guard.queued_bytes += slab.len();
                            guard.chunks.push_back(slab);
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
                        if queue.state.lock_recover().cancelled {
                            break;
                        }
                    }
                    Err(RecvTimeoutError::Disconnected) => {
                        let waker = {
                            let mut guard = queue.state.lock_recover();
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

/// Streams raw byte chunks from a `crossbeam_channel::Receiver<Vec<u8>>` with 64 KiB slab
/// coalescing, a 4 MiB ring buffer that evicts stale unrendered slabs under flood, and a 256 KiB
/// per-turn UI budget that yields briefly to the OS event loop between turns.
pub fn bridge_byte_channel_until_end<V, F, E>(
    rx: Receiver<Vec<u8>>,
    cx: &mut Context<V>,
    mut on_chunk: F,
    on_end: E,
) -> Task<()>
where
    V: 'static,
    F: FnMut(&mut V, &[u8], &mut Context<V>) + 'static,
    E: FnOnce(&mut V, &mut Context<V>) + 'static,
{
    let main_thread = std::thread::current().id();
    cx.spawn(async move |this, cx: &mut AsyncApp| {
        let bg_thread = cx
            .background_executor()
            .spawn(async { std::thread::current().id() })
            .await;
        if bg_thread == main_thread {
            // Running under GPUI's single-threaded TestScheduler: poll on the test thread so no
            // external OS thread wakes a TestScheduler waker.
            loop {
                let mut batch = Vec::new();
                let mut disconnected = false;
                while batch.len() < BYTE_BRIDGE_MAX_TURN_BYTES {
                    match rx.try_recv() {
                        Ok(item) => batch.extend_from_slice(&item),
                        Err(TryRecvError::Empty) => break,
                        Err(TryRecvError::Disconnected) => {
                            disconnected = true;
                            break;
                        }
                    }
                }
                if !batch.is_empty()
                    && this
                        .update(cx, |view, cx| on_chunk(view, &batch, cx))
                        .is_err()
                {
                    break;
                }
                if disconnected {
                    let _ended = this.update(cx, |view, cx| on_end(view, cx));
                    break;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(10))
                    .await;
            }
            return;
        }

        let queue = Arc::new(ByteQueue {
            state: Mutex::new(ByteQueueState {
                chunks: VecDeque::new(),
                queued_bytes: 0,
                closed: false,
                cancelled: false,
                waker: None,
            }),
        });
        diag::best_effort(
            "spawn byte bridge reader",
            spawn_byte_bridge_reader(rx, Arc::clone(&queue)),
        );
        run_deliver_byte_batches(queue, this, cx, on_chunk, on_end).await;
    })
}

/// Delivers chunks that are already queued, as [`bridge_byte_channel`] would once its reader thread
/// had pushed them all and closed: what a test needs to time the UI turns without that thread.
#[cfg(any(test, feature = "test-support"))]
pub fn deliver_queued_bytes<V, F, E>(
    chunks: VecDeque<Vec<u8>>,
    cx: &mut Context<V>,
    on_chunk: F,
    on_end: E,
) -> Task<()>
where
    V: 'static,
    F: FnMut(&mut V, &[u8], &mut Context<V>) + 'static,
    E: FnOnce(&mut V, &mut Context<V>) + 'static,
{
    let queue = Arc::new(ByteQueue {
        state: Mutex::new(ByteQueueState {
            queued_bytes: chunks.iter().map(Vec::len).sum(),
            chunks,
            closed: true,
            cancelled: false,
            waker: None,
        }),
    });
    deliver_byte_batches(queue, cx, on_chunk, on_end)
}

#[cfg(any(test, feature = "test-support"))]
fn deliver_byte_batches<V, F, E>(
    queue: Arc<ByteQueue>,
    cx: &mut Context<V>,
    on_chunk: F,
    on_end: E,
) -> Task<()>
where
    V: 'static,
    F: FnMut(&mut V, &[u8], &mut Context<V>) + 'static,
    E: FnOnce(&mut V, &mut Context<V>) + 'static,
{
    cx.spawn(async move |this, cx: &mut AsyncApp| {
        run_deliver_byte_batches(queue, this, cx, on_chunk, on_end).await;
    })
}

async fn run_deliver_byte_batches<V, F, E>(
    queue: Arc<ByteQueue>,
    this: gpui_kit::WeakEntity<V>,
    cx: &mut AsyncApp,
    mut on_chunk: F,
    on_end: E,
) where
    V: 'static,
    F: FnMut(&mut V, &[u8], &mut Context<V>) + 'static,
    E: FnOnce(&mut V, &mut Context<V>) + 'static,
{
    let _cancel = ByteCancelOnDrop {
        queue: Arc::clone(&queue),
    };
    loop {
        let (chunk, has_more, closed_and_empty) = NextByteBatchFuture {
            queue: Arc::clone(&queue),
        }
        .await;

        if !chunk.is_empty()
            && this
                .update(cx, |view, cx| {
                    on_chunk(view, &chunk, cx);
                })
                .is_err()
        {
            break;
        }
        if closed_and_empty {
            let _ended = this.update(cx, |view, cx| on_end(view, cx));
            break;
        }
        if has_more {
            // Yield briefly to the OS runloop so keyboard interrupts (e.g. Ctrl+C) and frame
            // draws are never starved by an infinite output flood like `yes`.
            cx.background_executor()
                .timer(Duration::from_millis(2))
                .await;
        }
    }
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

    #[test]
    fn byte_bridge_reader_coalesces_slabs_and_stops_on_disconnect() {
        let (tx, rx) = crossbeam_channel::unbounded::<Vec<u8>>();
        let queue = Arc::new(ByteQueue {
            state: Mutex::new(ByteQueueState {
                chunks: VecDeque::new(),
                queued_bytes: 0,
                closed: false,
                cancelled: false,
                waker: None,
            }),
        });
        let payload_chunk = vec![b'x'; 16 * 1024];
        for _ in 0..64 {
            tx.send(payload_chunk.clone()).expect("send");
        }
        drop(tx);

        // Spawn after queuing so the reader sees all chunks without racing the producer thread.
        let handle =
            spawn_byte_bridge_reader(rx, Arc::clone(&queue)).expect("spawn byte bridge reader");
        handle.join().expect("byte bridge reader should exit");

        let guard = queue.state.lock_recover();
        assert!(guard.closed);
        assert_eq!(guard.queued_bytes, 64 * 16 * 1024);
        assert!(guard.chunks.len() <= 16);
    }

    #[gpui_kit::test]
    async fn byte_bridge_bounds_each_turn_and_delivers_all_bytes_in_order(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        #[derive(Default)]
        struct ByteProbe {
            received: Vec<u8>,
            max_turn: usize,
            turns: usize,
            ended: u32,
        }

        let chunks: VecDeque<Vec<u8>> = (0..16).map(|_| vec![b'x'; 64 * 1024]).collect();
        let queue = Arc::new(ByteQueue {
            state: Mutex::new(ByteQueueState {
                chunks,
                queued_bytes: 16 * 64 * 1024,
                closed: true,
                cancelled: false,
                waker: None,
            }),
        });

        let probe = cx.new(|_| ByteProbe::default());
        probe.update(cx, |_, cx| {
            deliver_byte_batches(
                queue,
                cx,
                |probe: &mut ByteProbe, chunk, _| {
                    probe.turns += 1;
                    probe.max_turn = probe.max_turn.max(chunk.len());
                    probe.received.extend_from_slice(chunk);
                },
                |probe, _| probe.ended += 1,
            )
            .detach();
        });
        cx.run_until_parked();
        for _ in 0..8 {
            if probe.read_with(cx, |probe, _| probe.ended > 0) {
                break;
            }
            cx.executor().advance_clock(Duration::from_millis(2));
            cx.run_until_parked();
        }
        probe.read_with(cx, |probe, _| {
            assert_eq!(probe.received.len(), 16 * 64 * 1024);
            assert!(probe.max_turn <= BYTE_BRIDGE_MAX_TURN_BYTES);
            assert_eq!(probe.turns, 4);
            assert_eq!(probe.ended, 1);
        });
    }

    #[test]
    fn byte_bridge_evicts_oldest_slabs_instead_of_blocking_under_flood() {
        let (tx, rx) = crossbeam_channel::unbounded::<Vec<u8>>();
        let queue = Arc::new(ByteQueue {
            state: Mutex::new(ByteQueueState {
                chunks: VecDeque::new(),
                queued_bytes: 0,
                closed: false,
                cancelled: false,
                waker: None,
            }),
        });

        // Push 6 MiB of 64 KiB chunks (exceeds BYTE_BRIDGE_MAX_QUEUED_BYTES = 4 MiB), ending with
        // a distinct tail marker.
        for _ in 0..96 {
            tx.send(vec![b'a'; 64 * 1024]).expect("send flood");
        }
        tx.send(b"TAIL_MARKER".to_vec()).expect("send tail");
        drop(tx);

        let handle =
            spawn_byte_bridge_reader(rx, Arc::clone(&queue)).expect("spawn byte bridge reader");
        handle.join().expect("reader should exit without blocking");

        let guard = queue.state.lock_recover();
        assert!(guard.closed);
        assert!(guard.queued_bytes <= BYTE_BRIDGE_MAX_QUEUED_BYTES);
        let tail = guard.chunks.back().expect("tail chunk present");
        assert!(tail.ends_with(b"TAIL_MARKER"));
    }
}
