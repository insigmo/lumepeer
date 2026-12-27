import { describe, expect, it } from 'vitest';

import { InputOrder } from './input-order';

/** A host whose answers come only when the test gives them. */
function slowHost() {
  const sent: string[] = [];
  const answers: { ok: () => void; refuse: () => void }[] = [];
  const order = new InputOrder();
  const say = (what: string) => () => {
    sent.push(what);
    return new Promise<void>((resolve, reject) => {
      answers.push({ ok: resolve, refuse: () => reject(new Error('refused')) });
    });
  };
  const settle = async () => {
    for (let i = 0; i < 5; i += 1) {
      await Promise.resolve();
    }
  };
  return { sent, answers, order, say, settle };
}

describe('InputOrder (ADR 0215)', () => {
  it('holds a release back until its press was answered', async () => {
    const { sent, answers, order, say, settle } = slowHost();
    order.put(say('down'));
    order.put(say('up'));
    await settle();
    expect(sent).toEqual(['down']);
    answers[0]?.ok();
    await settle();
    expect(sent).toEqual(['down', 'up']);
  });

  it('sends only the newest of the moves that waited, and never past a click', async () => {
    const { sent, answers, order, say, settle } = slowHost();
    for (const n of [1, 2, 3]) {
      order.putMove(say(`move ${n}`));
    }
    order.put(say('down'));
    order.putMove(say('move 4'));
    order.putMove(say('move 5'));
    for (let i = 0; i < 4; i += 1) {
      await settle();
      answers[i]?.ok();
    }
    await settle();
    expect(sent).toEqual(['move 1', 'move 3', 'down', 'move 5']);
  });

  it('goes on after a refusal, and after it has run dry', async () => {
    const { sent, answers, order, say, settle } = slowHost();
    order.put(say('down'));
    order.put(say('up'));
    answers[0]?.refuse();
    await settle();
    answers[1]?.ok();
    await settle();
    order.put(say('wheel'));
    await settle();
    expect(sent).toEqual(['down', 'up', 'wheel']);
  });
});
