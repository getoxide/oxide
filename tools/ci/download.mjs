// Shared SHA-256 verification and timeout-bounded download helpers for pinned CI tools.
import { createHash } from "node:crypto";
import { mkdirSync, writeFileSync } from "node:fs";
import { dirname } from "node:path";

/** Verifies downloaded bytes against a committed lowercase SHA-256 hex digest. */
export function verifySha256(buffer, expectedSha256, label) {
  const actual = createHash("sha256").update(buffer).digest("hex");
  if (actual !== expectedSha256.toLowerCase()) {
    throw new Error(`${label} SHA-256 checksum mismatch: expected ${expectedSha256}, got ${actual}.`);
  }
  return actual;
}

/** Downloads a pinned tool archive from GitHub with a 60s timeout and verifies its SHA-256. */
export async function downloadVerified(url, expectedSha256, destPath, label, { timeoutMs = 60_000, service = "GitHub" } = {}) {
  let response;
  try {
    response = await fetch(url, { signal: AbortSignal.timeout(timeoutMs) });
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    throw new Error(`Failed to download ${label} from ${service} (${url}): ${message}`);
  }
  if (!response.ok) {
    throw new Error(`Failed to download ${label} from ${service} (${url}): HTTP ${response.status}`);
  }
  const buffer = Buffer.from(await response.arrayBuffer());
  verifySha256(buffer, expectedSha256, label);
  mkdirSync(dirname(destPath), { recursive: true });
  writeFileSync(destPath, buffer);
}
