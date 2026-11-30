/**
 * Joins every queued PTY chunk, in order, into one batch and empties the queue. A frame takes the
 * whole queue: a Command block keeps only the tail of its output, so a larger batch costs a
 * decode, never more xterm work, and leaving bytes behind would let a fast program outrun the
 * frames and grow the queue without bound.
 */
export function takeQueuedOutput(pending: Uint8Array[]): Uint8Array {
  let size = 0;
  for (const chunk of pending) size += chunk.length;
  const batch = new Uint8Array(size);
  let offset = 0;
  for (const chunk of pending) {
    batch.set(chunk, offset);
    offset += chunk.length;
  }
  pending.length = 0;
  return batch;
}
