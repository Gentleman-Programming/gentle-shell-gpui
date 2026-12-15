// The phone's microphone as it comes, for dictation (voice.js): each
// channel's samples, copied in batches of about 2048 frames, sent to the
// page, which makes them 16 kHz mono. `flush` sends what is held at once,
// then `flushed`.
const BATCH = 2048;

class Capture extends AudioWorkletProcessor {
  constructor() {
    super();
    this.held = [];
    this.frames = 0;
    this.port.onmessage = (event) => {
      if (event.data !== 'flush') return;
      this.send();
      this.port.postMessage('flushed');
    };
  }

  send() {
    if (!this.frames) return;
    const channels = this.held[0].map((_, c) => {
      const out = new Float32Array(this.frames);
      let at = 0;
      for (const block of this.held) {
        out.set(block[c] || block[0], at);
        at += block[0].length;
      }
      return out;
    });
    this.held = [];
    this.frames = 0;
    this.port.postMessage(channels);
  }

  process(inputs) {
    const input = inputs[0];
    if (input && input.length && input[0].length) {
      this.held.push(input.map((channel) => channel.slice()));
      this.frames += input[0].length;
      if (this.frames >= BATCH) this.send();
    }
    return true;
  }
}

registerProcessor('gentle-capture', Capture);
