// The page half of a streamed player (page-media-player.ts), against a source buffer that holds only so much.
import assert from 'node:assert/strict';
import test from 'node:test';
import vm from 'node:vm';
import { PAGE_MEDIA_SOURCE } from './page-media-player.ts';

const events = () => {
  const listeners = {};
  return {
    addEventListener(type, run) {
      listeners[type] ??= new Set();
      listeners[type].add(run);
    },
    removeEventListener: (type, run) => listeners[type]?.delete(run),
    fire(type) {
      for (const run of [...(listeners[type] ?? [])]) run({ type });
    },
  };
};

/** A source buffer of `room` seconds, held one by one. */
function sourceBuffer(room) {
  const held = new Set();
  const ranges = () => {
    const found = [];
    for (const second of [...held].sort((one, other) => one - other)) {
      if (found.at(-1)?.[1] === second) found.at(-1)[1] = second + 1;
      else found.push([second, second + 1]);
    }
    return found;
  };
  const change = (apply) => {
    buffer.updating = true;
    setImmediate(() => {
      apply();
      buffer.updating = false;
      buffer.fire('updateend');
    });
  };
  const buffer = {
    ...events(),
    updating: false,
    holds: (time) => held.has(Math.floor(time)),
    get buffered() {
      const found = ranges();
      return { length: found.length, start: (index) => found[index][0], end: (index) => found[index][1] };
    },
    appendBuffer({ from, to }) {
      if (held.size + to - from > room) throw Object.assign(new Error('Full.'), { name: 'QuotaExceededError' });
      change(() => {
        for (let second = from; second < to; second += 1) held.add(second);
      });
    },
    remove(from, to) {
      assert.ok(from < to);
      change(() => {
        for (const second of [...held]) if (second >= from && second < to) held.delete(second);
      });
    },
  };
  return buffer;
}

/** A player at `time` of a file of 200 seconds in pieces of 10. */
async function openPlayer({ room, time = 0 }) {
  const player = { ...events(), currentTime: time, currentSrc: 'blob:stream', paused: false, plays: 0 };
  player.play = () => {
    player.plays += 1;
  };
  const buffer = sourceBuffer(room);
  const source = { ...events(), readyState: 'open', addSourceBuffer: () => buffer, endOfStream() {} };
  const request = async (_reference, _signal, _handle, _as, { cursor, time: at }) => {
    const place = cursor ?? Math.floor(at / 10);
    const from = place * 10;
    return { ok: true, next: place < 19 ? place + 1 : null, to: from + 10, body: { from, to: from + 10 } };
  };
  const objectUrl = () => ({ claims: 0, result: Promise.resolve({ url: 'blob:whole' }) });
  const context = vm.createContext({ request, objectUrl, window: {} });
  vm.runInContext(PAGE_MEDIA_SOURCE, context);
  context.feed(player, source, 'clip.mp4', { mime: 'video/mp4', duration: 200 }, 'blob:stream');
  const settle = async () => {
    for (let count = 0; count < 20; count += 1) await new Promise((resolve) => setImmediate(resolve));
  };
  await settle();
  /** The player goes to `to`: by itself, or because it was moved there. */
  const move = async (to, type = 'timeupdate') => {
    player.currentTime = to;
    player.fire(type);
    await settle();
  };
  return { player, move, shows: () => buffer.holds(player.currentTime) };
}

test('a full buffer makes room on the side farther from the place shown, so a video moved back plays on', async () => {
  const { player, move, shows } = await openPlayer({ room: 70, time: 100 });
  for (let time = 101; time < 160; time += 3) await move(time);
  await move(5, 'seeking');
  for (let time = 5; time < 90; time += 3) {
    await move(time);
    assert.ok(shows(), `nothing to show at ${time}`);
  }
  assert.equal(player.src, undefined, 'the stream itself went on');
});

test('a buffer smaller than what is kept behind plays on, and one that takes no piece leaves the file to be read whole', async () => {
  const tight = await openPlayer({ room: 20 });
  for (let time = 0; time < 60; time += 1) {
    await tight.move(time);
    assert.ok(tight.shows(), `nothing to show at ${time}`);
  }
  const { player } = await openPlayer({ room: 5, time: 30 });
  assert.equal(player.src, 'blob:whole');
  player.currentTime = 0;
  player.fire('loadedmetadata');
  assert.deepEqual([player.currentTime, player.plays], [30, 1]);
});
