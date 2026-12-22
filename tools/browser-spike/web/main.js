// The page around the wasm guest (plan batch 10, ADR 0200): decodes with
// WebCodecs, draws, and measures. The invite code is in the fragment, which is
// never sent to a server: index.html#code=lumepeer1:...&secs=40
import init, { connect } from './pkg/browser_spike_guest.js';

const params = new URLSearchParams(location.hash.slice(1));
const seconds = Number(params.get('secs') ?? 40);
const log = document.querySelector('#log');
const canvas = document.querySelector('#screen');
const context = canvas.getContext('2d');
const line = (text) => {
  log.textContent += `${text}\n`;
  console.log(text);
};

// The strings the product's own window uses (view-decoder.ts).
const OPTIONAL = { av1: 'av01.0.09M.08', h265: 'hev1.1.6.L153.B0' };
const decodes = async (codec) =>
  (await VideoDecoder.isConfigSupported({ codec, optimizeForLatency: true })).supported === true;

/** `avc1.PPCCLL` from the stream's own SPS. */
function avcString(data) {
  for (let i = 0; i + 6 < data.length; i++) {
    if (data[i] === 0 && data[i + 1] === 0 && data[i + 2] === 1 && (data[i + 3] & 0x1f) === 7) {
      const hex = [...data.slice(i + 4, i + 7)].map((b) => b.toString(16).padStart(2, '0')).join('');
      return `avc1.${hex}`;
    }
  }
  return null;
}

let codec = 0; // the wire's byte: 0 H.264, 1 AV1, others as the host says
let guest = null;
let decoder = null;
let shown = 0;
let failures = 0;
const arrived = new Map(); // timestamp -> when its bytes were whole
const decodeMs = [];
const sent = new Map(); // a pointer move's count -> when it was sent
const toArrival = [];
const toScreen = [];

function drawn(frame) {
  const now = performance.now();
  if (canvas.width !== frame.displayWidth || canvas.height !== frame.displayHeight) {
    canvas.width = frame.displayWidth;
    canvas.height = frame.displayHeight;
  }
  context.drawImage(frame, 0, 0);
  const at = arrived.get(frame.timestamp);
  arrived.delete(frame.timestamp);
  if (at !== undefined) decodeMs.push(now - at);
  const move = sent.get(frame.timestamp % 1000);
  if (move && !move.shown) {
    move.shown = true;
    toScreen.push(now - move.at);
  }
  frame.close();
  shown += 1;
}

function configure(keyframe) {
  const name = codec === 0 ? avcString(keyframe) : params.get('config') ?? OPTIONAL[codecName];
  if (!name) return false;
  decoder = new VideoDecoder({
    output: drawn,
    error: (error) => {
      failures += 1;
      line(`decoder: ${error.message}`);
      decoder = null;
      guest?.keyframe();
    },
  });
  decoder.configure({ codec: name, optimizeForLatency: true });
  line(`decoding ${name}`);
  return true;
}

let codecName = 'av1';
function onFrame(keyframe, timestamp, data) {
  const now = performance.now();
  const move = sent.get(timestamp % 1000);
  if (move && !move.arrived) {
    move.arrived = true;
    toArrival.push(now - move.at);
  }
  if (!decoder && !(keyframe && configure(data))) return;
  arrived.set(timestamp, now);
  decoder.decode(new EncodedVideoChunk({ type: keyframe ? 'key' : 'delta', timestamp, data }));
}

const percentile = (values, share) => {
  const sorted = [...values].sort((a, b) => a - b);
  return sorted.length ? Math.round(sorted[Math.round((sorted.length - 1) * share)]) : null;
};

window.spike = (async () => {
  await init();
  const av1 = params.get('av1') !== '0' && (await decodes(OPTIONAL.av1));
  const h265 = params.get('h265') !== '0' && (await decodes(OPTIONAL.h265));
  line(`this browser decodes av1 ${av1}, h265 ${h265}`);
  guest = await connect(
    params.get('code'),
    av1,
    h265,
    params.get('stream') === '1',
    60,
    onFrame,
    (what, detail) => {
      line(`${what}: ${detail}`);
      if (what === 'codec') {
        codec = Number(detail);
        codecName = codec === 1 ? 'av1' : 'h265';
      }
    },
  );

  const rows = [];
  let before = [0, 0];
  let next = 1;
  const started = performance.now();
  while (performance.now() - started < seconds * 1000) {
    for (let i = 0; i < 4; i++) {
      if (shown > 0) {
        sent.set(next, { at: performance.now() });
        guest.pointer(next, 0, next);
        next += 1;
      }
      await new Promise((resolve) => setTimeout(resolve, 250));
    }
    const stats = guest.stats();
    rows.push({ fps: stats[0] - before[0], kbps: ((stats[1] - before[1]) * 8) / 1000, stats });
    before = stats;
  }
  // From five seconds after the first picture: the controller finds the link
  // first.
  const first = rows.findIndex((row) => row.fps > 0);
  const steady = first < 0 ? [] : rows.slice(first + 5);
  const mean = (pick) => steady.reduce((sum, row) => sum + pick(row), 0) / Math.max(1, steady.length);
  const last = rows.at(-1).stats;
  const result = {
    fps: Number(mean((r) => r.fps).toFixed(1)),
    kbps: Math.round(mean((r) => r.kbps)),
    shown,
    failures,
    inputToArrival: [percentile(toArrival, 0.5), percentile(toArrival, 0.9), toArrival.length],
    inputToScreen: [percentile(toScreen, 0.5), percentile(toScreen, 0.9), toScreen.length],
    decode: [percentile(decodeMs, 0.5), percentile(decodeMs, 0.9)],
    framesLost: last[2],
    shardsRebuilt: last[3],
    onDatagrams: last[4] === 1,
    rtt: Math.round(last[5]),
    maxDatagram: last[6],
  };
  line(JSON.stringify(result));
  await guest.close();
  return result;
})().catch((error) => {
  line(`failed: ${error?.message ?? error}`);
  return { error: String(error?.message ?? error) };
});
