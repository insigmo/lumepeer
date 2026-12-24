// The host's sound in a browser (ADR 0203): Opus packets through the
// browser's own `AudioDecoder` into a worklet that plays them.

// The format every host encodes (`AUDIO_SAMPLE_RATE_HZ`, `AUDIO_CHANNELS`).
const FORMAT = { codec: 'opus', sampleRate: 48_000, numberOfChannels: 2 } as const;

export class Sound {
  readonly #context: AudioContext;
  readonly #volume: GainNode;
  readonly #playout: Promise<AudioWorkletNode>;
  readonly #onUnsupported: () => void;
  #decoder: AudioDecoder | null = null;
  #unsupported = false;

  /**
   * Made in answer to a click: a browser keeps a page silent that nobody has
   * touched. `onUnsupported` is called once, when there is sound to play and
   * this browser cannot decode it.
   */
  constructor(onUnsupported: () => void) {
    this.#onUnsupported = onUnsupported;
    this.#context = new AudioContext({
      sampleRate: FORMAT.sampleRate,
      latencyHint: 'interactive',
    });
    this.#volume = this.#context.createGain();
    this.#volume.connect(this.#context.destination);
    this.#playout = this.#context.audioWorklet
      .addModule(new URL('./sound-worklet.js', import.meta.url))
      .then(() => {
        const node = new AudioWorkletNode(this.#context, 'lumepeer-playout', {
          numberOfInputs: 0,
          outputChannelCount: [FORMAT.numberOfChannels],
        });
        node.connect(this.#volume);
        return node;
      });
    this.#playout.catch(() => this.#fail());
  }

  /** One packet. An empty one stands for a loss, which is heard as a gap. */
  play(timestampUs: number, packet: Uint8Array<ArrayBuffer>): void {
    if (packet.length === 0 || this.#unsupported) {
      return;
    }
    if (typeof AudioDecoder === 'undefined') {
      this.#fail();
      return;
    }
    try {
      if (!this.#decoder || this.#decoder.state === 'closed') {
        this.#decoder = new AudioDecoder({
          output: (data) => void this.#hand(data),
          error: () => this.#fail(),
        });
        this.#decoder.configure(FORMAT);
      }
      this.#decoder.decode(
        new EncodedAudioChunk({ type: 'key', timestamp: timestampUs, data: packet }),
      );
    } catch {
      this.#fail();
    }
  }

  mute(muted: boolean): void {
    this.#volume.gain.value = muted ? 0 : 1;
  }

  /** Goes on after the browser stopped the page's sound, on a phone say. */
  resume(): void {
    if (this.#context.state !== 'running') {
      this.#context.resume().catch(() => undefined);
    }
  }

  close(): void {
    this.#unsupported = true;
    this.#context.close().catch(() => undefined);
  }

  #fail(): void {
    if (!this.#unsupported) {
      this.#unsupported = true;
      this.#onUnsupported();
    }
  }

  async #hand(data: AudioData): Promise<void> {
    const channels = Array.from({ length: data.numberOfChannels }, (_, planeIndex) => {
      const samples = new Float32Array(data.numberOfFrames);
      data.copyTo(samples, { planeIndex, format: 'f32-planar' });
      return samples;
    });
    data.close();
    // A context the browser holds would collect sound and play it late.
    if (this.#context.state === 'running') {
      const node = await this.#playout;
      node.port.postMessage(
        channels,
        channels.map((samples) => samples.buffer),
      );
    }
  }
}
