import { describe, expect, it, vi } from 'vitest';

import {
  avcCodecString,
  CHUNK_FRAME_HEADER_BYTES,
  CHUNK_RESPONSE_HEADER_BYTES,
  configStringFor,
  decodeViewChunk,
  NativeDecoder,
  nativeDecodingAvailable,
  needsWorker,
  supportedOptionalCodecs,
  WireCodec,
} from './view-decoder';

/**
 * Builds the bytes `view_next_chunk` would return. Mirrors
 * `encode_chunk_response`. `codec` defaults to H.264 (0), the byte a
 * zero-initialized `ArrayBuffer` already carries, so existing callers that do
 * not care about it need no change.
 */
function chunkResponse(
  status: number,
  flags: number,
  frames: readonly { keyframe: boolean; timestampUs: number; data: number[] }[],
  codec: number = WireCodec.H264,
): ArrayBuffer {
  const size =
    CHUNK_RESPONSE_HEADER_BYTES +
    frames.reduce((total, f) => total + CHUNK_FRAME_HEADER_BYTES + f.data.length, 0);
  const buffer = new ArrayBuffer(size);
  const view = new DataView(buffer);
  const bytes = new Uint8Array(buffer);
  view.setUint8(0, status);
  view.setUint8(1, flags);
  view.setUint16(2, frames.length, true);
  view.setUint8(8, codec);
  let at = CHUNK_RESPONSE_HEADER_BYTES;
  for (const frame of frames) {
    view.setUint8(at, frame.keyframe ? 1 : 0);
    view.setBigUint64(at + 1, BigInt(frame.timestampUs), true);
    view.setUint32(at + 9, frame.data.length, true);
    bytes.set(frame.data, at + CHUNK_FRAME_HEADER_BYTES);
    at += CHUNK_FRAME_HEADER_BYTES + frame.data.length;
  }
  return buffer;
}

describe('decodeViewChunk', () => {
  it('reads every frame in the order the host produced them', () => {
    const chunk = decodeViewChunk(
      chunkResponse(1, 0b01, [
        { keyframe: true, timestampUs: 1_000, data: [1, 2, 3] },
        { keyframe: false, timestampUs: 2_000, data: [4, 5] },
      ]),
    );
    expect(chunk.status).toBe('live');
    expect(chunk.input).toBe(true);
    expect(chunk.recording).toBe(false);
    expect(chunk.desync).toBe(false);
    expect(chunk.frames.map((f) => f.timestampUs)).toEqual([1_000, 2_000]);
    expect(chunk.frames[0]?.keyframe).toBe(true);
    expect(Array.from(chunk.frames[1]?.data ?? [])).toEqual([4, 5]);
  });

  it('carries the status and the live grant even with no frames in it', () => {
    // A still screen is exactly when a lowered grant has to reach the window,
    // and there is no picture to carry it.
    const chunk = decodeViewChunk(chunkResponse(6, 0b10, []));
    expect(chunk.status).toBe('secure-desktop');
    expect(chunk.input).toBe(false);
    expect(chunk.recording).toBe(true);
    expect(chunk.frames).toEqual([]);
  });

  it('reports a broken stream so the decoder is reset before the next frame', () => {
    expect(decodeViewChunk(chunkResponse(1, 0b100, [])).desync).toBe(true);
  });

  it("says when the host's sound has arrived, apart from every other flag (ADR 0171)", () => {
    expect(decodeViewChunk(chunkResponse(1, 0b100, [])).audio).toBe(false);
    const heard = decodeViewChunk(chunkResponse(1, 0b1000, []));
    expect(heard.audio).toBe(true);
    expect(heard.desync).toBe(false);
  });

  it('refuses a response that claims more frames than it carries', () => {
    const buffer = chunkResponse(1, 0, [{ keyframe: true, timestampUs: 0, data: [1] }]);
    new DataView(buffer).setUint16(2, 4, true);
    expect(() => decodeViewChunk(buffer)).toThrow();
  });

  it('refuses a frame whose length runs past the response', () => {
    const buffer = chunkResponse(1, 0, [{ keyframe: true, timestampUs: 0, data: [1, 2] }]);
    new DataView(buffer).setUint32(CHUNK_RESPONSE_HEADER_BYTES + 9, 4096, true);
    expect(() => decodeViewChunk(buffer)).toThrow();
  });

  it('defaults to H.264 when the host never negotiated a codec', () => {
    expect(decodeViewChunk(chunkResponse(1, 0, [])).codec).toBe(WireCodec.H264);
  });

  it('reads every assigned codec byte (ADR 0067)', () => {
    for (const codec of [WireCodec.H264, WireCodec.Av1, WireCodec.Vp9]) {
      expect(decodeViewChunk(chunkResponse(1, 0, [], codec)).codec).toBe(codec);
    }
  });

  it('takes the keyframe flag from the header, never from the bitstream (ADR 0069)', () => {
    // The AV1 stream a host produces is a sequence of OBUs, not Annex-B NAL
    // units, so nothing on this side could derive "is this a random access
    // point" from the bytes even if it wanted to. It does not want to: the
    // host already knows, and says so in the frame header. These two payloads
    // are chosen to be wrong in both directions if anything ever looked —
    // the first is a real AV1 keyframe temporal unit with no start code in
    // it, the second carries the exact byte pattern of an Annex-B IDR.
    const av1Keyframe = [0x12, 0x00, 0x0a, 0x01, 0x00];
    const looksLikeAnIdr = [0x00, 0x00, 0x00, 0x01, 0x65, 0xaa];
    const chunk = decodeViewChunk(
      chunkResponse(
        1,
        0,
        [
          { keyframe: true, timestampUs: 0, data: av1Keyframe },
          { keyframe: false, timestampUs: 33, data: looksLikeAnIdr },
        ],
        WireCodec.Av1,
      ),
    );
    expect(chunk.codec).toBe(WireCodec.Av1);
    expect(chunk.frames.map((f) => f.keyframe)).toEqual([true, false]);
  });

  it('refuses a codec byte it has no name for, rather than guessing', () => {
    expect(() => decodeViewChunk(chunkResponse(1, 0, [], 200))).toThrow();
  });

  it('refuses a status byte it has no name for', () => {
    expect(() => decodeViewChunk(chunkResponse(200, 0, []))).toThrow();
  });

  it('refuses a response too short to hold its own header', () => {
    expect(() => decodeViewChunk(new ArrayBuffer(3))).toThrow();
  });
});

describe('avcCodecString', () => {
  /** An Annex-B buffer with one SPS NAL carrying `profile`/`flags`/`level`. */
  function withSps(profile: number, flags: number, level: number, startCode: number[]): Uint8Array {
    return new Uint8Array([...startCode, 0x67, profile, flags, level, 0x00]);
  }

  it('reads the profile, constraint flags and level out of the sequence parameter set', () => {
    // 0x64 High, no constraint flags, level 4.0 — what the host asks its
    // hardware encoder for.
    expect(avcCodecString(withSps(0x64, 0x00, 0x28, [0, 0, 0, 1]))).toBe('avc1.640028');
  });

  it('finds the parameter set behind a three-byte start code too', () => {
    expect(avcCodecString(withSps(0x42, 0xe0, 0x1e, [0, 0, 1]))).toBe('avc1.42e01e');
  });

  it('finds the parameter set when an access unit delimiter comes first', () => {
    const stream = new Uint8Array([
      0, 0, 0, 1, 0x09, 0x10, // access unit delimiter
      0, 0, 0, 1, 0x67, 0x4d, 0x40, 0x1f, 0x00,
    ]);
    expect(avcCodecString(stream)).toBe('avc1.4d401f');
  });

  it('answers nothing for a buffer with no parameter set, rather than guessing', () => {
    // Configuring the decoder for a profile the stream is not in either
    // fails outright or decodes wrongly, so a guess is worse than waiting
    // for the next keyframe.
    expect(avcCodecString(new Uint8Array([0, 0, 0, 1, 0x41, 0x9a, 0x00]))).toBeNull();
    expect(avcCodecString(new Uint8Array([]))).toBeNull();
  });

  it('answers nothing for a parameter set that is cut off', () => {
    expect(avcCodecString(new Uint8Array([0, 0, 0, 1, 0x67, 0x64]))).toBeNull();
  });
});

describe('nativeDecodingAvailable', () => {
  it('says no when this WebView has no VideoDecoder at all', async () => {
    // jsdom has none, which is the same answer WebKitGTK gives on a machine
    // whose version predates WebCodecs — and the case the RGBA fallback
    // exists for.
    expect(typeof (globalThis as { VideoDecoder?: unknown }).VideoDecoder).toBe('undefined');
    await expect(nativeDecodingAvailable()).resolves.toBe(false);
  });

  it('says no when the decoder refuses H.264 rather than throwing at it', async () => {
    const scope = globalThis as { VideoDecoder?: unknown };
    scope.VideoDecoder = { isConfigSupported: () => Promise.resolve({ supported: false }) };
    try {
      await expect(nativeDecodingAvailable()).resolves.toBe(false);
    } finally {
      delete scope.VideoDecoder;
    }
  });

  it('says yes when the decoder accepts the configuration', async () => {
    const scope = globalThis as { VideoDecoder?: unknown };
    scope.VideoDecoder = { isConfigSupported: () => Promise.resolve({ supported: true }) };
    try {
      await expect(nativeDecodingAvailable()).resolves.toBe(true);
    } finally {
      delete scope.VideoDecoder;
    }
  });
});

describe('configStringFor', () => {
  const keyframe = (data: number[]) => ({ keyframe: true, timestampUs: 0, data: new Uint8Array(data) });

  it('reads H.264 out of the stream itself, exactly like avcCodecString', () => {
    const sps = [0, 0, 0, 1, 0x67, 0x64, 0x00, 0x28, 0x00];
    expect(configStringFor(WireCodec.H264, keyframe(sps))).toBe(avcCodecString(new Uint8Array(sps)));
  });

  it('answers a fixed config string for each optional codec (ADR 0067)', () => {
    // None of the three reads a profile out of the stream — AV1 because its
    // profile lives in a sequence header OBU and the host only ever produces
    // Main 8-bit, the other two because nothing encodes them yet (batches
    // 08/09). The frame's own bytes are irrelevant to the answer.
    const frame = keyframe([0xff]);
    expect(configStringFor(WireCodec.Av1, frame)).toBe('av01.0.09M.08');
    expect(configStringFor(WireCodec.Vp9, frame)).toBe('vp09.00.10.08');
    expect(configStringFor(WireCodec.H265, frame)).toBe('hev1.1.6.L153.B0');
  });

  it('names AV1 level 4.1, the level its comment promises (ADR 0141)', () => {
    // `av01.P.LLT.DD`: LL is seq_level_idx, and level X.Y is
    // idx = (X - 2) * 4 + Y. The string used to say 05 — level 3.1, which
    // covers 1280x720 and nothing larger — under a comment that said 4.1.
    const level = configStringFor(WireCodec.Av1, keyframe([0xff]))?.split('.')[2];
    expect(level).toBe('09M');
    const index = Number.parseInt(level?.slice(0, 2) ?? '', 10);
    expect(`${2 + (index >> 2)}.${index & 3}`).toBe('4.1');
  });

  it('never walks an AV1 temporal unit as if it were Annex-B (ADR 0069)', () => {
    // A real AV1 keyframe temporal unit: OBU_TEMPORAL_DELIMITER then
    // OBU_SEQUENCE_HEADER. It carries no Annex-B start code and no SPS, so a
    // path that fell back to avcCodecString would answer null and the window
    // would sit waiting for a keyframe that already arrived.
    const temporalUnit = keyframe([0x12, 0x00, 0x0a, 0x01, 0x00]);
    expect(configStringFor(WireCodec.Av1, temporalUnit)).toBe('av01.0.09M.08');
    expect(avcCodecString(temporalUnit.data)).toBeNull();

    // And the reverse: a buffer that does contain a start code must not make
    // the AV1 answer any different, because the answer never looks.
    const looksLikeAnnexB = keyframe([0, 0, 0, 1, 0x67, 0x64, 0x00, 0x28, 0x00]);
    expect(configStringFor(WireCodec.Av1, looksLikeAnnexB)).toBe('av01.0.09M.08');
  });

  it('answers nothing for a codec byte it has no config for, rather than guessing', () => {
    expect(configStringFor(99 as WireCodec, keyframe([0]))).toBeNull();
  });
});

describe('needsWorker', () => {
  it('sends AV1 the WebView cannot decode to the worker (ADR 0162)', () => {
    expect(needsWorker(WireCodec.Av1, [])).toBe(true);
    expect(needsWorker(WireCodec.Av1, [WireCodec.Vp9])).toBe(true);
  });

  it('keeps AV1 the WebView decodes, and H.264 always, in the WebView', () => {
    expect(needsWorker(WireCodec.Av1, [WireCodec.Av1])).toBe(false);
    expect(needsWorker(WireCodec.H264, [])).toBe(false);
  });

  it('never sends H.265 to the worker, which cannot decode it (ADR 0190)', () => {
    expect(needsWorker(WireCodec.H265, [])).toBe(false);
  });
});

describe('supportedOptionalCodecs', () => {
  it('answers nothing when this WebView has no VideoDecoder at all', async () => {
    expect(typeof (globalThis as { VideoDecoder?: unknown }).VideoDecoder).toBe('undefined');
    await expect(supportedOptionalCodecs()).resolves.toEqual([]);
  });

  /**
   * A `VideoDecoder` that claims only the AV1 config this module uses, and
   * whose decode either produces a picture or fails, as `decodes` says.
   */
  function fakeDecoder(
    decodes: boolean,
    afterMs = 0,
  ): { asked: string[]; restore: () => void } {
    const asked: string[] = [];
    const scope = globalThis as { VideoDecoder?: unknown; EncodedVideoChunk?: unknown };
    scope.VideoDecoder = class {
      state = 'unconfigured';
      readonly #init: { output: (frame: { close(): void }) => void; error: (e: Error) => void };
      static isConfigSupported(config: { codec: string }) {
        asked.push(config.codec);
        // Only the AV1 config this module uses is "supported" here, so a
        // table that assumed every codec is available would be caught by
        // the exact set asserted on.
        return Promise.resolve({ supported: config.codec === 'av01.0.09M.08' });
      }
      constructor(init: { output: (frame: { close(): void }) => void; error: (e: Error) => void }) {
        this.#init = init;
      }
      configure() {
        this.state = 'configured';
      }
      decode() {
        if (afterMs > 0) {
          setTimeout(() => this.#init.output({ close() {} }), afterMs);
        } else if (decodes) {
          this.#init.output({ close() {} });
        } else {
          this.#init.error(new Error('EncodingError: Decode error'));
        }
      }
      flush() {
        return decodes ? Promise.resolve() : Promise.reject(new Error('Decode error'));
      }
      close() {
        this.state = 'closed';
      }
    };
    scope.EncodedVideoChunk = class {
      constructor(init: Record<string, unknown>) {
        Object.assign(this, init);
      }
    };
    return {
      asked,
      restore: () => {
        delete scope.VideoDecoder;
        delete scope.EncodedVideoChunk;
      },
    };
  }

  it('does not even probe H.265 when it is switched off (ADR 0190)', async () => {
    const { asked, restore } = fakeDecoder(true);
    try {
      await expect(supportedOptionalCodecs({ h265: false })).resolves.toEqual([WireCodec.Av1]);
      expect(asked).toEqual(['av01.0.09M.08', 'vp09.00.10.08']);
    } finally {
      restore();
    }
  });

  it('asks the browser once per optional codec, never a table of assumptions', async () => {
    const { asked, restore } = fakeDecoder(true);
    try {
      await expect(supportedOptionalCodecs()).resolves.toEqual([WireCodec.Av1]);
      expect(asked).toEqual(['av01.0.09M.08', 'hev1.1.6.L153.B0', 'vp09.00.10.08']);
    } finally {
      restore();
    }
  });

  it('leaves out a codec the browser claims but cannot decode a key frame of', async () => {
    // WebKitGTK on Debian 13 answers yes for AV1 and then fails every frame.
    const { restore } = fakeDecoder(false);
    try {
      await expect(supportedOptionalCodecs()).resolves.toEqual([]);
    } finally {
      restore();
    }
  });

  it('waits for a hardware decoder that starts slowly, and not for ever (ADR 0190)', async () => {
    vi.useFakeTimers();
    try {
      for (const [afterMs, expected] of [
        [5_000, [WireCodec.Av1]],
        [60_000, []],
      ] as const) {
        const { restore } = fakeDecoder(true, afterMs);
        try {
          const answer = supportedOptionalCodecs();
          await vi.advanceTimersByTimeAsync(20_000);
          await expect(answer).resolves.toEqual(expected);
        } finally {
          restore();
        }
      }
    } finally {
      vi.useRealTimers();
    }
  });

  it('treats a throwing probe as unsupported rather than failing the whole call', async () => {
    const scope = globalThis as { VideoDecoder?: unknown };
    scope.VideoDecoder = {
      isConfigSupported: () => Promise.reject(new Error('not implemented')),
    };
    try {
      await expect(supportedOptionalCodecs()).resolves.toEqual([]);
    } finally {
      delete scope.VideoDecoder;
    }
  });
});

/** VPS, SPS and PPS of a 1920x1080 stream from an AMD H.265 encoder. */
const H265_1080P_HEAD = [
  0x00, 0x00, 0x00, 0x01, 0x40, 0x01, 0x0c, 0x01, 0xff, 0xff, 0x01, 0x60, 0x00, 0x00, 0x03, 0x00,
  0xb0, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x78, 0x2c, 0x09, 0x00, 0x00, 0x00, 0x01, 0x42,
  0x01, 0x01, 0x01, 0x60, 0x00, 0x00, 0x03, 0x00, 0xb0, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00,
  0x78, 0xa0, 0x03, 0xc0, 0x80, 0x11, 0x07, 0xcb, 0xcb, 0x92, 0x42, 0x95, 0x92, 0xe3, 0xff, 0x00,
  0x01, 0x00, 0x01, 0x6a, 0x00, 0x02, 0x04, 0x08, 0x00, 0x00, 0x03, 0x00, 0x08, 0x00, 0x00, 0x03,
  0x01, 0xe6, 0x20, 0x00, 0x00, 0x00, 0x01, 0x44, 0x01, 0xe0, 0xf3, 0xc0, 0x4c, 0x90,
];

/** The SPS of an H.265 stream of this size, no further than the size itself. */
function h265Head(width: number, height: number): number[] {
  const ue = (value: number) => {
    const bits = (value + 1).toString(2);
    return '0'.repeat(bits.length - 1) + bits;
  };
  // Parameter set id, no sub-layers, nesting; the profile, tier and level;
  // sequence id, 4:2:0, the size and no conformance window.
  const sps = `00000001${'1'.repeat(96)}${ue(0)}${ue(1)}${ue(width)}${ue(height)}0`;
  const bytes = sps.match(/.{1,8}/g)?.map((byte) => parseInt(byte.padEnd(8, '1'), 2)) ?? [];
  return [0x00, 0x00, 0x00, 0x01, 0x42, 0x01, ...bytes];
}

describe('NativeDecoder configuration', () => {
  /** Records every `configure()` the decoder is given. */
  function captureConfigs(): { configs: Record<string, unknown>[]; restore: () => void } {
    const configs: Record<string, unknown>[] = [];
    const scope = globalThis as { VideoDecoder?: unknown; EncodedVideoChunk?: unknown };
    scope.VideoDecoder = class {
      state = 'unconfigured';
      constructor(_init: unknown) {}
      configure(config: Record<string, unknown>) {
        configs.push(config);
        this.state = 'configured';
      }
      decode(_chunk: unknown) {}
      close() {}
    };
    scope.EncodedVideoChunk = class {
      constructor(init: Record<string, unknown>) {
        Object.assign(this, init);
      }
    };
    return {
      configs,
      restore: () => {
        delete scope.VideoDecoder;
        delete scope.EncodedVideoChunk;
      },
    };
  }

  const keyframe = (data: number[]) => ({ keyframe: true, timestampUs: 0, data: new Uint8Array(data) });

  it('pairs the av01 string with an OBU stream by sending no description (ADR 0069)', () => {
    // The one claim the AV1 path rests on: a temporal unit carries its own
    // sequence header, and WebCodecs reads a configuration with no
    // `description` as exactly that. A `description` here would promise an
    // out-of-band AV1CodecConfigurationRecord the host never sends, and the
    // decoder would fail on every picture rather than refuse the config.
    const { configs, restore } = captureConfigs();
    try {
      const decoder = new NativeDecoder(document.createElement('canvas'), () => {});
      // A temporal delimiter OBU followed by a sequence header OBU.
      decoder.push([keyframe([0x12, 0x00, 0x0a, 0x01, 0x00])], WireCodec.Av1);
      expect(configs).toHaveLength(1);
      expect(configs[0]?.codec).toBe('av01.0.09M.08');
      expect(configs[0]).not.toHaveProperty('description');
    } finally {
      restore();
    }
  });

  it('tells the decoder the size an H.265 stream declares (ADR 0190)', () => {
    // Without it WebView2 cropped a 1920x1080 picture to 1280x720.
    const { configs, restore } = captureConfigs();
    try {
      const decoder = new NativeDecoder(document.createElement('canvas'), () => {});
      const first = decoder.push([keyframe(H265_1080P_HEAD)], WireCodec.H265);
      expect(first.needKeyframe).toBe(false);
      expect(configs[0]).toMatchObject({
        codec: 'hev1.1.6.L153.B0',
        codedWidth: 1920,
        codedHeight: 1080,
      });
      expect(configs[0]).not.toHaveProperty('description');
    } finally {
      restore();
    }
  });

  it('rebuilds the decoder when an H.265 stream changes its size', () => {
    // The host switched its resolution or the guest another monitor: a decoder
    // told the first size kept painting in it.
    const { configs, restore } = captureConfigs();
    try {
      const decoder = new NativeDecoder(document.createElement('canvas'), () => {});
      decoder.push([keyframe(H265_1080P_HEAD)], WireCodec.H265);
      const changed = decoder.push([keyframe(h265Head(1368, 912))], WireCodec.H265);
      expect(changed.needKeyframe).toBe(false);
      expect(configs).toHaveLength(2);
      expect(configs[1]).toMatchObject({ codedWidth: 1368, codedHeight: 912 });
      decoder.push([keyframe(h265Head(1368, 912))], WireCodec.H265);
      expect(configs).toHaveLength(2);
    } finally {
      restore();
    }
  });

  it('says so when the decoder fails on H.265, so the window can leave it (ADR 0190)', () => {
    const scope = globalThis as { VideoDecoder?: unknown; EncodedVideoChunk?: unknown };
    const fail: ((e: Error) => void)[] = [];
    scope.VideoDecoder = class {
      state = 'unconfigured';
      constructor(init: { error: (e: Error) => void }) {
        fail.push(init.error);
      }
      configure() {
        this.state = 'configured';
      }
      decode() {}
      close() {}
    };
    scope.EncodedVideoChunk = class {
      constructor(init: Record<string, unknown>) {
        Object.assign(this, init);
      }
    };
    try {
      const decoder = new NativeDecoder(document.createElement('canvas'), () => {});
      expect(decoder.push([keyframe(H265_1080P_HEAD)], WireCodec.H265).failed).toBe(false);
      fail[0]?.(new Error('EncodingError: Decode error'));
      const after = decoder.push([], WireCodec.H265);
      expect(after.failed).toBe(true);
      expect(after.needKeyframe).toBe(true);
    } finally {
      delete scope.VideoDecoder;
      delete scope.EncodedVideoChunk;
    }
  });

  /**
   * Pushes a frame every 16 ms for `seconds` through a decoder that takes
   * `decodeMs` for each, one after another. The time of the first batch that
   * said `failed`, or `null`.
   */
  function playThrough(
    codec: WireCodec,
    head: number[],
    decodeMs: (frame: number) => number,
    seconds: number,
    pauseAt: number | null = null,
  ): number | null {
    let now = 0;
    const clock = vi.spyOn(performance, 'now').mockImplementation(() => now);
    const scope = globalThis as { VideoDecoder?: unknown; EncodedVideoChunk?: unknown };
    let due: { at: number; emit: () => void }[] = [];
    let taken = 0;
    scope.VideoDecoder = class {
      state = 'unconfigured';
      #freeAt = 0;
      readonly #output: (frame: unknown) => void;
      constructor(init: { output: (frame: unknown) => void }) {
        this.#output = init.output;
      }
      configure() {
        this.state = 'configured';
      }
      decode(chunk: { timestamp: number }) {
        this.#freeAt = Math.max(this.#freeAt, now) + decodeMs(taken);
        taken += 1;
        const picture = { timestamp: chunk.timestamp, displayWidth: 0, displayHeight: 0, close() {} };
        due.push({ at: this.#freeAt, emit: () => this.#output(picture) });
      }
      close() {}
    };
    scope.EncodedVideoChunk = class {
      constructor(init: Record<string, unknown>) {
        Object.assign(this, init);
      }
    };
    try {
      const decoder = new NativeDecoder(document.createElement('canvas'), () => {});
      for (let frame = 0; frame * 16 < seconds * 1000; frame += 1) {
        now += frame === pauseAt ? 60_000 : 16;
        for (const picture of due.filter((one) => one.at <= now)) {
          picture.emit();
        }
        due = due.filter((one) => one.at > now);
        const chunk = { keyframe: frame === 0, timestampUs: frame * 16_000, data: new Uint8Array(head) };
        if (decoder.push([chunk], codec).failed) {
          return now;
        }
      }
      return null;
    } finally {
      clock.mockRestore();
      delete scope.VideoDecoder;
      delete scope.EncodedVideoChunk;
    }
  }

  it('leaves H.265 when the decoder is slower than the stream (ADR 0190)', () => {
    // 25 ms a picture against one every 16: the delay only grows.
    const at = playThrough(WireCodec.H265, H265_1080P_HEAD, () => 25, 20);
    expect(at).toBeGreaterThan(3000);
    expect(at).toBeLessThan(5000);
  });

  it('keeps H.265 when the decoder starts slowly, stutters or the machine sleeps', () => {
    // The first picture takes a second, the queue behind it is worked off.
    expect(playThrough(WireCodec.H265, H265_1080P_HEAD, (n) => (n === 0 ? 1000 : 2), 20)).toBeNull();
    // Half a second lost every five.
    expect(
      playThrough(WireCodec.H265, H265_1080P_HEAD, (n) => (n % 300 === 299 ? 500 : 2), 20),
    ).toBeNull();
    // A minute passes between two batches with a picture still inside.
    expect(playThrough(WireCodec.H265, H265_1080P_HEAD, () => 14, 20, 400)).toBeNull();
  });

  it('leaves a slow H.264 decoder alone: there is no lighter codec to ask for', () => {
    const sps = [0x00, 0x00, 0x00, 0x01, 0x67, 0x64, 0x00, 0x28, 0x00];
    expect(playThrough(WireCodec.H264, sps, () => 25, 20)).toBeNull();
  });

  it('says so when the decoder will not even take the H.265 configuration', () => {
    const scope = globalThis as { VideoDecoder?: unknown; EncodedVideoChunk?: unknown };
    scope.VideoDecoder = class {
      state = 'unconfigured';
      constructor(_init: unknown) {}
      configure() {
        throw new Error('NotSupportedError');
      }
      close() {}
    };
    try {
      const decoder = new NativeDecoder(document.createElement('canvas'), () => {});
      expect(decoder.push([keyframe(H265_1080P_HEAD)], WireCodec.H265).failed).toBe(true);
    } finally {
      delete scope.VideoDecoder;
    }
  });

  it('waits for the next key frame when an H.265 one names no size', () => {
    const { configs, restore } = captureConfigs();
    try {
      const decoder = new NativeDecoder(document.createElement('canvas'), () => {});
      expect(decoder.push([keyframe([0, 0, 0, 1, 0x26, 0x01])], WireCodec.H265).needKeyframe).toBe(true);
      // An SPS cut short answers nothing rather than a made-up size.
      expect(decoder.push([keyframe(H265_1080P_HEAD.slice(0, 40))], WireCodec.H265).needKeyframe).toBe(true);
      expect(configs).toEqual([]);
    } finally {
      restore();
    }
  });

  it('rebuilds the decoder when the negotiated codec changes (ADR 0067)', () => {
    const { configs, restore } = captureConfigs();
    try {
      const decoder = new NativeDecoder(document.createElement('canvas'), () => {});
      decoder.push([keyframe([0x12, 0x00, 0x0a, 0x01, 0x00])], WireCodec.Av1);
      decoder.push([keyframe([0x00, 0x00, 0x00, 0x01, 0x67, 0x64, 0x00, 0x28, 0x00])], WireCodec.H264);
      expect(configs.map((config) => config.codec)).toEqual(['av01.0.09M.08', 'avc1.640028']);
    } finally {
      restore();
    }
  });
});
