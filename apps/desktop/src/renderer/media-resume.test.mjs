import assert from 'node:assert/strict';
import test from 'node:test';

import { mediaRetried, pageMediaPause, pageMediaSeek, wireMediaResume } from './media-resume.ts';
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

/** Runs `step` with the page in the background (hidden, unfocused). */
function away(step) {
  const had = Object.getOwnPropertyDescriptor(globalThis, 'document');
  Object.defineProperty(globalThis, 'document', {
    value: { visibilityState: 'hidden', hasFocus: () => false },
    configurable: true,
    writable: true,
  });
  try {
    step();
  } finally {
    if (had) Object.defineProperty(globalThis, 'document', had);
    else Reflect.deleteProperty(globalThis, 'document');
  }
}

test('a stream replaced on a reconnect goes on from where it was, playing', () => {
  const node = playing('replaced', 'https://relay.test/media/a?sid=1', 42);
  node.swap('https://relay.test/media/a?sid=2');
  assert.equal(node.paused, false, 'the new source is asked for at once');
  node.ready();
  assert.equal(node.currentTime, 42);
  assert.equal(node.paused, false);
});

test('an element made again for the item when the page comes back resumes where the page left it', () => {
  const first = playing('returned', 'https://relay.test/media/b?sid=1', 30);
  // The OS pauses what the page played when it goes away: no choice of the user's.
  away(() => first.pause());
  const next = new FakeMedia('https://relay.test/media/b?sid=2');
  wire(next, 'returned');
  assert.equal(next.plays, 1, 'it was playing: its source is asked for at once');
  next.ready();
  assert.equal(next.currentTime, 30);
  assert.equal(next.paused, false);
});

test('a pause the user made is kept: the position comes back, the playing does not', () => {
  const node = playing('paused', 'https://relay.test/media/c?sid=1', 12);
  node.pause();
  node.swap('https://relay.test/media/c?sid=2');
  node.ready();
  assert.equal(node.currentTime, 12);
  assert.equal(node.paused, true);
  assert.equal(node.plays, 1);
});

test('a new item starts at its beginning, and one that ended starts over', () => {
  const fresh = new FakeMedia('https://relay.test/media/d?sid=1');
  wire(fresh, 'fresh');
  fresh.ready();
  assert.equal(fresh.currentTime, 0);
  assert.equal(fresh.plays, 0);
  const ended = playing('ended', 'https://relay.test/media/e?sid=1', 119);
  ended.emit('ended');
  ended.swap('https://relay.test/media/e?sid=2');
  ended.ready();
  assert.equal(ended.currentTime, 0);
});

test('a position past the new source is not sought', () => {
  const node = playing('shorter', 'https://relay.test/media/f?sid=1', 90);
  node.swap('https://relay.test/media/f?sid=2');
  node.ready(60);
  assert.equal(node.currentTime, 0);
});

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

test('an element made again for an item that failed after its renewal renews nothing; the user playing it renews again', async () => {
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
  const first = new FakeMedia('https://relay.test/media/broken-1');
  wire(first, 'broken', options);
  first.fail(4);
  first.swap('https://relay.test/media/broken-2');
  await turn();
  first.fail(4);
  assert.deepEqual([renewals, errors], [1, 1], 'the renewed URL failing too is told');
  // The failure shown around the player makes it again, on the same URL.
  const again = new FakeMedia('https://relay.test/media/broken-2');
  wire(again, 'broken', options);
  again.fail(4);
  assert.deepEqual([renewals, errors], [1, 2], 'the new element renews nothing');
  again.swap('https://relay.test/media/broken-3');
  again.ready();
  again.play();
  again.fail(4);
  assert.equal(renewals, 2, 'the user pressed play: renewed again');
});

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

/** An element of `identity` whose renewals resolve it a new URL of the item: its renewals and the failures told. */
function renewing(identity) {
  const counts = { renewals: 0, errors: 0 };
  const node = new FakeMedia(`https://relay.test/media/${identity}-0`);
  wire(node, identity, {
    renew: () => {
      counts.renewals += 1;
      node.swap(`https://relay.test/media/${identity}-${counts.renewals}`);
      return Promise.resolve();
    },
    onError: () => {
      counts.errors += 1;
    },
  });
  return { node, counts };
}

test('a stream renewed at 90 s that the user seeks back in and plays renews again when its new lease ends at a later seek', async () => {
  const { node, counts } = renewing('seek-back');
  node.ready();
  node.played(90);
  // Its lease ended at 90 s: renewed, and the replacement goes on from there.
  node.fail(4);
  await turn();
  node.ready();
  assert.equal(node.currentTime, 90);
  // The user seeks back and plays 10-30 s, pauses, and seeks (an uncached place) after the new lease ended too.
  node.seek(10);
  node.played(20);
  node.pause();
  node.seek(60, false);
  node.fail(4);
  assert.deepEqual(
    counts,
    { renewals: 2, errors: 0 },
    'the user acted on the replacement: its lease is renewed in turn'
  );
});

test('a stream that stays paused after its renewal renews again when its new lease ends at the user seeking', async () => {
  const { node, counts } = renewing('stays-paused');
  node.ready();
  node.played(90);
  node.pause();
  // Paused, the user seeks to a place the ended lease no longer serves: renewed, and the replacement stands where it was, paused.
  node.seek(95, false);
  node.fail(4);
  await turn();
  node.ready();
  node.decoded();
  assert.equal(node.paused, true);
  // An hour later, still paused, a seek meets the end of the new lease.
  node.seek(100, false);
  node.fail(4);
  assert.deepEqual(counts, { renewals: 2, errors: 0 });
});

test('a file that does not decode at one place renews once, however far its replacement plays on toward that place', async () => {
  const { node, counts } = renewing('corrupt-at');
  node.ready();
  node.played(89.9);
  // The decoder, ahead of what is shown, meets the broken frame among what was fetched up to 95 s.
  node.bufferedTo = 95;
  node.fail(3);
  await turn();
  node.ready();
  node.bufferedTo = 95;
  // Shown a little further this time before the decoder meets it again.
  node.played(0.5);
  node.fail(3);
  await turn();
  assert.deepEqual(counts, { renewals: 1, errors: 1 }, 'renewed once, then the failure is told');
});

test('a paused stream whose source fails the same way on each load is asked again once, then the failure is told', () => {
  let errors = 0;
  const node = new FakeMedia('https://relay.test/media/cut-off');
  wire(node, 'cut-off', {
    renew: () => assert.fail('a cut-off stream is asked again as it was'),
    onError: () => {
      errors += 1;
    },
  });
  node.ready();
  node.decoded();
  // Buffering more, the stream is cut off on its way, on every load of it.
  for (let round = 0; round < 4; round += 1) {
    node.fail(2);
    node.ready();
    node.decoded();
  }
  assert.deepEqual([node.loads, errors], [1, 3], 'one reload, then a lasting failure');
});

test('a replacement the user paused short of where the item failed renews when its own lease ends', async () => {
  const { node, counts } = renewing('paused-short');
  node.ready();
  node.played(89.9);
  node.bufferedTo = 95;
  node.fail(4);
  await turn();
  node.ready();
  node.played(2.1);
  assert.ok(node.currentTime < 95, 'it never got past what the failing element had fetched');
  node.pause();
  // After the new lease ended, a seek to an uncached place fails.
  node.seek(110, false);
  node.fail(4);
  assert.deepEqual(counts, { renewals: 2, errors: 0 });
});

test('a seek the page asks of a recovering player before its metadata is not the user’s when the browser makes it', async () => {
  const { node, counts } = renewing('start-seek');
  node.ready();
  node.played(10);
  node.fail(4);
  await turn();
  // A capture seeks the replacement while it still waits for its metadata: the browser seeks there once the metadata comes.
  pageMediaSeek(node, 3);
  node.ready();
  assert.equal(node.currentTime, 10, 'the restored position is sought too');
  node.fail(4);
  assert.deepEqual(counts, { renewals: 1, errors: 1 }, 'nobody operated the player: the failure is told');
  // The claim was used up: the user's own seek counts again.
  node.seek(20);
  node.fail(4);
  assert.deepEqual(counts, { renewals: 2, errors: 1 });
});

test("the page's own pauses and seeks, and the browser's autoplay, are not the user's acts", async () => {
  const { node, counts } = renewing('page-acts');
  node.ready();
  node.played(10);
  node.fail(4);
  await turn();
  node.ready();
  // Comment mode pausing the player, a capture seeking it: the page's doing.
  pageMediaPause(node);
  pageMediaSeek(node, 5);
  node.fail(4);
  assert.deepEqual(counts, { renewals: 1, errors: 1 });

  const auto = renewing('autoplay');
  auto.node.autoplay = true;
  auto.node.ready();
  auto.node.played(10);
  auto.node.pause();
  auto.node.fail(4);
  await turn();
  auto.node.ready();
  // The browser starts an `autoplay` element's new source by itself.
  auto.node.play();
  auto.node.fail(4);
  assert.deepEqual(auto.counts, { renewals: 1, errors: 1 });
});

test('the recoveries of items no player shows are let go past the bound, those failing with no position included', async () => {
  const first = renewing('bounded-0');
  first.node.fail(4);
  await turn();
  for (let index = 1; index <= 40; index += 1) {
    const { node } = renewing(`bounded-${index}`);
    node.fail(4);
    await turn();
  }
  const oldest = renewing('bounded-0');
  oldest.node.fail(4);
  assert.deepEqual(oldest.counts, { renewals: 1, errors: 0 }, 'the oldest record was let go: recovered once more');
  const newest = renewing('bounded-40');
  newest.node.fail(4);
  assert.deepEqual(newest.counts, { renewals: 0, errors: 1 }, 'the newest is kept');
});

test('Retry lets the next failure of the item be recovered again', async () => {
  const { node, counts } = renewing('retried');
  node.ready();
  node.fail(4);
  await turn();
  node.ready();
  node.fail(4);
  assert.deepEqual(counts, { renewals: 1, errors: 1 });
  mediaRetried('retried');
  node.fail(4);
  assert.deepEqual(counts, { renewals: 2, errors: 1 });
});
