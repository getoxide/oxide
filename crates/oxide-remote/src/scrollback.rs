//! Bounded raw-byte scrollback ring buffer for `oxide-remote` PTY sessions.

use std::collections::VecDeque;

/// Default per-session raw scrollback capacity (512 KiB).
pub const DEFAULT_SCROLLBACK_BYTES: usize = 512 * 1024;

/// Bounded ring buffer storing the most recent raw PTY output bytes.
#[derive(Debug, Clone)]
pub struct ScrollbackBuffer {
    capacity: usize,
    bytes: VecDeque<u8>,
}

impl ScrollbackBuffer {
    /// Creates a new [`ScrollbackBuffer`] holding at most `capacity` bytes.
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity,
            bytes: VecDeque::with_capacity(capacity.min(64 * 1024)),
        }
    }

    /// Appends raw PTY output bytes, evicting the oldest bytes when capacity is exceeded.
    pub fn push(&mut self, chunk: &[u8]) {
        if self.capacity == 0 || chunk.is_empty() {
            return;
        }
        if chunk.len() >= self.capacity {
            self.bytes.clear();
            let tail = &chunk[chunk.len() - self.capacity..];
            self.bytes.extend(tail.iter().copied());
            return;
        }
        let overflow = (self.bytes.len() + chunk.len()).saturating_sub(self.capacity);
        if overflow > 0 {
            self.bytes.drain(..overflow);
        }
        self.bytes.extend(chunk.iter().copied());
    }

    /// Returns a contiguous snapshot of the buffered raw bytes in chronological order.
    pub fn snapshot(&self) -> Vec<u8> {
        self.bytes.iter().copied().collect()
    }

    /// Returns the number of bytes currently buffered.
    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    /// Returns whether the buffer is empty.
    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_buffer_preserves_order_and_evicts_oldest_bytes() {
        let mut buf = ScrollbackBuffer::new(8);
        buf.push(b"abcd");
        buf.push(b"efgh");
        assert_eq!(buf.snapshot(), b"abcdefgh");
        assert_eq!(buf.len(), 8);

        buf.push(b"ij");
        assert_eq!(buf.snapshot(), b"cdefghij");
        assert_eq!(buf.len(), 8);

        buf.push(b"0123456789");
        assert_eq!(buf.snapshot(), b"23456789");
    }
}
