// Recomputes `wire.json` from its synthetic inputs without any of this
// repository's Rust code, so that the golden file is not merely a recording of
// what the code under test happens to do.
//
//   node crates/net/golden/check_wire.mjs          compare, exit 1 on a difference
//   node crates/net/golden/check_wire.mjs --print  print what it computes
//
// BLAKE3, HChaCha20, postcard, base32 and the Reed-Solomon parity are written
// out here from their specifications; ChaCha20-Poly1305, Ed25519, secp256k1,
// SHA-256 and X.509 parsing are Node's own (OpenSSL). The one value taken from
// the code under test is the DER of the certificate: this script checks its
// key, its signature and its fingerprint, not how rcgen lays it out.

import assert from "node:assert/strict";
import crypto from "node:crypto";
import { readFileSync } from "node:fs";

const GOLDEN = new URL("./wire.json", import.meta.url);

// --- BLAKE3 -----------------------------------------------------------------

const IV = [
  0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c,
  0x1f83d9ab, 0x5be0cd19,
];
const PERMUTATION = [2, 6, 3, 10, 7, 0, 4, 13, 1, 11, 12, 5, 9, 14, 15, 8];
const CHUNK_START = 1;
const CHUNK_END = 2;
const PARENT = 4;
const ROOT = 8;
const DERIVE_KEY_CONTEXT = 32;
const DERIVE_KEY_MATERIAL = 64;

const rotr = (x, n) => ((x >>> n) | (x << (32 - n))) >>> 0;

function compress(cv, block, counter, blockLen, flags) {
  const s = [
    ...cv,
    ...IV.slice(0, 4),
    counter >>> 0,
    Math.floor(counter / 2 ** 32),
    blockLen,
    flags,
  ];
  let m = block;
  const g = (a, b, c, d, x, y) => {
    s[a] = (s[a] + s[b] + x) >>> 0;
    s[d] = rotr(s[d] ^ s[a], 16);
    s[c] = (s[c] + s[d]) >>> 0;
    s[b] = rotr(s[b] ^ s[c], 12);
    s[a] = (s[a] + s[b] + y) >>> 0;
    s[d] = rotr(s[d] ^ s[a], 8);
    s[c] = (s[c] + s[d]) >>> 0;
    s[b] = rotr(s[b] ^ s[c], 7);
  };
  for (let round = 0; round < 7; round++) {
    g(0, 4, 8, 12, m[0], m[1]);
    g(1, 5, 9, 13, m[2], m[3]);
    g(2, 6, 10, 14, m[4], m[5]);
    g(3, 7, 11, 15, m[6], m[7]);
    g(0, 5, 10, 15, m[8], m[9]);
    g(1, 6, 11, 12, m[10], m[11]);
    g(2, 7, 8, 13, m[12], m[13]);
    g(3, 4, 9, 14, m[14], m[15]);
    m = PERMUTATION.map((i) => m[i]);
  }
  return cv.map((_, i) => (s[i] ^ s[i + 8]) >>> 0);
}

function words(bytes) {
  const block = Buffer.alloc(64);
  bytes.copy(block);
  return Array.from({ length: 16 }, (_, i) => block.readUInt32LE(i * 4));
}

// A node of the tree, not yet compressed: the caller decides whether it is the
// root.
function chunk(key, data, counter, mode) {
  const blocks = Math.max(1, Math.ceil(data.length / 64));
  let cv = key;
  for (let i = 0; i < blocks - 1; i++) {
    const flags = mode | (i === 0 ? CHUNK_START : 0);
    cv = compress(cv, words(data.subarray(i * 64, i * 64 + 64)), counter, 64, flags);
  }
  const last = data.subarray((blocks - 1) * 64);
  const flags = mode | CHUNK_END | (blocks === 1 ? CHUNK_START : 0);
  return { cv, block: words(last), counter, len: last.length, flags };
}

function subtree(key, data, counter, mode) {
  if (data.length <= 1024) return chunk(key, data, counter, mode);
  let left = 1024;
  while (left * 2 < data.length) left *= 2;
  const chain = (node) =>
    compress(node.cv, node.block, node.counter, node.len, node.flags);
  const a = chain(subtree(key, data.subarray(0, left), counter, mode));
  const b = chain(subtree(key, data.subarray(left), counter + left / 1024, mode));
  return { cv: key, block: [...a, ...b], counter: 0, len: 64, flags: mode | PARENT };
}

function blake3(data, key = IV, mode = 0) {
  const node = subtree(key, data, 0, mode);
  const out = compress(node.cv, node.block, node.counter, node.len, node.flags | ROOT);
  const bytes = Buffer.alloc(32);
  out.forEach((word, i) => bytes.writeUInt32LE(word, i * 4));
  return bytes;
}

function deriveKey(context, material) {
  const first = blake3(Buffer.from(context), IV, DERIVE_KEY_CONTEXT);
  const key = Array.from({ length: 8 }, (_, i) => first.readUInt32LE(i * 4));
  return blake3(material, key, DERIVE_KEY_MATERIAL);
}

// --- XChaCha20-Poly1305 -------------------------------------------------------

function hchacha20(key, nonce) {
  const s = [
    0x61707865,
    0x3320646e,
    0x79622d32,
    0x6b206574,
    ...Array.from({ length: 8 }, (_, i) => key.readUInt32LE(i * 4)),
    ...Array.from({ length: 4 }, (_, i) => nonce.readUInt32LE(i * 4)),
  ];
  const q = (a, b, c, d) => {
    s[a] = (s[a] + s[b]) >>> 0;
    s[d] = rotr(s[d] ^ s[a], 16);
    s[c] = (s[c] + s[d]) >>> 0;
    s[b] = rotr(s[b] ^ s[c], 20);
    s[a] = (s[a] + s[b]) >>> 0;
    s[d] = rotr(s[d] ^ s[a], 24);
    s[c] = (s[c] + s[d]) >>> 0;
    s[b] = rotr(s[b] ^ s[c], 25);
  };
  for (let i = 0; i < 10; i++) {
    q(0, 4, 8, 12);
    q(1, 5, 9, 13);
    q(2, 6, 10, 14);
    q(3, 7, 11, 15);
    q(0, 5, 10, 15);
    q(1, 6, 11, 12);
    q(2, 7, 8, 13);
    q(3, 4, 9, 14);
  }
  const out = Buffer.alloc(32);
  [...s.slice(0, 4), ...s.slice(12)].forEach((w, i) => out.writeUInt32LE(w, i * 4));
  return out;
}

// `nonce || ciphertext || tag`.
function seal(key, nonce, plain, aad = Buffer.alloc(0)) {
  const subkey = hchacha20(key, nonce.subarray(0, 16));
  const short = Buffer.concat([Buffer.alloc(4), nonce.subarray(16)]);
  const cipher = crypto.createCipheriv("chacha20-poly1305", subkey, short, {
    authTagLength: 16,
  });
  cipher.setAAD(aad, { plaintextLength: plain.length });
  const sealed = Buffer.concat([cipher.update(plain), cipher.final()]);
  return Buffer.concat([nonce, sealed, cipher.getAuthTag()]);
}

// --- Keys and encodings -------------------------------------------------------

const ed25519Private = (seed) =>
  crypto.createPrivateKey({
    key: Buffer.concat([Buffer.from("302e020100300506032b657004220420", "hex"), seed]),
    format: "der",
    type: "pkcs8",
  });
const ed25519Public = (seed) =>
  crypto
    .createPublicKey(ed25519Private(seed))
    .export({ format: "der", type: "spki" })
    .subarray(-32);
const ed25519Sign = (seed, message) => crypto.sign(null, message, ed25519Private(seed));

// The x coordinate alone, as BIP-340 and Nostr name a key.
function secp256k1Public(seed) {
  const pair = crypto.createECDH("secp256k1");
  pair.setPrivateKey(seed);
  return pair.getPublicKey().subarray(1, 33);
}

function base32(bytes) {
  const alphabet = "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
  let bits = 0;
  let value = 0;
  let out = "";
  for (const byte of bytes) {
    value = ((value << 8) | byte) & 0xffff;
    bits += 8;
    while (bits >= 5) {
      out += alphabet[(value >>> (bits - 5)) & 31];
      bits -= 5;
    }
  }
  if (bits > 0) out += alphabet[(value << (5 - bits)) & 31];
  return out;
}

// postcard: unsigned integers and lengths are LEB128 varints.
function varint(n) {
  const out = [];
  let left = BigInt(n);
  do {
    const byte = Number(left & 0x7fn);
    left >>= 7n;
    out.push(left ? byte | 0x80 : byte);
  } while (left);
  return Buffer.from(out);
}

function ipBytes(text) {
  if (text.includes(".")) return Buffer.from(text.split(".").map(Number));
  const [head, tail = ""] = text.split("::");
  const groups = (part) => (part ? part.split(":") : []);
  const all = text.includes("::")
    ? [
        ...groups(head),
        ...Array(8 - groups(head).length - groups(tail).length).fill("0"),
        ...groups(tail),
      ]
    : groups(text);
  const out = Buffer.alloc(16);
  all.forEach((group, i) => out.writeUInt16BE(parseInt(group, 16), i * 2));
  return out;
}

function socket(text) {
  const colon = text.lastIndexOf(":");
  const host = text.slice(0, colon).replace(/[[\]]/g, "");
  return { ip: ipBytes(host), port: Number(text.slice(colon + 1)) };
}

// `SocketAddr` in postcard: the variant (V4 = 0, V6 = 1), the octets, the port.
function postcardSocket(text) {
  const { ip, port } = socket(text);
  return Buffer.concat([varint(ip.length === 4 ? 0 : 1), ip, varint(port)]);
}

const option = (value) =>
  value === null ? Buffer.from([0]) : Buffer.concat([Buffer.from([1]), value]);
const hex = (buffer) => buffer.toString("hex");
const unhex = (text) => Buffer.from(text, "hex");
const run = (start, length) => Buffer.from(Array.from({ length }, (_, i) => start + i));
const u16be = (n) => Buffer.from([n >>> 8, n & 0xff]);
const u64be = (n) => {
  const out = Buffer.alloc(8);
  out.writeBigUInt64BE(BigInt(n));
  return out;
};

// --- Reed-Solomon parity and the video datagram -------------------------------

const EXP = new Array(512).fill(0);
const LOG = new Array(256).fill(0);
for (let i = 0, x = 1; i < 255; i++) {
  EXP[i] = EXP[i + 255] = x;
  LOG[x] = i;
  x <<= 1;
  if (x & 0x100) x ^= 0x11d;
}
const mul = (a, b) => (a && b ? EXP[LOG[a] + LOG[b]] : 0);
const inverse = (a) => EXP[255 - LOG[a]];

// A Cauchy matrix over GF(256): entry (j, i) is 1 / ((k + j) ^ i).
function parity(data, m) {
  const k = data.length;
  return Array.from({ length: m }, (_, j) => {
    const out = Buffer.alloc(data[0].length);
    data.forEach((shard, i) => {
      const c = inverse((k + j) ^ i);
      shard.forEach((byte, at) => {
        out[at] ^= mul(c, byte);
      });
    });
    return out;
  });
}

function datagrams({ frame, keyframe, timestampUs, data, maxDatagram, permille }) {
  const shardBytes = Math.min(maxDatagram - 29, data.length);
  const total = Math.ceil(data.length / shardBytes);
  const blocks = Math.ceil(total / 64);
  const built = [];
  for (let block = 0, start = 0; block < blocks; block++) {
    const count = Math.floor(total / blocks) + (block < total % blocks ? 1 : 0);
    const shards = Array.from({ length: count }, (_, i) => {
      const shard = Buffer.alloc(shardBytes);
      data.copy(shard, 0, (start + i) * shardBytes, (start + i + 1) * shardBytes);
      return shard;
    });
    const repair = Math.min(64, Math.max(1, Math.ceil((count * permille) / 1000)));
    built.push({ count, repair, shards: [...shards, ...parity(shards, repair)] });
    start += count;
  }
  const out = [];
  const widest = Math.max(...built.map((b) => b.shards.length));
  for (let shard = 0; shard < widest; shard++) {
    built.forEach(({ count, repair, shards }, block) => {
      if (shard >= shards.length) return;
      const head = Buffer.alloc(29);
      head[0] = 1;
      head.writeBigUInt64LE(BigInt(frame), 1);
      head[9] = keyframe ? 1 : 0;
      head.writeBigUInt64LE(BigInt(timestampUs), 10);
      head.writeUInt32LE(data.length, 18);
      head.writeUInt16LE(block, 22);
      head.writeUInt16LE(blocks, 24);
      head[26] = shard;
      head[27] = count;
      head[28] = repair;
      out.push(Buffer.concat([head, shards[shard]]));
    });
  }
  return out;
}

// --- The golden file -----------------------------------------------------------

// Published test vectors: a wrong primitive here must not agree with itself.
function selfTest() {
  assert.equal(
    hex(blake3(Buffer.alloc(0))),
    "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262",
  );
  assert.equal(
    hex(blake3(Buffer.from("abc"))),
    "6437b3ac38465133ffb63b75273a8db548c558465d79db03fd359c6cd5bd9d85",
  );
  assert.equal(
    hex(deriveKey("BLAKE3 2019-12-27 16:29:52 test vectors context", Buffer.alloc(0))),
    "2cc39783c223154fea8dfb7c1b1660f2ac2dcbd1c1de8277b0b0dd39b7e50d7d",
  );
  // draft-irtf-cfrg-xchacha, section 2.2.1.
  assert.equal(
    hex(hchacha20(run(0, 32), unhex("000000090000004a0000000031415927"))),
    "82413b4227b27bfed30e42508a877d73a0f9e4d58a74a853c12ec41326d3ecdc",
  );
  assert.equal(base32(Buffer.from("foobar")), "MZXW6YTBOI");
}

function compute(certificateDer) {
  const protocolMajor = 1;
  const alpn = ["control", "media", "file", "tunnel", "term", "wake"].map(
    (name) => `rd/${name}/1`,
  );

  const identitySeed = run(0x01, 32);
  const identityPublic = ed25519Public(identitySeed);
  const inviteId = run(0xa0, 16);
  const now = 1_800_000_000;

  const contexts = {
    hostToGuest: "lumepeer 2026 task17 obfuscation host-to-guest datagram key",
    guestToHost: "lumepeer 2026 task17 obfuscation guest-to-host datagram key",
    seal: "lumepeer 2026 ADR 0113 rendezvous record key",
    hostSalt: "lumepeer 2026 ADR 0113 rendezvous host salt",
    knock: "lumepeer 2026 ADR 0113 rendezvous knock signing key",
    topic: "lumepeer 2026 ADR 0116 rendezvous signal topic",
    keystore: "lumepeer 2026 endpoint identity file keystore",
  };
  const userSecret = Buffer.from("synthetic-machine-id:synthetic-user");
  const derivedKeys = [
    ["obfuscate", "host-to-guest datagram key", contexts.hostToGuest, inviteId],
    ["obfuscate", "guest-to-host datagram key", contexts.guestToHost, inviteId],
    ["rendezvous", "record sealing key", contexts.seal, inviteId],
    ["rendezvous", "host record salt, first 16 bytes", contexts.hostSalt, inviteId],
    ["rendezvous", "knock signing seed", contexts.knock, inviteId],
    ["rendezvous", "Nostr topic, first 16 bytes", contexts.topic, inviteId],
    ["keystore", "encrypted-file key", contexts.keystore, userSecret],
  ].map(([module, use, string, input]) => ({
    module,
    use,
    string,
    input_hex: hex(input),
    key_hex: hex(deriveKey(string, input)),
  }));
  const key = Object.fromEntries(
    Object.entries(contexts).map(([name, context]) => [
      name,
      deriveKey(context, name === "keystore" ? userSecret : inviteId),
    ]),
  );

  // Keystore.
  const netEntries = [
    "lumepeer.endpoint.identity",
    "lumepeer.unattended.password",
    "lumepeer.unattended.role",
    "lumepeer.unattended.totp",
    "lumepeer.audit.salt",
  ];
  const appEntries = [
    ["lumepeer.guest.identity", "apps/desktop/src-tauri/src/placement.rs"],
    ["lumepeer.guest.password.{host_tag}", "crates/runtime/src/remembered_password.rs"],
    ["lumepeer.network.lanonly", "crates/service/src/logon_enroll.rs"],
  ];
  // The file fallback folds a name to [a-z0-9-]; the identity keeps the path
  // the store was opened with.
  const fileName = (name) =>
    `${name.toLowerCase().replace(/[^a-z0-9]/g, "-")}.bin`;
  const storedIdentity = run(0x40, 32);
  const keystore = {
    service: "io.insigmo.lumepeer",
    attribute: "lumepeer",
    label: "Lumepeer: {entry}",
    content_type: "application/octet-stream",
    identity_entry: netEntries[0],
    identity_file: "identity.key",
    entries: netEntries.map((name) => ({
      name,
      file: name === netEntries[0] ? "identity.key" : fileName(name),
    })),
    app_entries: appEntries.map(([name, defined_in]) => ({
      name,
      defined_in,
      file: fileName(name.replace("{host_tag}", "synthetic-host")),
    })),
    file_format: {
      layout: "nonce(24) || XChaCha20-Poly1305(secret)",
      user_secret_utf8: userSecret.toString(),
      secret_hex: hex(storedIdentity),
      blob_hex: hex(seal(key.keystore, run(0x60, 24), storedIdentity)),
    },
  };

  // The certificate: checked, not built (see the top of this file).
  const certificate = new crypto.X509Certificate(certificateDer);
  assert.equal(
    hex(certificate.publicKey.export({ format: "der", type: "spki" }).subarray(-32)),
    hex(identityPublic),
    "the certificate carries the identity's key",
  );
  assert.ok(certificate.verify(certificate.publicKey), "the certificate is self-signed");
  assert.equal(certificate.subjectAltName, "DNS:localhost");
  const fingerprint = blake3(certificateDer);

  // Invites.
  const relay = "https://relay.example.invalid/";
  const ips = ["192.0.2.10:4433", "[2001:db8::10]:4433"];
  const nodeAddr = Buffer.concat([
    identityPublic,
    varint(1 + ips.length),
    // TransportAddr in its set's order: relays (variant 0), then IPs (1).
    Buffer.concat([varint(0), varint(Buffer.byteLength(relay)), Buffer.from(relay)]),
    ...ips.map((ip) => Buffer.concat([varint(1), postcardSocket(ip)])),
  ]);
  const expiresAt = now + 365 * 24 * 60 * 60;
  const ticket = (role, roleIndex, obfuscated) => {
    const pinned = obfuscated === null ? null : fingerprint;
    const signed = Buffer.concat([
      varint(protocolMajor),
      varint(nodeAddr.length),
      nodeAddr,
      inviteId,
      varint(expiresAt),
      varint(roleIndex),
      option(obfuscated === null ? null : postcardSocket(obfuscated)),
      option(pinned),
    ]);
    const signature = ed25519Sign(identitySeed, signed);
    const proof = Buffer.concat([signed, signature]);
    return {
      role,
      obfuscated_addr: obfuscated,
      host_cert_fingerprint_hex: pinned === null ? null : hex(pinned),
      signature_hex: hex(signature),
      proof_hex: hex(proof),
      code: `lumepeer1:${base32(proof)}`,
    };
  };
  const invite = {
    prefix: "lumepeer1:",
    scheme: "lumepeer",
    link_prefix: "https://insigmo.github.io/lumepeer/c#",
    accepted_link_prefixes: [
      "https://insigmo.github.io/lumepeer/c#",
      "https://insigmo.github.io/lumepeer/c/#",
      "lumepeer://c#",
      "lumepeer://c/#",
    ],
    signing_seed_hex: hex(identitySeed),
    host_public_key_hex: hex(identityPublic),
    protocol_major: protocolMajor,
    invite_id_hex: hex(inviteId),
    issued_at: now,
    expires_at: expiresAt,
    relay_url: relay,
    ip_addrs: ips,
    node_addr_hex: hex(nodeAddr),
    tickets: [
      ticket("ViewOnly", 0, null),
      ticket("ControlLimited", 1, "198.51.100.7:50000"),
      ticket("FullControl", 2, "[2001:db8::7]:50000"),
    ],
  };

  // The obfuscated transport's envelope: a u16 LE length, the packet, padding.
  const packet = Buffer.from("synthetic quic packet");
  const envelope = Buffer.concat([
    Buffer.from([packet.length, 0]),
    packet,
    Buffer.alloc(5, 0xee),
  ]);
  const obfuscation = {
    layout: "nonce(24) || XChaCha20-Poly1305(len u16 LE || packet || padding)",
    invite_id_hex: hex(inviteId),
    payload_hex: hex(packet),
    host_to_guest_hex: hex(seal(key.hostToGuest, run(0xb0, 24), envelope)),
    guest_to_host_hex: hex(seal(key.guestToHost, run(0xd0, 24), envelope)),
  };

  // Rendezvous records.
  const signatureContext = "lumepeer 2026 ADR 0123 rendezvous host record";
  const record = (kind, address, nonce, signed) => {
    const { ip, port } = socket(address);
    let plain = Buffer.concat([
      Buffer.from([1, ip.length === 4 ? 4 : 6]),
      ip,
      u16be(port),
      u64be(now),
    ]);
    if (signed) {
      const message = Buffer.concat([Buffer.from(signatureContext), inviteId, plain]);
      plain = Buffer.concat([plain, ed25519Sign(identitySeed, message)]);
    }
    return {
      kind,
      addr: address,
      at: now,
      signed,
      plain_hex: hex(plain),
      wire_hex: hex(seal(key.seal, nonce, plain, Buffer.from([kind]))),
    };
  };
  const host = record(1, "198.51.100.7:4242", run(0x70, 24), true);
  const knock = record(2, "[2001:db8::7]:4243", run(0x90, 24), false);
  const topic = hex(key.topic.subarray(0, 16));
  const rendezvous = {
    invite_id_hex: hex(inviteId),
    signature_context: signatureContext,
    format_version: 1,
    host_salt_hex: hex(key.hostSalt.subarray(0, 16)),
    knock_public_key_hex: hex(ed25519Public(key.knock)),
    topic,
    host_record: host,
    knock_record: knock,
  };

  // The Nostr event a record travels in, without its randomised signature.
  const nostrSeed = run(0x21, 32);
  const pubkey = hex(secp256k1Public(nostrSeed));
  const content = knock.wire_hex;
  const tags = [["t", topic]];
  const nostrKind = 25_116;
  const id = hex(
    crypto
      .createHash("sha256")
      .update(JSON.stringify([0, pubkey, now, nostrKind, tags, content]))
      .digest(),
  );
  const nostr = {
    subscription_id: "lp",
    signing_seed_hex: hex(nostrSeed),
    event: { id, pubkey, created_at: now, kind: nostrKind, tags, content },
    filter: { kinds: [nostrKind], "#t": [topic] },
    signal_relays: [
      "wss://relay.primal.net",
      "wss://relay.coinos.io",
      "wss://relay.snort.social",
      "wss://offchain.pub",
      "wss://nostr.bitcoiner.social",
      "wss://relay.nostr.wirednet.jp",
      "wss://relay.damus.io",
      "wss://nos.lol",
    ],
  };

  // Video datagrams (ADR 0189): two whole, one large one by its digest.
  const small = (label, input) => ({
    name: label,
    frame: input.frame,
    keyframe: input.keyframe,
    timestamp_us: input.timestampUs,
    max_datagram: input.maxDatagram,
    parity_permille: input.permille,
    data_hex: hex(input.data),
    datagrams_hex: datagrams(input).map(hex),
  });
  const large = {
    frame: 9,
    keyframe: false,
    timestampUs: 1_000_000,
    data: Buffer.from(Array.from({ length: 70 * 256 + 10 }, (_, i) => (i * 7) % 251)),
    maxDatagram: 285,
    permille: 200,
  };
  const largeOut = datagrams(large);
  const video = {
    header_bytes: 29,
    frames: [
      small("keyframe over three shards", {
        frame: 7,
        keyframe: true,
        timestampUs: 123_456_789,
        data: Buffer.from(Array.from({ length: 600 }, (_, i) => i % 251)),
        maxDatagram: 285,
        permille: 500,
      }),
      small("frame smaller than a datagram", {
        frame: 8,
        keyframe: false,
        timestampUs: 42,
        data: Buffer.from("synthetic frame"),
        maxDatagram: 1200,
        permille: 200,
      }),
    ],
    two_blocks: {
      frame: large.frame,
      keyframe: large.keyframe,
      timestamp_us: large.timestampUs,
      max_datagram: large.maxDatagram,
      parity_permille: large.permille,
      data_len: large.data.length,
      data_rule: "byte i = (i * 7) % 251",
      datagram_count: largeOut.length,
      blake3_of_all_datagrams_hex: hex(blake3(Buffer.concat(largeOut))),
    },
  };

  return {
    format: 1,
    note:
      "Synthetic inputs only. Frozen at step 0 of docs/knocknock-extraction-plan.md " +
      "and not to be edited; recheck with: node crates/net/golden/check_wire.mjs",
    alpn,
    derived_keys: derivedKeys,
    keystore,
    invite,
    certificate: {
      subject: "localhost",
      identity_seed_hex: hex(identitySeed),
      der_hex: hex(certificateDer),
      fingerprint_hex: hex(fingerprint),
    },
    obfuscation,
    rendezvous,
    nostr_kind: nostrKind,
    nostr,
    video_datagrams: video,
    relay_cache: {
      json: JSON.stringify({
        measured_at: now,
        ranked: [
          "https://relay-a.example.invalid/",
          "https://relay-b.example.invalid/",
        ],
      }),
    },
  };
}

selfTest();

if (process.argv[2] === "--print") {
  // The DER comes from the code under test, as hex, in the second argument.
  const der = unhex(
    process.argv[3] ?? JSON.parse(readFileSync(GOLDEN, "utf8")).certificate.der_hex,
  );
  process.stdout.write(`${JSON.stringify(compute(der), null, 2)}\n`);
} else {
  const golden = JSON.parse(readFileSync(GOLDEN, "utf8"));
  const computed = compute(unhex(golden.certificate.der_hex));
  assert.deepStrictEqual(golden, computed);
  console.log(
    `wire.json matches: ${computed.derived_keys.length} derived keys, ` +
      `${computed.invite.tickets.length} invites, every sealed record and datagram`,
  );
}
