//! The order of what is typed into a shell.

use std::collections::VecDeque;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use oxide_core::LockExt as _;

type Write = Box<dyn Fn(&[u8]) + Send + Sync>;

/// Preserves strict FIFO keystroke order when dispatching PTY writes to the background executor:
/// only one drain runs at a time.
pub struct PtyWriteQueue {
    write: Write,
    pending: Mutex<VecDeque<Vec<u8>>>,
    draining: AtomicBool,
}

impl PtyWriteQueue {
    pub fn new(write: impl Fn(&[u8]) + Send + Sync + 'static) -> Self {
        Self {
            write: Box::new(write),
            pending: Mutex::new(VecDeque::new()),
            draining: AtomicBool::new(false),
        }
    }

    /// Queues `bytes`. `true` means no drain is running: the caller runs [`Self::drain`] off the
    /// UI thread.
    #[must_use]
    pub fn enqueue(&self, bytes: Vec<u8>) -> bool {
        if bytes.is_empty() {
            return false;
        }
        self.pending.lock_recover().push_back(bytes);
        !self.draining.swap(true, Ordering::AcqRel)
    }

    /// Writes what is queued, including what arrives while it writes.
    pub fn drain(&self) {
        loop {
            let next = self.pending.lock_recover().pop_front();
            if let Some(chunk) = next {
                (self.write)(&chunk);
                continue;
            }
            self.draining.store(false, Ordering::Release);
            if self.pending.lock_recover().is_empty() || self.draining.swap(true, Ordering::AcqRel)
            {
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use oxide_core::LockExt as _;

    use super::PtyWriteQueue;

    fn recording() -> (Arc<PtyWriteQueue>, Arc<Mutex<Vec<String>>>) {
        let written = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&written);
        let queue = PtyWriteQueue::new(move |bytes| {
            sink.lock_recover()
                .push(String::from_utf8_lossy(bytes).into_owned());
        });
        (Arc::new(queue), written)
    }

    #[test]
    fn keystrokes_are_written_in_order_by_one_drain() {
        let (queue, written) = recording();

        assert!(queue.enqueue(b"l".to_vec()), "the first starts a drain");
        assert!(!queue.enqueue(b"s".to_vec()), "that drain takes the next");
        assert!(!queue.enqueue(Vec::new()));
        queue.drain();

        assert_eq!(*written.lock_recover(), ["l", "s"]);
        assert!(
            queue.enqueue(b"\r".to_vec()),
            "a finished drain is started anew"
        );
    }
}
