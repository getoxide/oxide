//! Request ids and the responses still owed on one server's wire.

use std::any::Any;
use std::collections::HashMap;
use std::pin::Pin;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

use oxide_core::LockExt as _;
use serde_json::{Value, json};

#[derive(Default)]
struct ResponseSlot {
    value: Mutex<Option<Result<Value, String>>>,
    waker: Mutex<Option<Waker>>,
}

impl ResponseSlot {
    fn resolve(&self, res: Result<Value, String>) {
        *self.value.lock_recover() = Some(res);
        if let Some(waker) = self.waker.lock_recover().take() {
            waker.wake();
        }
    }
}

/// The requests a server has not answered yet. Whoever reads the server's messages keeps a
/// handle and passes it back to [`super::Client::handle_server_message`].
#[derive(Clone, Default)]
pub struct PendingResponses(Arc<Mutex<HashMap<i64, Arc<ResponseSlot>>>>);

impl PendingResponses {
    pub(super) fn resolve(&self, id: i64, res: Result<Value, String>) {
        if let Some(slot) = self.0.lock_recover().remove(&id) {
            slot.resolve(res);
        }
    }

    pub(super) fn remove(&self, id: i64) -> bool {
        self.0.lock_recover().remove(&id).is_some()
    }

    pub(super) fn fail_all(&self, message: &str) {
        for (_, slot) in self.0.lock_recover().drain() {
            slot.resolve(Err(message.to_string()));
        }
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.0.lock_recover().len()
    }
}

type Parse<T> = Box<dyn FnOnce(Value) -> Result<T, String> + Send>;
type Sender = Arc<dyn Fn(&str) -> Result<(), String> + Send + Sync>;

/// The answer to one request, read as a `T`. It never times out by itself: the caller owns the
/// clock. Dropping an unresolved `Reply` removes its pending slot and sends `$/cancelRequest` so
/// servers like `rust-analyzer` can immediately drop pinned database snapshots.
pub struct Reply<T> {
    id: i64,
    pending: PendingResponses,
    cancel: Option<Sender>,
    slot: Arc<ResponseSlot>,
    parse: Option<Parse<T>>,
    resolved: bool,
}

impl<T> Future for Reply<T> {
    type Output = Result<T, String>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        // Each guard is dropped before the next lock. The second look catches an answer that
        // arrived while the waker was being stored.
        let mut res = self.slot.value.lock_recover().take();
        if res.is_none() {
            *self.slot.waker.lock_recover() = Some(cx.waker().clone());
            res = self.slot.value.lock_recover().take();
        }
        match (res, self.parse.take()) {
            (Some(res), Some(parse)) => {
                self.resolved = true;
                Poll::Ready(res.and_then(parse))
            }
            (_, parse) => {
                self.parse = parse;
                Poll::Pending
            }
        }
    }
}

impl<T> Drop for Reply<T> {
    fn drop(&mut self) {
        if self.resolved {
            return;
        }
        self.pending.remove(self.id);
        if let Some(send) = &self.cancel {
            let encoded = serde_json::to_string(&json!({
                "jsonrpc": "2.0",
                "method": "$/cancelRequest",
                "params": { "id": self.id },
            }));
            if let Ok(msg) = encoded {
                let _sent = send(&msg);
            }
        }
    }
}

/// One running server, as far as the protocol is concerned: where to write its messages and
/// which requests it still owes.
pub struct Connection {
    server_id: u32,
    next_id: AtomicI64,
    pending: PendingResponses,
    send: Sender,
    _keep_alive: Box<dyn Any + Send + Sync>,
}

impl Connection {
    /// `send` writes one JSON-RPC message to the server. `keep_alive` lives as long as the
    /// connection does: the task that reads the server's messages.
    pub fn new(
        server_id: u32,
        pending: PendingResponses,
        send: impl Fn(&str) -> Result<(), String> + Send + Sync + 'static,
        keep_alive: impl Any + Send + Sync,
    ) -> Self {
        Self {
            server_id,
            next_id: AtomicI64::new(1),
            pending,
            send: Arc::new(send),
            _keep_alive: Box::new(keep_alive),
        }
    }

    pub(super) fn server_id(&self) -> u32 {
        self.server_id
    }

    fn send_message(&self, message: &Value) -> Result<(), String> {
        let encoded = serde_json::to_string(message).map_err(|e| e.to_string())?;
        (self.send)(&encoded)
    }

    /// A notification has no answer, and a server that cannot take it has exited: its exit
    /// message reports that.
    pub(super) fn notify(&self, method: &str, params: &Value) {
        let _sent = self.send_message(&json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
        }));
    }

    /// Answers a server-to-client JSON-RPC request.
    pub(super) fn respond(&self, id: &Value, result: &Value) {
        let _sent = self.send_message(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": result,
        }));
    }

    /// Best-effort graceful shutdown sequence before the host terminates the server process.
    pub(super) fn shutdown_and_exit(&self) {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let _shutdown = self.send_message(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "shutdown",
            "params": Value::Null,
        }));
        self.notify("exit", &Value::Null);
    }

    pub(super) fn request<T>(
        &self,
        method: &str,
        params: &Value,
        parse: impl FnOnce(Value) -> Result<T, String> + Send + 'static,
    ) -> Reply<T> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let slot = Arc::new(ResponseSlot::default());
        self.pending.0.lock_recover().insert(id, Arc::clone(&slot));
        let send_failed = if let Err(err) = self.send_message(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        })) {
            self.pending.resolve(id, Err(err));
            true
        } else {
            false
        };
        Reply {
            id,
            pending: self.pending.clone(),
            cancel: (!send_failed).then(|| Arc::clone(&self.send)),
            slot,
            parse: Some(Box::new(parse)),
            resolved: send_failed,
        }
    }
}
