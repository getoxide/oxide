// Pure-Node minisign key generation, secret-key decryption, and prehashed Ed25519 signing.
import { createHash, createPrivateKey, generateKeyPairSync, randomBytes, scryptSync, sign } from "node:crypto";

const MASK64 = 0xffffffffffffffffn;
const BLAKE2B_IV = [
  0x6a09e667f3bcc908n, 0xbb67ae8584caa73bn, 0x3c6ef372fe94f82bn, 0xa54ff53a5f1d36f1n,
  0x510e527fade682d1n, 0x9b05688c2b3e6c1fn, 0x1f83d9abfb41bd6bn, 0x5be0cd19137e2179n,
];
const BLAKE2B_SIGMA = [
  [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15],
  [14, 10, 4, 8, 9, 15, 13, 6, 1, 12, 0, 2, 11, 7, 5, 3],
  [11, 8, 12, 0, 5, 2, 15, 13, 10, 14, 3, 6, 7, 1, 9, 4],
  [7, 9, 3, 1, 13, 12, 11, 14, 2, 6, 5, 10, 4, 0, 15, 8],
  [9, 0, 5, 7, 2, 4, 10, 15, 14, 1, 11, 12, 6, 8, 3, 13],
  [2, 12, 6, 10, 0, 11, 8, 3, 4, 13, 7, 5, 15, 14, 1, 9],
  [12, 5, 1, 15, 14, 13, 4, 10, 0, 7, 6, 3, 9, 2, 8, 11],
  [13, 11, 7, 14, 12, 1, 3, 9, 5, 0, 15, 4, 8, 6, 2, 10],
  [6, 15, 14, 9, 11, 3, 0, 8, 12, 2, 13, 7, 1, 4, 10, 5],
  [10, 2, 8, 4, 7, 6, 1, 5, 15, 11, 9, 14, 3, 12, 13, 0],
  [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15],
  [14, 10, 4, 8, 9, 15, 13, 6, 1, 12, 0, 2, 11, 7, 5, 3],
];

const rotr64 = (x, n) => ((x >> BigInt(n)) | (x << BigInt(64 - n))) & MASK64;

/** Unkeyed BLAKE2b-256 (RFC 7693) used by minisign for secret-key checksums. */
export function blake2b256(input) {
  const data = Buffer.isBuffer(input) ? input : Buffer.from(input);
  const h = [...BLAKE2B_IV];
  h[0] ^= 0x01010020n; // fanout=1, depth=1, digest_length=32

  const compress = (block, t, last) => {
    const m = new Array(16);
    for (let i = 0; i < 16; i += 1) m[i] = block.readBigUInt64LE(i * 8);
    const v = [...h, ...BLAKE2B_IV];
    v[12] ^= t & MASK64;
    v[13] ^= (t >> 64n) & MASK64;
    if (last) v[14] ^= MASK64;

    const mix = (a, b, c, d, x, y) => {
      v[a] = (v[a] + v[b] + x) & MASK64;
      v[d] = rotr64(v[d] ^ v[a], 32);
      v[c] = (v[c] + v[d]) & MASK64;
      v[b] = rotr64(v[b] ^ v[c], 24);
      v[a] = (v[a] + v[b] + y) & MASK64;
      v[d] = rotr64(v[d] ^ v[a], 16);
      v[c] = (v[c] + v[d]) & MASK64;
      v[b] = rotr64(v[b] ^ v[c], 63);
    };

    for (let round = 0; round < 12; round += 1) {
      const s = BLAKE2B_SIGMA[round];
      mix(0, 4, 8, 12, m[s[0]], m[s[1]]);
      mix(1, 5, 9, 13, m[s[2]], m[s[3]]);
      mix(2, 6, 10, 14, m[s[4]], m[s[5]]);
      mix(3, 7, 11, 15, m[s[6]], m[s[7]]);
      mix(0, 5, 10, 15, m[s[8]], m[s[9]]);
      mix(1, 6, 11, 12, m[s[10]], m[s[11]]);
      mix(2, 7, 8, 13, m[s[12]], m[s[13]]);
      mix(3, 4, 9, 14, m[s[14]], m[s[15]]);
    }
    for (let i = 0; i < 8; i += 1) h[i] ^= v[i] ^ v[i + 8];
  };

  let offset = 0;
  while (data.length - offset > 128) {
    compress(data.subarray(offset, offset + 128), BigInt(offset + 128), false);
    offset += 128;
  }
  const tail = Buffer.alloc(128);
  data.subarray(offset).copy(tail);
  compress(tail, BigInt(data.length), true);

  const out = Buffer.alloc(32);
  for (let i = 0; i < 4; i += 1) out.writeBigUInt64LE(h[i], i * 8);
  return out;
}

/** Maps libsodium scrypt (opslimit, memlimit) to Node scrypt (N, r, p) parameters. */
function scryptParams(opslimit, memlimit) {
  const r = 8n;
  let nLog2 = 1n;
  let p;
  if (opslimit < memlimit / 32n) {
    p = 1n;
    const maxN = opslimit / (r * 4n);
    while (nLog2 < 63n && (1n << nLog2) <= maxN / 2n) nLog2 += 1n;
  } else {
    const maxN = memlimit / (r * 128n);
    while (nLog2 < 63n && (1n << nLog2) <= maxN / 2n) nLog2 += 1n;
    const maxRp = (opslimit / 4n) / (1n << nLog2);
    p = (maxRp > 0x3fffffffn ? 0x3fffffffn : maxRp) / r;
  }
  if (nLog2 < 1n || p < 1n) throw new Error("Unsupported minisign scrypt parameters.");
  return { N: Number(1n << nLog2), r: Number(r), p: Number(p) };
}

/** Generates a base64-wrapped minisign keypair (password-protected when `password` is given). */
export function generateMinisignKeypair({ password } = {}) {
  const { privateKey } = generateKeyPairSync("ed25519");
  const jwk = privateKey.export({ format: "jwk" });
  const seed = Buffer.from(jwk.d, "base64url");
  const pub = Buffer.from(jwk.x, "base64url");
  const keyId = randomBytes(8);
  const keyIdHex = Buffer.from(keyId).reverse().toString("hex").toUpperCase();

  const pubRaw = Buffer.concat([Buffer.from("Ed", "latin1"), keyId, pub]);
  const publicKey = Buffer.from(
    `untrusted comment: minisign public key: ${keyIdHex}\n${pubRaw.toString("base64")}\n`,
    "utf8",
  ).toString("base64");

  const secretKey64 = Buffer.concat([seed, pub]);
  const checksum = blake2b256(Buffer.concat([Buffer.from("Ed", "latin1"), keyId, secretKey64]));
  let keynumSk = Buffer.concat([keyId, secretKey64, checksum]);

  let kdfAlg = Buffer.from([0, 0]);
  const salt = Buffer.alloc(32);
  let opslimit = 0n;
  let memlimit = 0n;
  let comment = "minisign secret key";

  if (password !== undefined && password !== "") {
    kdfAlg = Buffer.from("Sc", "latin1");
    randomBytes(32).copy(salt);
    opslimit = 524288n; // libsodium INTERACTIVE (N=16384, r=8, p=1)
    memlimit = 16777216n;
    const { N, r, p } = scryptParams(opslimit, memlimit);
    const mask = scryptSync(Buffer.from(password, "utf8"), salt, 104, { N, r, p, maxmem: 64 * 1024 * 1024 });
    keynumSk = Buffer.from(keynumSk.map((byte, idx) => byte ^ mask[idx]));
    comment = "minisign encrypted secret key";
  }

  const header = Buffer.alloc(54);
  header.write("Ed", 0, "latin1");
  kdfAlg.copy(header, 2);
  header.write("B2", 4, "latin1");
  salt.copy(header, 6);
  header.writeBigUInt64LE(opslimit, 38);
  header.writeBigUInt64LE(memlimit, 46);

  const secRaw = Buffer.concat([header, keynumSk]);
  const secretKey = Buffer.from(
    `untrusted comment: ${comment}\n${secRaw.toString("base64")}\n`,
    "utf8",
  ).toString("base64");

  return { publicKey, secretKey, keyId: keyIdHex };
}

/** Decrypts and validates a base64-wrapped minisign secret key. */
export function decryptMinisignSecretKey(secretKeyBase64, password) {
  const text = Buffer.from(String(secretKeyBase64 ?? "").trim(), "base64").toString("utf8");
  const [, packed = ""] = text.split(/\r?\n/);
  const raw = Buffer.from(packed.trim(), "base64");
  if (raw.length !== 158) throw new Error("Malformed minisign secret key.");

  const sigAlg = raw.subarray(0, 2).toString("latin1");
  const kdfAlg = raw.subarray(2, 4);
  const cksumAlg = raw.subarray(4, 6).toString("latin1");
  if (sigAlg !== "Ed" || cksumAlg !== "B2") throw new Error("Unsupported minisign secret key algorithm.");

  let keynumSk = Buffer.from(raw.subarray(54, 158));
  if (kdfAlg.toString("latin1") === "Sc") {
    const salt = raw.subarray(6, 38);
    const opslimit = raw.readBigUInt64LE(38);
    const memlimit = raw.readBigUInt64LE(46);
    const { N, r, p } = scryptParams(opslimit, memlimit);
    const maxmem = Math.max(128 * N * r * 2, 64 * 1024 * 1024);
    const mask = scryptSync(Buffer.from(password ?? "", "utf8"), salt, 104, { N, r, p, maxmem });
    for (let i = 0; i < 104; i += 1) keynumSk[i] ^= mask[i];
  } else if (!kdfAlg.equals(Buffer.from([0, 0]))) {
    throw new Error("Unsupported minisign KDF algorithm.");
  }

  const keyId = keynumSk.subarray(0, 8);
  const secretKey64 = keynumSk.subarray(8, 72);
  const checksum = keynumSk.subarray(72, 104);
  const expected = blake2b256(Buffer.concat([Buffer.from("Ed", "latin1"), keyId, secretKey64]));
  if (!checksum.equals(expected)) {
    throw new Error("Invalid minisign secret key or wrong password.");
  }

  return {
    keyId,
    seed: secretKey64.subarray(0, 32),
    publicKey: secretKey64.subarray(32, 64),
  };
}

/**
 * Signs an updater package with a base64-wrapped minisign secret key.
 * Produces a prehashed (`ED`) minisign signature, base64-encoded as `.sig`,
 * with a trusted comment holding timestamp, file name, and version.
 */
export function signUpdaterPackage({ secretKey, password, data, fileName, version, timestamp = Math.floor(Date.now() / 1000) }) {
  if (!fileName || !version) throw new Error("fileName and version are required for minisign trusted comment.");
  const { keyId, seed, publicKey } = decryptMinisignSecretKey(secretKey, password);
  const privateKey = createPrivateKey({
    key: {
      kty: "OKP",
      crv: "Ed25519",
      x: publicKey.toString("base64url"),
      d: seed.toString("base64url"),
    },
    format: "jwk",
  });

  const prehashed = createHash("blake2b512").update(data).digest();
  const rawSig = sign(null, prehashed, privateKey);
  const sigBytes = Buffer.concat([Buffer.from("ED", "latin1"), keyId, rawSig]);
  const trustedBody = `timestamp:${timestamp}\tfile:${fileName}\tversion:${version}`;
  const globalSig = sign(null, Buffer.concat([rawSig, Buffer.from(trustedBody, "utf8")]), privateKey);

  const sigText = [
    "untrusted comment: signature from oxide secret key",
    sigBytes.toString("base64"),
    `trusted comment: ${trustedBody}`,
    globalSig.toString("base64"),
    "",
  ].join("\n");
  return Buffer.from(sigText, "utf8").toString("base64");
}
