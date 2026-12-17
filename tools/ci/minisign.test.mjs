import assert from "node:assert/strict";
import { describe, test } from "node:test";
import { generateMinisignKeypair, signUpdaterPackage } from "./minisign.mjs";
import { checkUpdaterSignature } from "./policy.mjs";

describe("minisign Node signer", () => {
  test("signs a payload with a password-protected key and verifies with checkUpdaterSignature", () => {
    const { publicKey, secretKey } = generateMinisignKeypair({ password: "test-password" });
    const data = Buffer.from("oxide updater package fixture\n");
    const signature = signUpdaterPackage({
      secretKey,
      password: "test-password",
      data,
      fileName: "Oxide-x64.exe",
      version: "1.0.2",
      timestamp: 1733184000,
    });

    const verified = checkUpdaterSignature({ pubkey: publicKey, signature, data, name: "Oxide-x64.exe" });
    assert.equal(verified.ok, true, verified.message);

    const decoded = Buffer.from(signature, "base64").toString("utf8");
    const lines = decoded.split("\n");
    assert.equal(Buffer.from(lines[1], "base64").subarray(0, 2).toString("latin1"), "ED");
    assert.equal(lines[2], "trusted comment: timestamp:1733184000\tfile:Oxide-x64.exe\tversion:1.0.2");
  });

  test("rejects a wrong password when decrypting the secret key", () => {
    const { secretKey } = generateMinisignKeypair({ password: "correct-password" });
    assert.throws(
      () =>
        signUpdaterPackage({
          secretKey,
          password: "wrong-password",
          data: Buffer.from("data"),
          fileName: "Oxide.app.tar.gz",
          version: "1.0.2",
        }),
      /password/i,
    );
  });

  test("supports unencrypted minisign secret keys", () => {
    const { publicKey, secretKey } = generateMinisignKeypair();
    const data = Buffer.from("unencrypted key fixture");
    const signature = signUpdaterPackage({
      secretKey,
      data,
      fileName: "Oxide-x64.AppImage",
      version: "1.0.3-rc.1",
      timestamp: 1733184123,
    });
    const verified = checkUpdaterSignature({ pubkey: publicKey, signature, data, name: "Oxide-x64.AppImage" });
    assert.equal(verified.ok, true, verified.message);
  });

  test("verifies the same Node-signed fixture tested by Rust updates/signature.rs", () => {
    const pubkeyLine = "RWSxY/hFKYH0F5yEfouUAePjneTeEbluK/j5xBnlYSFpF2SWF4zHISlG";
    const pubkey = Buffer.from(`untrusted comment: minisign public key\n${pubkeyLine}\n`, "utf8").toString("base64");
    const signature = "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIG94aWRlIHNlY3JldCBrZXkKUlVTeFkvaEZLWUgwRnc0cHFoN2o2ZjYvZXJxWjlBN3lrTUNqU2RLYTAvcTd1a2hmNjhzZ1lkUU1UUVd6SHp6dGVrSGNvUGhtL3ZBbXBPN0o1RzcwVW9HTSs1NU0xKzJjOUE4PQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDoxNzMzMTg0MDAwCWZpbGU6T3hpZGUteDY0LmV4ZQl2ZXJzaW9uOjEuMC4yCjFKb1dSRktwVXZCWmJMdmVTZHAzVWJKVXlBUm9rbkRTbzdJNVZyN3lZRXdDT0FRQlkrbnBidVUyMHJkRTZhdmRqVFNXcjY1c3JwRXE3K2VhY001VUFBPT0K";
    const data = Buffer.from("oxide updater roundtrip payload\n");
    const verified = checkUpdaterSignature({ pubkey, signature, data, name: "Oxide-x64.exe" });
    assert.equal(verified.ok, true, verified.message);
  });
});
