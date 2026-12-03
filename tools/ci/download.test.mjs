import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, test } from "node:test";
import { downloadVerified, verifySha256 } from "./download.mjs";

describe("downloadVerified & verifySha256", () => {
  test("verifySha256 accepts matching bytes and rejects tampered bytes with label and checksum", () => {
    const bytes = Buffer.from("hello-oxide");
    const sha256 = createHash("sha256").update(bytes).digest("hex");
    assert.equal(verifySha256(bytes, sha256, "nsis-3.11.zip"), sha256);
    assert.throws(
      () => verifySha256(Buffer.from("tampered"), sha256, "nsis-3.11.zip"),
      /nsis-3\.11\.zip.*checksum/i,
    );
  });

  test("downloadVerified fetches, verifies SHA-256, writes destination, and names GitHub on failure", async () => {
    const payload = Buffer.from("pinned-tool-archive");
    const sha256 = createHash("sha256").update(payload).digest("hex");
    const server = createServer((req, res) => {
      if (req.url === "/ok") {
        res.writeHead(200);
        res.end(payload);
      } else {
        res.writeHead(502);
        res.end("bad gateway");
      }
    });
    await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
    const { port } = server.address();
    const dir = mkdtempSync(join(tmpdir(), "oxide-download-test-"));

    try {
      const dest = join(dir, "nested", "tool.zip");
      await downloadVerified(`http://127.0.0.1:${port}/ok`, sha256, dest, "nsis-3.11.zip");
      assert.deepEqual(readFileSync(dest), payload);

      await assert.rejects(
        () => downloadVerified(`http://127.0.0.1:${port}/fail`, sha256, dest, "nsis-3.11.zip"),
        /Failed to download nsis-3\.11\.zip from GitHub \(http:\/\/127\.0\.0\.1:\d+\/fail\): HTTP 502/,
      );
    } finally {
      server.close();
      rmSync(dir, { recursive: true, force: true });
    }
  });
});
