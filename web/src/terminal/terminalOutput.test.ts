import { describe, expect, it } from "vitest";
import { takeQueuedOutput } from "./terminalOutput";

describe("takeQueuedOutput", () => {
  it("coalesces a burst into one batch while preserving byte order", () => {
    const pending = [new TextEncoder().encode("one"), new TextEncoder().encode(" two"), new TextEncoder().encode(" three")];
    expect(new TextDecoder().decode(takeQueuedOutput(pending))).toBe("one two three");
    expect(pending).toEqual([]);
  });
});
