// Plays decoded sound as it comes, on the browser's audio thread (ADR 0203).
//
// Packets arrive unevenly, so playing starts once a little is held back, and
// what piles up beyond a limit is dropped: sound that lags behind the picture
// for the rest of the session is worse than one gap.

const START_SECS = 0.06;
const LIMIT_SECS = 0.2;

class Playout extends AudioWorkletProcessor {
  constructor() {
    super();
    /** @type {Float32Array[][]} blocks of one array per channel */
    this.blocks = [];
    this.at = 0;
    this.held = 0;
    this.playing = false;
    this.port.onmessage = ({ data }) => {
      this.blocks.push(data);
      this.held += data[0].length;
      if (this.held > LIMIT_SECS * sampleRate) {
        while (this.blocks.length > 1 && this.held > START_SECS * sampleRate) {
          this.drop();
        }
      }
    };
  }

  drop() {
    this.held -= this.blocks.shift()[0].length - this.at;
    this.at = 0;
  }

  process(_inputs, [output]) {
    this.playing = this.held > (this.playing ? 0 : START_SECS * sampleRate);
    for (let filled = 0; this.playing && filled < output[0].length; ) {
      const block = this.blocks[0];
      if (!block) {
        // Ran dry: silence, and a head start again before the next block.
        this.playing = false;
        break;
      }
      const count = Math.min(output[0].length - filled, block[0].length - this.at);
      output.forEach((channel, index) => {
        const source = block[Math.min(index, block.length - 1)];
        channel.set(source.subarray(this.at, this.at + count), filled);
      });
      filled += count;
      this.at += count;
      this.held -= count;
      if (this.at === block[0].length) {
        this.blocks.shift();
        this.at = 0;
      }
    }
    return true;
  }
}

registerProcessor('lumepeer-playout', Playout);
