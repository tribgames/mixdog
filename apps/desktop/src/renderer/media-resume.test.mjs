import assert from 'node:assert/strict';
import test from 'node:test';

import { wireMediaResume } from './media-resume.ts';
import { publishMediaKey, remoteMediaLaneUrl, revokeMediaKey } from './remote-media-lane.ts';

/** A media element as the browser drives it: a new `src` starts a load over at 0, paused. Its methods and `currentTime` are what
 *  any script (the user's controls or the page) can call; `played`, `fail` and the like are the browser's own doing. */
class FakeMedia extends EventTarget {
  constructor(src) {
    super();
    this.src = src;
    this.currentSrc = src;
    this.readyState = 0;
    this.time = 0;
    /** Where a seek asked before the metadata starts the source (the browser's default playback start position). */
    this.startAt = 0;
    /** Where the buffered range around the position ends (none past the position while 0). */
    this.bufferedTo = 0;
    this.duration = Number.NaN;
    this.paused = true;
    this.autoplay = false;
    this.error = null;
    this.loads = 0;
    this.plays = 0;
  }
  getAttribute(name) {
    return name === 'src' ? this.src || null : null;
  }
  get currentTime() {
    return this.time;
  }
  /** A seek, as any script makes one: with metadata it fires `seeking`, and here lands at once; before it, the browser keeps the
   *  position and seeks there once the metadata comes. */
  set currentTime(time) {
    this.time = time;
    if (this.readyState < 1) {
      this.startAt = time;
      return;
    }
    this.emit('seeking');
    this.emit('seeked');
  }
  get buffered() {
    const end = Math.max(this.bufferedTo, this.time);
    return { length: 1, start: () => 0, end: () => end };
  }
  swap(src) {
    this.src = src;
    this.currentSrc = src;
    this.readyState = 0;
    this.time = 0;
    this.startAt = 0;
    this.bufferedTo = 0;
    this.paused = true;
    this.error = null;
    this.emit('emptied');
  }
  play() {
    this.plays += 1;
    if (this.paused) {
      this.paused = false;
      this.emit('play');
    }
    return Promise.resolve();
  }
  pause() {
    if (this.paused) return;
    this.paused = true;
    this.emit('timeupdate');
    this.emit('pause');
  }
  load() {
    this.loads += 1;
    this.readyState = 0;
    this.startAt = 0;
    this.error = null;
    this.emit('emptied');
  }
  /** Its metadata: the container read, nothing decoded or played yet. A start position asked before it is sought now, its
   *  `seeking` after `loadedmetadata`. */
  ready(duration = 120) {
    this.readyState = 1;
    this.duration = duration;
    const start = this.startAt;
    this.startAt = 0;
    if (start > 0) this.time = start;
    this.emit('loadedmetadata');
    if (start <= 0) return;
    this.emit('seeking');
    this.emit('seeked');
  }
  /** Frames decoded and played: time moves on by itself for `seconds` (the user pressing play first if it is paused). */
  played(seconds = 1) {
    if (this.paused) this.play();
    this.readyState = 4;
    this.emit('timeupdate');
    this.time += seconds;
    this.emit('timeupdate');
  }
  at(time) {
    this.time = time;
    this.emit('timeupdate');
  }
  /** The user seeks to `time`; `lands`: its frame is decoded there (false: the read for it failed, and an error follows). */
  seek(time, lands = true) {
    this.time = time;
    this.emit('seeking');
    if (!lands) return;
    this.readyState = Math.max(this.readyState, 2);
    this.emit('seeked');
    this.emit('timeupdate');
  }
  /** The frame where it stands decoded. */
  decoded() {
    this.readyState = Math.max(this.readyState, 2);
    this.emit('loadeddata');
  }
  fail(code) {
    this.error = { code };
    this.emit('error');
  }
  emit(type) {
    this.dispatchEvent(new Event(type));
  }
}

const wire = (node, identity, options = {}) =>
  wireMediaResume(
    node,
    () => identity,
    () => options
  );

/** An element of `identity` playing `src`, at `time`. */
function playing(identity, src, time, options) {
  const node = new FakeMedia(src);
  wire(node, identity, options);
  node.ready();
  node.play();
  node.at(time);
  return node;
}

test('a stream whose session ended waits for the next one; a failure is recovered once, then told until the user acts or it plays on', async () => {
  const [ended, live] = ['G'.repeat(43), 'H'.repeat(43)];
  const url = (sid, asset) =>
    remoteMediaLaneUrl({ base: 'https://relay.test', token: null, sid, supported: true, assetId: asset });
  let renewals = 0;
  let errors = 0;
  const options = {
    renew: () => {
      renewals += 1;
      return Promise.resolve();
    },
    onError: () => {
      errors += 1;
    },
  };
  publishMediaKey(ended, { type: 'secret' });
  publishMediaKey(live, { type: 'secret' });
  try {
    const node = playing('failing', url(ended, 'g'), 7, options);
    revokeMediaKey(ended);
    node.fail(2);
    assert.deepEqual(
      [node.loads, renewals, errors],
      [0, 0, 0],
      'the URL of an ended session is replaced, never retried or told'
    );
    node.swap(url(live, 'g'));
    node.ready();
    assert.equal(node.currentTime, 7);
    node.fail(2);
    assert.deepEqual(
      [node.loads, renewals, errors],
      [1, 0, 0],
      'a stream cut off on a live URL is asked again as it was'
    );
    node.ready();
    node.fail(4);
    assert.deepEqual([renewals, errors], [0, 1], 'recovered once already: the refusal that follows is told');
    node.seek(7);
    node.fail(4);
    assert.deepEqual(
      [renewals, errors],
      [1, 1],
      'after the user sought, a refusal resolves the URL again (a lease that ended)'
    );
    await turn();
    assert.equal(errors, 2, "resolved to the same URL: the failure is the item's own");
    node.fail(4);
    assert.deepEqual([renewals, errors], [1, 3], 'renewed once');
    node.swap(url(live, 'g2'));
    node.ready();
    node.fail(4);
    assert.equal(renewals, 1, 'a new source (its metadata) clears nothing');
    node.swap(url(live, 'g3'));
    node.ready();
    assert.equal(node.paused, false, 'it plays on by itself');
    node.played();
    node.fail(4);
    assert.equal(renewals, 2, 'one that played on past where it failed, unattended, is recovered again');
  } finally {
    revokeMediaKey(live);
  }
});

const turn = () => new Promise((resolve) => setImmediate(resolve));

/** A file whose container reads but whose first frame does not decode: metadata, then a decode error, on every URL. */
test('a file with readable metadata and an undecodable first frame is renewed once, on every replacement URL and element', async () => {
  let renewals = 0;
  let errors = 0;
  let next = 1;
  const nodes = [new FakeMedia('https://relay.test/media/corrupt-0')];
  const options = {
    // The renewal resolves a new URL for the item, on the element shown.
    renew: () => {
      renewals += 1;
      nodes.at(-1).swap(`https://relay.test/media/corrupt-${next++}`);
      return Promise.resolve();
    },
    onError: () => {
      errors += 1;
    },
  };
  wire(nodes[0], 'corrupt', options);
  for (let round = 0; round < 4; round += 1) {
    const node = nodes.at(-1);
    node.ready();
    node.fail(3);
    await turn();
    // The failure shown around the player makes it again, on the URL it had.
    const remade = new FakeMedia(node.src);
    wire(remade, 'corrupt', options);
    nodes.push(remade);
  }
  assert.equal(renewals, 1, 'one renewal for the failure of the resource');
  assert.equal(errors, 3, 'then each failure is told');
});
