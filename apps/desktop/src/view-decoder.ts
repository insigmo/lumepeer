// Decoding the host's picture inside the view window (ADR 0058).
//
// The window used to be handed decoded RGBA pixels: a sandboxed worker process
// on the Rust side turned the bitstream into a picture and the picture crossed
// the IPC boundary. One 1080p frame is 8 MiB, and 8 MiB through WebView2's IPC
// is well over a hundred milliseconds — per frame, before a single pixel is
// drawn, and with the window polling for the next one only after that. The
// same picture as H.264 is a few tens of kilobytes.
//
// So the bitstream crosses instead, and `VideoDecoder` turns it into a
// `VideoFrame` here. Nothing about the trust boundary gets weaker: the
// bitstream is still untrusted input from the network and it is still decoded
// inside a sandbox — Chromium's renderer sandbox rather than the worker
// process of §11.3 — and it still lands on the platform's hardware decoder.
// What disappears is a process, a shared-memory ring, an NV12-to-RGBA
// conversion, and the 8 MiB.
//
// Everything here is pure except `NativeDecoder`, which owns the decoder and
// the canvas; the parsing and the codec-string derivation are functions the
// tests drive directly.

import type { ViewStatus } from './view-window';

// Append-only, and the same table `view-window.ts` keeps: this array's index
// is the byte `ViewStatus::code` writes (`apps/desktop/src-tauri/src/view.rs`).
const STATUS_BY_CODE: readonly ViewStatus[] = [
  'waiting',
  'live',
  'reconnecting',
  'failed',
  'no-capture',
  'no-encoder',
  'secure-desktop',
  'capture-denied',
  'encoder-failed',
];

/** Bytes of the fixed header every `view_next_chunk` response carries. */
export const CHUNK_RESPONSE_HEADER_BYTES = 9;

/** Bytes of the header in front of each frame inside a chunk response. */
export const CHUNK_FRAME_HEADER_BYTES = 13;

/** Flags byte bit: the session's `input` grant is live right now. */
const CHUNK_FLAG_INPUT = 0b001;
/** Flags byte bit: the host says it is recording this session (§17). */
const CHUNK_FLAG_RECORDING = 0b010;
/**
 * Flags byte bit: frames were lost, or the media connection was redialled.
 *
 * Everything the decoder is holding references pictures it will never see, so
 * it has to be thrown away and rebuilt from the next intra frame. This is the
 * one thing a bitstream transport has to say that a pixel transport does not.
 */
const CHUNK_FLAG_DESYNC = 0b100;
/**
 * Flags byte bit: the host's sound has reached this window, so the Sound
 * button has something to mute (ADR 0171). The same bit `view_next_frame`
 * uses.
 */
const CHUNK_FLAG_AUDIO = 0b1000;

/**
 * Video codec identifier as [`MessageKind::MediaCodec`]'s wire byte and the
 * ninth byte of every `view_next_chunk` header encode it
 * (`crates/core/src/protocol.rs`, `apps/desktop/src-tauri/src/view.rs`; ADR
 * 0067). H.264 is the mandatory baseline and the value every session starts
 * on until a `MediaCodec` message says otherwise.
 */
export enum WireCodec {
  H264 = 0,
  Av1 = 1,
  // 2 was H.265, retired with the codec itself (ADR 0072) and deliberately
  // left unassigned rather than reused.
  Vp9 = 3,
}

/**
 * What {@link NativeDecoder} tells about how long each picture took to
 * decode; `DecodeMeter` in `view-stats.ts` is the one the window uses.
 */
export interface DecodeTimer {
  submitted(timestampUs: number, now: number): void;
  decoded(timestampUs: number, now: number): void;
  reset(): void;
}

/** One encoded picture as `view_next_chunk` delivers it. */
export interface ChunkFrame {
  /** Whether this frame can be decoded without any frame before it. */
  keyframe: boolean;
  /** Capture timestamp, microseconds, carried through from the host. */
  timestampUs: number;
  /** Annex-B H.264 bitstream. */
  data: Uint8Array;
}

/** One `view_next_chunk` response. */
export interface ViewChunk {
  status: ViewStatus;
  /** Whether the session's `input` grant is live right now. */
  input: boolean;
  /** Whether the host says it is recording this session (§17). */
  recording: boolean;
  /** Whether the host's sound has reached this window (ADR 0171). */
  audio: boolean;
  /** Whether the decoder must be reset before these frames are used. */
  desync: boolean;
  /** The codec this batch of frames is encoded with (ADR 0067). */
  codec: WireCodec;
  /** Encoded pictures, in the order the host produced them. */
  frames: ChunkFrame[];
}

/**
 * Parses the binary response of `view_next_chunk`.
 *
 * Layout, little endian: `status:u8 | flags:u8 | count:u16 | reserved:u32 |
 * codec:u8`, then `count` frames of `keyframe:u8 | timestamp_us:u64 |
 * length:u32 | bitstream`.
 *
 * A response that does not describe itself consistently is refused rather
 * than half-read: it is the same untrusted-input rule the rest of the wire
 * follows (§21), and a truncated length here would otherwise be handed
 * straight to a decoder. An unrecognized codec byte is refused the same way
 * (ADR 0067) — this side never guesses at a codec it has no name for.
 */
export function decodeViewChunk(buffer: ArrayBuffer): ViewChunk {
  if (buffer.byteLength < CHUNK_RESPONSE_HEADER_BYTES) {
    throw new Error(
      `view chunk is ${buffer.byteLength} bytes, expected at least ${CHUNK_RESPONSE_HEADER_BYTES}`,
    );
  }
  const header = new DataView(buffer, 0, CHUNK_RESPONSE_HEADER_BYTES);
  const status = STATUS_BY_CODE[header.getUint8(0)];
  if (!status) {
    throw new Error(`unknown view status ${header.getUint8(0)}`);
  }
  const flags = header.getUint8(1);
  const count = header.getUint16(2, true);
  const codecByte = header.getUint8(8);
  const codec = codecByte as WireCodec;
  if (WireCodec[codec] === undefined) {
    throw new Error(`unknown view codec ${codecByte}`);
  }

  const frames: ChunkFrame[] = [];
  let at = CHUNK_RESPONSE_HEADER_BYTES;
  for (let i = 0; i < count; i += 1) {
    if (at + CHUNK_FRAME_HEADER_BYTES > buffer.byteLength) {
      throw new Error(`view chunk claims ${count} frames but ran out after ${i}`);
    }
    const frame = new DataView(buffer, at, CHUNK_FRAME_HEADER_BYTES);
    const length = frame.getUint32(9, true);
    const start = at + CHUNK_FRAME_HEADER_BYTES;
    if (start + length > buffer.byteLength) {
      throw new Error(`view chunk frame ${i} claims ${length} bytes that are not there`);
    }
    frames.push({
      keyframe: frame.getUint8(0) !== 0,
      // Microseconds; Number is exact well past any realistic session length.
      timestampUs: Number(frame.getBigUint64(1, true)),
      data: new Uint8Array(buffer, start, length),
    });
    at = start + length;
  }

  return {
    status,
    input: (flags & CHUNK_FLAG_INPUT) !== 0,
    recording: (flags & CHUNK_FLAG_RECORDING) !== 0,
    audio: (flags & CHUNK_FLAG_AUDIO) !== 0,
    desync: (flags & CHUNK_FLAG_DESYNC) !== 0,
    codec,
    frames,
  };
}

/**
 * The `avc1.PPCCLL` codec string an Annex-B stream describes, from its own
 * sequence parameter set, or `null` when this buffer carries no SPS.
 *
 * Read out of the stream rather than assumed. `VideoDecoder.configure` wants
 * a profile and level, the host picks the profile its hardware encoder will
 * actually give (High where it can, whatever the driver falls back to where
 * it cannot), and a decoder configured for the wrong one either refuses the
 * stream outright or — worse on some builds — accepts it and decodes it
 * wrongly.
 */
export function avcCodecString(bitstream: Uint8Array): string | null {
  for (const { type, start } of annexBNalUnits(bitstream)) {
    // 7 is the sequence parameter set; the three bytes after the NAL header
    // are profile_idc, the constraint-flags byte, and level_idc, which is
    // exactly what the codec string spells out in hex.
    if (type === 7 && start + 3 < bitstream.length) {
      const hex = [bitstream[start + 1], bitstream[start + 2], bitstream[start + 3]]
        .map((byte) => (byte ?? 0).toString(16).padStart(2, '0'))
        .join('');
      return `avc1.${hex}`;
    }
  }
  return null;
}

/** Walks the NAL units of an Annex-B buffer, yielding type and header offset. */
function* annexBNalUnits(data: Uint8Array): Generator<{ type: number; start: number }> {
  for (let i = 0; i + 3 <= data.length; i += 1) {
    let length = 0;
    if (data[i] === 0 && data[i + 1] === 0 && data[i + 2] === 1) {
      length = 3;
    } else if (
      i + 4 <= data.length &&
      data[i] === 0 &&
      data[i + 1] === 0 &&
      data[i + 2] === 0 &&
      data[i + 3] === 1
    ) {
      length = 4;
    } else {
      continue;
    }
    const start = i + length;
    const header = data[start];
    if (header === undefined) {
      return;
    }
    yield { type: header & 0x1f, start };
    i = start;
  }
}

/** What a {@link NativeDecoder} tells the window after a batch of frames. */
export interface DecodeOutcome {
  /** Whether anything was painted. */
  painted: boolean;
  /** Whether the host must be asked for an intra frame. */
  needKeyframe: boolean;
}

/**
 * Whether this `WebView` can decode the host's H.264 for itself.
 *
 * Asked rather than assumed: Chromium-based `WebView2` has `VideoDecoder`,
 * WebKitGTK and WKWebView may or may not depending on the version the machine
 * happens to have, and a window that cannot decode falls back to the RGBA
 * path unchanged. The probe uses a baseline profile because the question is
 * "is there an H.264 decoder at all"; the real configuration comes from the
 * stream's own SPS later.
 */
export async function nativeDecodingAvailable(): Promise<boolean> {
  if (typeof VideoDecoder === 'undefined') {
    return false;
  }
  try {
    const support = await VideoDecoder.isConfigSupported({
      codec: 'avc1.42E01E',
      optimizeForLatency: true,
    });
    return support.supported === true;
  } catch {
    return false;
  }
}

/**
 * Fixed `VideoDecoder` config string for each optional codec (ADR 0067,
 * ADR 0069).
 *
 * Unlike H.264 (see {@link avcCodecString}), nothing here reads a profile out
 * of the stream itself. For AV1 that is now a decision rather than a gap: an
 * AV1 temporal unit is a sequence of OBUs, not Annex-B NAL units, so its
 * profile and level sit inside a sequence header OBU behind variable-length
 * bit fields — and both of the host's AV1 encoders, Media Foundation's and
 * libaom in software (ADR 0141), produce Main profile 8-bit and nothing else,
 * which is the whole of what this string has to say.
 * VP9 still has no encoder anywhere in this workspace to read a stream from
 * (batch 09).
 *
 * AV1 is Main profile, level 4.1, main tier, 8-bit. Level 4.1 rather than 4.0
 * because it is the first level whose sample rate covers 1080p at 60 Hz, and
 * `MAX_PICTURE_PIXELS` is 1080p while nothing pins the host to 30. This is a
 * ceiling the decoder is asked to clear, not a description of any particular
 * stream, so naming one level above what a default session needs costs
 * nothing — and a machine that cannot clear it says so, and the session stays
 * on H.264. (`09` is that level's `seq_level_idx`; the string said `05` —
 * level 3.1 — until ADR 0141, under this same comment.)
 */
const OPTIONAL_CODEC_CONFIGS: Readonly<Record<WireCodec.Av1 | WireCodec.Vp9, string>> = {
  [WireCodec.Av1]: 'av01.0.09M.08',
  [WireCodec.Vp9]: 'vp09.00.10.08',
};

/**
 * A 64x64 grey AV1 key frame (libaom, Main profile, 8-bit): one whole temporal
 * unit, sequence header included, for {@link decodesAKeyFrame}.
 */
const AV1_PROBE_FRAME = new Uint8Array([
  0x12, 0x00, 0x0a, 0x0a, 0x00, 0x00, 0x00, 0x02, 0xaf, 0xff, 0x9b, 0x5f, 0x20, 0x08, 0x32, 0x0f,
  0x10, 0x00, 0x90, 0x00, 0x08, 0x20, 0x82, 0x20, 0x00, 0x00, 0xb4, 0x55, 0xb0, 0x75, 0xac,
]);

/**
 * A real key frame for each optional codec that a host can actually send.
 *
 * VP9 has none: no encoder anywhere in this workspace produces it, so what
 * this `WebView` says about it decides nothing yet.
 */
const DECODE_PROBES: Partial<Record<WireCodec, Uint8Array>> = {
  [WireCodec.Av1]: AV1_PROBE_FRAME,
};

/** How long a probe decode may take before the codec counts as missing. */
const DECODE_PROBE_TIMEOUT_MS = 2_000;

/**
 * Whether this `WebView` actually turns `frame`, a key frame of `codec`, into
 * a picture.
 *
 * `isConfigSupported` alone is not that answer. WebKitGTK says yes to AV1
 * whenever some GStreamer element claims the caps, and on Debian 13 the one
 * that wins cannot decode it, so every frame came back as a decode error: a
 * Linux guest told an AV1 host it could decode AV1 and never showed a
 * picture (e2e matrix, 2026-09-24).
 */
function decodesAKeyFrame(codec: string, frame: Uint8Array): Promise<boolean> {
  return new Promise((resolve) => {
    let decoder: VideoDecoder | null = null;
    const finish = (decoded: boolean): void => {
      clearTimeout(timer);
      try {
        if (decoder && decoder.state !== 'closed') {
          decoder.close();
        }
      } catch {
        // Already gone; nothing to release.
      }
      resolve(decoded);
    };
    const timer = setTimeout(() => finish(false), DECODE_PROBE_TIMEOUT_MS);
    try {
      decoder = new VideoDecoder({
        output: (picture) => {
          picture.close();
          finish(true);
        },
        error: () => finish(false),
      });
      decoder.configure({ codec, optimizeForLatency: true });
      decoder.decode(new EncodedVideoChunk({ type: 'key', timestamp: 0, data: frame }));
      decoder.flush().catch(() => finish(false));
    } catch {
      finish(false);
    }
  });
}

/**
 * Which optional codecs (beyond the mandatory H.264 baseline) this `WebView`
 * can actually decode right now (ADR 0067).
 *
 * Asked one profile at a time from `VideoDecoder.isConfigSupported` itself,
 * never assumed from a table of "we think this platform can" — an unverified
 * assumption is the same shape of mistake as v0.0.14's blank screen (see the
 * comment above the build matrix in `.github/workflows/release.yml`), where a
 * release shipped without the software-encoder fallback a hardware-less host
 * actually needed. A codec a host can actually send is then held to a real
 * decode too ({@link decodesAKeyFrame}), since a `WebView` can say yes to a
 * configuration it cannot decode. H.264 is not asked about here: it is the mandatory baseline
 * every peer can decode and has no
 * `Hello.features` string of its own (see {@link nativeDecodingAvailable}
 * for that one's own baseline probe).
 */
export async function supportedOptionalCodecs(): Promise<WireCodec[]> {
  if (typeof VideoDecoder === 'undefined') {
    return [];
  }
  const supported: WireCodec[] = [];
  for (const codec of [WireCodec.Av1, WireCodec.Vp9] as const) {
    try {
      const support = await VideoDecoder.isConfigSupported({
        codec: OPTIONAL_CODEC_CONFIGS[codec],
        optimizeForLatency: true,
      });
      const probe = DECODE_PROBES[codec];
      if (
        support.supported === true &&
        (!probe || (await decodesAKeyFrame(OPTIONAL_CODEC_CONFIGS[codec], probe)))
      ) {
        supported.push(codec);
      }
    } catch {
      // Treated as unsupported, the same as `nativeDecodingAvailable` does.
    }
  }
  return supported;
}

/**
 * Whether a picture in `codec` has to go to the sandboxed decoder worker of
 * §11.3 rather than to this `WebView`'s own decoder (ADR 0162): an optional
 * codec the `WebView` did not say it decodes, which `native` lists. A host
 * with no hardware encoder sends AV1 from libaom to every guest, its one
 * software encoder since `openh264` went. H.264 never does: only a hardware
 * encoder makes it, every `WebView` on the native path decodes it, and the
 * worker no longer can.
 */
export function needsWorker(codec: WireCodec, native: readonly WireCodec[]): boolean {
  return codec !== WireCodec.H264 && !native.includes(codec);
}

/**
 * The `VideoDecoder` config string for `codec`, given the keyframe that is
 * about to configure a decoder for it (ADR 0067).
 *
 * H.264 alone reads its profile out of the stream (see {@link avcCodecString}):
 * its encoder can pick High, Main or Baseline depending on what the host's
 * hardware gives, so nothing else can name the right string. The other three
 * have exactly one fixed {@link OPTIONAL_CODEC_CONFIGS} entry each, and
 * `keyframe.data` is deliberately not looked at for them — an AV1 stream is
 * OBUs rather than Annex-B NAL units, so the H.264 walk would find start
 * codes wherever the byte pattern happened to produce them (ADR 0069).
 */
export function configStringFor(codec: WireCodec, keyframe: ChunkFrame): string | null {
  if (codec === WireCodec.H264) {
    return avcCodecString(keyframe.data);
  }
  return OPTIONAL_CODEC_CONFIGS[codec] ?? null;
}

/**
 * Turns the host's bitstream into pictures on `canvas`.
 *
 * Configured lazily from the first intra frame, because that is the first
 * moment the stream says what it is (see {@link avcCodecString}), and reset
 * whenever the stream breaks. Frames before the first intra frame are
 * discarded rather than fed to the decoder: they reference pictures this
 * process never had.
 */
export class NativeDecoder {
  readonly #canvas: HTMLCanvasElement;
  readonly #onResize: (width: number, height: number) => void;
  /** Times each frame from `decode` to its picture, for the statistics overlay. */
  readonly #meter: DecodeTimer | null;
  #context: CanvasRenderingContext2D | null = null;
  #decoder: VideoDecoder | null = null;
  /** Set by the decoder's own error callback, read after the next batch. */
  #broken = false;
  #painted = false;
  /**
   * The codec the current decoder (if any) was configured for (ADR 0067).
   * `null` until the first successful {@link NativeDecoder.#configure} call,
   * so the very first keyframe of a session is never mistaken for a change.
   */
  #codec: WireCodec | null = null;

  constructor(
    canvas: HTMLCanvasElement,
    onResize: (width: number, height: number) => void,
    meter: DecodeTimer | null = null,
  ) {
    this.#canvas = canvas;
    this.#onResize = onResize;
    this.#meter = meter;
  }

  /** Whether a picture has ever been painted. */
  get painted(): boolean {
    return this.#painted;
  }

  /**
   * Drops the decoder. The next intra frame builds a new one.
   *
   * Called on a desync and on a decode error, and it is deliberately the
   * whole object rather than `VideoDecoder.reset()`: a stream that was
   * redialled may come back at a different resolution or profile, and
   * reconfiguring covers that where a reset does not.
   */
  reset(): void {
    const decoder = this.#decoder;
    this.#decoder = null;
    this.#broken = false;
    this.#meter?.reset();
    if (!decoder) {
      return;
    }
    try {
      if (decoder.state !== 'closed') {
        decoder.close();
      }
    } catch {
      // Already gone; nothing to release.
    }
  }

  /** Releases the decoder for good. */
  close(): void {
    this.reset();
  }

  /**
   * Feeds one batch of frames, encoded with `codec`, and says what the window
   * owes the host.
   *
   * Frames go in as they come: `VideoDecoder.decode` is asynchronous and the
   * pictures come back on the output callback, so this returns long before
   * anything is on screen. Painting from the callback rather than from here
   * is what keeps the decode off the critical path.
   *
   * A mid-session codec change is not a supported transition (ADR 0067): the
   * decoder holds state for the codec it was configured with, so a `codec`
   * that differs from the last call's gets the same treatment as
   * `CHUNK_FLAG_DESYNC` — thrown away and rebuilt from the next intra frame.
   */
  push(frames: readonly ChunkFrame[], codec: WireCodec): DecodeOutcome {
    if (this.#codec !== null && this.#codec !== codec) {
      this.reset();
    }
    this.#codec = codec;
    let needKeyframe = false;
    for (const frame of frames) {
      if (!this.#decoder) {
        if (!frame.keyframe) {
          // Nothing to decode this against.
          needKeyframe = true;
          continue;
        }
        if (!this.#configure(frame)) {
          needKeyframe = true;
          continue;
        }
      }
      if (!this.#decode(frame)) {
        needKeyframe = true;
      }
    }
    if (this.#broken) {
      this.reset();
      needKeyframe = true;
    }
    return { painted: this.#painted, needKeyframe };
  }

  /** Builds a decoder for the stream this keyframe describes. */
  #configure(keyframe: ChunkFrame): boolean {
    const codec = configStringFor(this.#codec ?? WireCodec.H264, keyframe);
    if (!codec) {
      // A keyframe with no SPS in it is one the host split differently than
      // this expects; the next one will carry it.
      return false;
    }
    try {
      const decoder = new VideoDecoder({
        output: (frame) => this.#paint(frame),
        error: () => {
          this.#broken = true;
        },
      });
      decoder.configure({
        codec,
        // The whole point: no reordering window, emit each picture as soon as
        // it is decoded rather than waiting to see whether a later one comes
        // first. There are no B-frames in this stream (the host disables
        // them), so nothing is lost and a frame of latency is saved.
        optimizeForLatency: true,
      });
      this.#decoder = decoder;
      return true;
    } catch {
      return false;
    }
  }

  #decode(frame: ChunkFrame): boolean {
    const decoder = this.#decoder;
    if (!decoder || decoder.state !== 'configured') {
      return false;
    }
    try {
      this.#meter?.submitted(frame.timestampUs, performance.now());
      decoder.decode(
        new EncodedVideoChunk({
          type: frame.keyframe ? 'key' : 'delta',
          timestamp: frame.timestampUs,
          data: frame.data,
        }),
      );
      return true;
    } catch {
      this.#broken = true;
      return false;
    }
  }

  /**
   * Draws one decoded picture and releases it.
   *
   * `drawImage` of a `VideoFrame`, not `putImageData` of a pixel buffer: the
   * frame can still be in GPU memory at this point and this is the path that
   * lets it stay there. `desynchronized` asks the compositor for the
   * low-latency canvas path, which is exactly what a remote desktop wants and
   * exactly what a document does not.
   */
  #paint(frame: VideoFrame): void {
    this.#meter?.decoded(frame.timestamp, performance.now());
    try {
      const width = frame.displayWidth;
      const height = frame.displayHeight;
      if (width === 0 || height === 0) {
        return;
      }
      if (this.#canvas.width !== width || this.#canvas.height !== height) {
        this.#canvas.width = width;
        this.#canvas.height = height;
        this.#onResize(width, height);
      }
      this.#context ??= this.#canvas.getContext('2d', {
        alpha: false,
        desynchronized: true,
      });
      this.#context?.drawImage(frame, 0, 0);
      this.#painted = true;
    } finally {
      frame.close();
    }
  }
}
