import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import test from 'node:test';
import { setImmediate as flush } from 'node:timers/promises';

import { BROWSER_TAB_GONE_MESSAGE } from '../../shared/browser-page-control.ts';
import { createBrowserRemoteHostMethods } from './host-methods.ts';
import { BrowserGuestStateStore, browserLoadId } from './host-state.ts';
import { createBrowserRemoteControl } from './remote-control.ts';

async function settle() {
  for (let index = 0; index < 8; index++) await flush();
}

function fixture(t, { tabs, dialog, leave, pixelRatio, screenshot, video } = {}) {
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval', 'Date'] });
  const state = new BrowserGuestStateStore();
  const changes = [];
  const frames = [];
  const calls = [];
  const dispatched = [];
  const geometries = [];
  const pictures = [];
  const ports = new Map();
  /** The viewport each page is rendered at, and an optional hold on restores. */
  const viewports = new Map();
  const gates = { debugger: undefined };
  const makeGuest = (id, url) => {
    const guest = Object.assign(new EventEmitter(), {
      id,
      url,
      title: `Title ${id}`,
      isDestroyed: () => false,
      getURL: () => guest.url,
      getTitle: () => guest.title,
      isLoadingMainFrame: () => false,
      getZoomFactor: () => 1,
      navigationHistory: { canGoBack: () => false, canGoForward: () => false },
    });
    state.for(guest);
    ports.set(guest, new EventEmitter());
    return guest;
  };
  const a = makeGuest(1, 'https://a.test/');
  const b = makeGuest(2, 'https://b.test/');
  const current = { guest: a };
  const remote = createBrowserRemoteControl({
    tabs,
    dialog,
    leave,
    state,
    cdp: {
      bounded: (promise) => promise,
      waitForIdle: async () => {},
      waitForInitialDocument: async () => {},
      guestDebugger: async (guest) => {
        await gates.debugger;
        return ports.get(guest);
      },
      call: async (guest, method, params, _signal, options) => {
        if (gates.fence) await gates.fence(guest, method);
        options?.beforeDispatch?.();
        calls.push([guest.id, method, params]);
        await gates.call?.(guest, method, params);
        // The page's layout metrics: its device pixel ratio, when a test sets one.
        if (method === 'Page.getLayoutMetrics' && pixelRatio) {
          return { cssVisualViewport: { clientWidth: 100 }, visualViewport: { clientWidth: 100 * pixelRatio } };
        }
        if (method === 'Page.captureScreenshot' && screenshot) return { data: screenshot };
        return {};
      },
    },
    geometryChanged: (sessionId, geometry) => geometries.push([sessionId, geometry]),
    captured: (sessionId, picture) => {
      pictures.push([sessionId, picture]);
      return video?.on;
    },
    ensureGuest: async () => current.guest,
    currentGuest: () => current.guest,
    viewerChanged: (sessionId, active) => changes.push([sessionId, active]),
    dispatchPageInput: async (guest, input) => {
      dispatched.push([guest.id, input.type]);
      gates.input?.(input);
    },
    publishFrame: async (frame) => {
      frames.push(frame);
      await gates.publish?.(frame);
    },
    assertResolvedUrlAllowed: async () => {},
    drive: {
      apply: async (sessionId, guest, viewport) => {
        calls.push([guest.id, 'drive.apply', { sessionId, ...viewport }]);
        // Something happens while this apply runs (once), then it may fail
        // after having changed the page partway.
        const during = gates.duringApply;
        gates.duringApply = undefined;
        during?.();
        if (gates.applyFails) {
          viewports.set(guest.id, 'partial');
          gates.applyFails = false;
          throw new Error('the page refused its metrics');
        }
        await gates.drive?.(guest);
        viewports.set(guest.id, 'phone');
      },
      restore: async (guest, options = {}) => {
        calls.push([guest.id, options.reload ? 'drive.restore+reload' : 'drive.restore']);
        await gates.drive?.(guest);
        viewports.set(guest.id, 'pane');
      },
    },
  });
  /** What a paired client's controls come through. */
  const run = (_command, operation) => operation();
  const { remoteBrowserControl: control } = createBrowserRemoteHostMethods({
    remote,
    sessions: { currentGuest: () => current.guest },
    state,
    queue: {
      executeLocal: run,
      executeSerialized: (command, _signal, operation) => run(command, operation),
      interruptForLocal() {},
    },
    host: () => ({
      browserPageControl: async (_sessionId, input) => void dispatched.push([current.guest.id, input.type]),
    }),
  });
  const screencastFrame = (guest, ackId = 1, viewport = { deviceWidth: 400, deviceHeight: 300 }, data = 'AAAA') =>
    ports.get(guest).emit('message', {}, 'Page.screencastFrame', {
      data,
      sessionId: ackId,
      metadata: viewport,
    });
  const advance = async (ms) => {
    t.mock.timers.tick(ms);
    await settle();
  };
  return {
    remote,
    control,
    state,
    changes,
    frames,
    calls,
    dispatched,
    viewports,
    gates,
    geometries,
    pictures,
    a,
    b,
    current,
    portOf: (guest) => ports.get(guest),
    screencastFrame,
    advance,
  };
}

const SIZE = { maxWidth: 800, maxHeight: 600 };

test('streaming reports one viewer, and a subscription not renewed for 4s stops the screencast', async (t) => {
  const f = fixture(t);
  await f.remote.remoteBrowserStream('s', SIZE);
  await f.remote.remoteBrowserStream('s', SIZE);
  assert.deepEqual(f.changes, [['s', true]]);
  const start = f.calls.filter(([, method]) => method === 'Page.startScreencast');
  assert.equal(start.length, 1, 'a renewal does not restart the screencast');
  assert.equal(start[0][2].quality, 50);
  assert.equal(start[0][2].maxWidth, 800);
  await f.advance(3_000);
  await f.remote.remoteBrowserStream('s', SIZE);
  await f.advance(3_000);
  assert.deepEqual(f.changes, [['s', true]], 'renewal extends the lease');
  await f.advance(1_000);
  assert.deepEqual(f.changes, [
    ['s', true],
    ['s', false],
  ]);
  assert.ok(f.calls.some(([, method]) => method === 'Page.stopScreencast'));
});

test('tab controls go to the session tab strip and frames carry that strip', async (t) => {
  const log = [];
  const strip = [{ id: 'p1', title: 'A', url: 'https://a.test/', active: true, loading: false, kind: 'page' }];
  const f = fixture(t, {
    tabs: {
      list: () => strip,
      create: (sessionId) => log.push(['create', sessionId]),
      select: (sessionId, tabId) => log.push(['select', sessionId, tabId]),
      close: (sessionId, tabId) => log.push(['close', sessionId, tabId]),
    },
  });
  await f.remote.remoteBrowserControl('s', { type: 'new-tab' });
  await f.remote.remoteBrowserControl('s', { type: 'select-tab', tabId: 'p2' });
  await f.remote.remoteBrowserControl('s', { type: 'close-tab', tabId: 'p2' });
  assert.deepEqual(log, [
    ['create', 's'],
    ['select', 's', 'p2'],
    ['close', 's', 'p2'],
  ]);
  assert.deepEqual(f.dispatched, [], 'tab chrome never reaches page input');

  await f.remote.remoteBrowserStream('s', SIZE);
  f.screencastFrame(f.a, 1);
  await settle();
  assert.deepEqual(f.frames.at(-1).tabs, strip);
  const count = f.frames.length;
  strip.push({ id: 'p2', title: 'B', url: 'about:blank', active: false, loading: false, kind: 'page' });
  await f.advance(200);
  assert.ok(f.frames.length > count, 'a tab change pushes a metadata frame');
  assert.equal(f.frames.at(-1).tabs.length, 2);
});

test('a closed tab is refused by name; a new tab sent to its address is streamed under its own id', async (t) => {
  const loads = [];
  const page = (id, url) => ({ id, title: '', url, active: true, loading: false, kind: 'page' });
  let strip = [page('p1', 'https://a.test/')];
  const f = fixture(t, {
    leave: { request: (_guest, run) => run() },
    tabs: {
      list: () => strip,
      create: () => {
        f.current.guest = f.b;
        strip = [page('p2', 'about:blank')];
      },
      select: (_sessionId, tabId) => {
        if (!strip.some((tab) => tab.id === tabId)) throw new Error(BROWSER_TAB_GONE_MESSAGE);
      },
      close: () => {},
    },
  });
  for (const guest of [f.a, f.b]) guest.loadURL = async (url) => void loads.push([guest.id, url]);
  strip = [];
  await assert.rejects(f.control('s', { type: 'select-tab', tabId: 'p1' }), { message: BROWSER_TAB_GONE_MESSAGE });
  await f.control('s', { type: 'new-tab' });
  await f.control('s', { type: 'navigate', url: 'https://a.test/login' });
  assert.deepEqual(loads, [[2, 'https://a.test/login']], 'the new tab is the one that loads');

  await f.remote.remoteBrowserStream('s', SIZE);
  f.screencastFrame(f.b);
  await settle();
  const frame = f.frames.at(-1);
  assert.equal(frame.documentId, browserLoadId(f.state, f.b));
  assert.deepEqual(
    frame.tabs.map((tab) => tab.id),
    ['p2'],
    'the strip no longer lists the closed one'
  );
});

test('close-tab replies with the tabs left after the window actually closed', async (t) => {
  let strip = [
    { id: 'p1', title: 'A', url: 'https://a.test/', active: true, loading: false, kind: 'page' },
    { id: 'p2', title: 'B', url: 'https://b.test/', active: false, loading: false, kind: 'page' },
  ];
  const f = fixture(t, {
    tabs: {
      list: () => strip,
      create: () => {},
      select: () => {},
      // The window closes a moment later, and the PC added p3 meanwhile.
      close: (_sessionId, tabId) =>
        setTimeout(() => {
          strip = strip
            .filter((tab) => tab.id !== tabId)
            .concat({ id: 'p3', title: 'C', url: 'about:blank', active: false, loading: false, kind: 'page' });
        }, 100),
    },
  });
  const reply = f.remote.remoteBrowserControl('s', { type: 'close-tab', tabId: 'p1' });
  await f.advance(100);
  await f.advance(25);
  assert.deepEqual(await reply, { remainingTabs: 2 });
});

test('a vetoed close-tab still counts the tab that stayed', async (t) => {
  const strip = [
    { id: 'p1', title: 'A', url: 'https://a.test/', active: true, loading: false, kind: 'page' },
    { id: 'p2', title: 'B', url: 'https://b.test/', active: false, loading: false, kind: 'page' },
  ];
  const f = fixture(t, { tabs: { list: () => strip, create() {}, select() {}, close() {} } });
  const pending = f.remote.remoteBrowserControl('s', { type: 'close-tab', tabId: 'p2' });
  await f.advance(2_000);
  assert.deepEqual(await pending, { remainingTabs: 2 });
});

test('stopping or releasing a session ends the stream and its viewer', async (t) => {
  const f = fixture(t);
  await f.remote.remoteBrowserStream('s', SIZE);
  await f.remote.remoteBrowserStream('s', null);
  await settle();
  assert.deepEqual(f.changes, [
    ['s', true],
    ['s', false],
  ]);
  await f.remote.remoteBrowserStream('s', SIZE);
  f.remote.releaseViewer('s');
  f.remote.releaseViewer('s');
  assert.deepEqual(f.changes.slice(2), [
    ['s', true],
    ['s', false],
  ]);
});

test('every screencast frame is acked and published with its document and viewport', async (t) => {
  const f = fixture(t);
  await f.remote.remoteBrowserStream('s', SIZE);
  // The page's facts go out at once, describing no picture until one arrives.
  assert.equal(f.frames.length, 1);
  assert.deepEqual([f.frames[0].image, f.frames[0].width, f.frames[0].viewportWidth], [undefined, 0, 0]);
  f.screencastFrame(f.a, 41);
  await f.advance(100);
  assert.ok(
    f.calls.some(([id, method, params]) => id === 1 && method === 'Page.screencastFrameAck' && params.sessionId === 41)
  );
  assert.equal(f.frames.length, 2);
  assert.equal(f.frames[1].documentId, browserLoadId(f.state, f.a));
  assert.equal(f.frames[1].url, 'https://a.test/');
  assert.equal(f.frames[1].viewportWidth, 400);
  assert.equal(f.frames[1].image.mimeType, 'image/jpeg');
});

/** Chromium's side of a guest's screencast (its page_handler.cc): it leaves at most three frames unacknowledged, drops what the page
 *  paints past that for good, and a start counts from zero. Only one after a stop sends the page as it is now: a running capturer may refuse.
 *  A screenshot draws the page once more, which is another frame. */
function chromium(f, guest) {
  const page = { paints: 0, session: 0, running: false, inFlight: 0, captured: [], acked: 0, overAcked: false };
  const capture = () => {
    page.inFlight += 1;
    page.captured.push(page.paints);
    f.screencastFrame(guest, page.session, undefined, picture(page.paints));
  };
  page.paint = () => {
    page.paints += 1;
    if (page.running && page.inFlight < 3) capture();
  };
  page.answer = (method, params) => {
    if (method === 'Page.startScreencast') {
      page.session += 1;
      page.inFlight = 0;
      if (page.paints && !page.running) queueMicrotask(capture);
      page.running = true;
    } else if (method === 'Page.stopScreencast') page.running = false;
    else if (method === 'Page.screencastFrameAck') {
      page.acked += 1;
      if (params.sessionId === page.session) page.inFlight -= 1;
      if (page.inFlight < 0) page.overAcked = true;
    } else if (method === 'Page.captureScreenshot') {
      if (page.running && page.inFlight < 3) capture();
      return new Promise((resolve) => setTimeout(resolve, 24));
    }
  };
  f.gates.call = (target, method, params) => (target === guest ? page.answer(method, params) : undefined);
  return page;
}
const picture = (paint) => Buffer.from(`paint ${paint}`).toString('base64');

/** Paints about 60 times a second for `ms`. */
async function animate(f, page, ms) {
  for (let at = 0; at < ms; at += 16) {
    page.paint();
    await f.advance(16);
  }
}
/** Lets `ms` pass in steps, as answers arrive between timers. */
async function rest(f, ms) {
  for (let left = ms; left > 0; left -= 16) await f.advance(Math.min(16, left));
}
const images = (f) => f.frames.filter((frame) => frame.image).map((frame) => frame.image.data);

test('a page painting 60 times a second is captured at the pace of publishing, and its last paint still arrives', async (t) => {
  const f = fixture(t);
  const page = chromium(f, f.a);
  await f.remote.remoteBrowserStream('s', SIZE);
  await animate(f, page, 1_600);
  const published = images(f).length;
  assert.ok(published >= 16, `the stream keeps its rate (${published} in 1.6 s)`);
  assert.ok(page.captured.length <= published + 3, `${page.captured.length} captured for ${published} published`);
  await rest(f, 400);
  assert.equal(images(f).at(-1), picture(page.paints));
  assert.deepEqual([page.acked, page.inFlight, page.overAcked], [page.captured.length, 0, false], 'each frame once');
  const settled = page.captured.length;
  await rest(f, 2_000);
  assert.equal(page.captured.length, settled, 'an idle page is not captured again');
});

test('a frame is acknowledged once its hand-off ended, also a refused, a throwing and a never answered one', async (t) => {
  const f = fixture(t);
  const page = chromium(f, f.a);
  await f.remote.remoteBrowserStream('s', SIZE);
  // The page's facts, then what its focused field is.
  await f.advance(100);
  await f.advance(100);
  let answer;
  f.gates.publish = () => new Promise((resolve) => (answer = resolve));
  page.paint();
  await settle();
  assert.equal(page.acked, 0, 'not while the service has it');
  answer();
  await settle();
  assert.equal(page.acked, 1);

  f.gates.publish = async () => {
    throw new Error('the service refused it');
  };
  await f.advance(100);
  page.paint();
  await settle();
  assert.equal(page.acked, 2);

  // Never answered: the gate reopens after the relay's ack window, and an answer after that acknowledges nothing again.
  f.gates.publish = () => new Promise((resolve) => (answer = resolve));
  await f.advance(100);
  page.paint();
  const late = answer;
  await rest(f, 1_499);
  assert.equal(page.acked, 2);
  f.gates.publish = undefined;
  await f.advance(1);
  assert.equal(page.acked, 3);
  late();
  await settle();
  assert.deepEqual([page.acked, page.inFlight, page.overAcked], [3, 0, false]);
  await animate(f, page, 320);
  await rest(f, 400);
  assert.equal(images(f).at(-1), picture(page.paints), 'the stream goes on');
});

test('frames waiting when the page navigates, crashes or loses its viewer are acknowledged once and stall nothing', async (t) => {
  const f = fixture(t);
  const page = chromium(f, f.a);
  const onceEach = (message) =>
    assert.deepEqual([page.acked, page.overAcked], [page.captured.length, false], `${message}: each frame once`);
  await f.remote.remoteBrowserStream('s', SIZE);
  await animate(f, page, 48);
  f.state.beginDocument(f.a);
  f.a.emit('did-navigate');
  await rest(f, 300);
  onceEach('navigated');
  assert.equal(images(f).at(-1), picture(page.paints), 'the new document is pictured');

  // The renderer is gone: every command is refused, until the page loads again as another document.
  await animate(f, page, 48);
  const answered = page.answer;
  page.answer = () => {
    throw new Error('target crashed');
  };
  await rest(f, 1_000);
  page.answer = answered;
  f.state.beginDocument(f.a);
  f.a.emit('did-navigate');
  await animate(f, page, 320);
  await rest(f, 400);
  assert.equal(images(f).at(-1), picture(page.paints), 'the reloaded page streams');
  assert.equal(page.overAcked, false);

  [page.acked, page.captured.length] = [0, 0];
  await animate(f, page, 48);
  assert.ok(page.acked < page.captured.length, 'frames are waiting');
  await f.remote.remoteBrowserStream('s', null);
  await settle();
  onceEach('left');
});

test('a metadata frame that replaces a waiting picture leaves no frame unacknowledged', async (t) => {
  const f = fixture(t);
  const page = chromium(f, f.a);
  await f.remote.remoteBrowserStream('s', SIZE);
  page.paint();
  // The page moved on but its capture cannot restart yet: facts go out, the old document's waiting picture does not.
  f.gates.debugger = new Promise(() => undefined);
  f.state.beginDocument(f.a);
  f.a.emit('did-navigate');
  await rest(f, 300);
  assert.deepEqual(images(f), []);
  for (let index = 0; index < 5; index += 1) page.paint();
  await rest(f, 300);
  assert.deepEqual([page.acked, page.overAcked], [page.captured.length, false]);
});

test('while a WebRTC viewer takes every picture beside a JPEG one, each frame is acknowledged at once', async (t) => {
  const video = { on: false };
  const f = fixture(t, { video });
  const page = chromium(f, f.a);
  await f.remote.remoteBrowserStream('s', SIZE);
  await animate(f, page, 480);
  const paced = page.captured.length;
  assert.ok(paced < 15, 'the JPEG viewer alone paces the capture');
  video.on = true;
  await rest(f, 400);
  const before = f.pictures.length;
  await animate(f, page, 480);
  assert.ok(f.pictures.length - before >= 29, 'the video gets the page at its own rate');
  // It leaves: the JPEG viewer paces the capture again, and gets the last paint.
  video.on = false;
  const left = page.captured.length;
  await animate(f, page, 480);
  assert.ok(page.captured.length - left < 15);
  await rest(f, 400);
  assert.equal(images(f).at(-1), picture(page.paints));
  assert.deepEqual([page.inFlight, page.overAcked], [0, false]);
});

test('from the viewer’s own input on, each frame is acknowledged at once for as long as the page reacts to it', async (t) => {
  const f = fixture(t, {
    leave: { request: () => {} },
    tabs: { list: () => [], create() {}, select() {}, close() {} },
  });
  const page = chromium(f, f.a);
  const documentId = browserLoadId(f.state, f.a);
  const animated = async () => {
    const before = page.captured.length;
    await animate(f, page, 480);
    return page.captured.length - before;
  };
  const idle = async (ms) => {
    for (let left = ms; left > 0; left -= 1_000) {
      await rest(f, Math.min(1_000, left));
      await f.remote.remoteBrowserStream('s', SIZE);
    }
  };
  await f.remote.remoteBrowserStream('s', SIZE);
  for (const control of [
    { type: 'pointer', phase: 'mousePressed', x: 1, y: 1, documentId },
    { type: 'wheel', x: 1, y: 1, deltaX: 0, deltaY: 5, documentId },
    { type: 'key', key: 'a', documentId },
    { type: 'navigate', url: 'https://b.test/' },
    { type: 'back' },
    { type: 'select-tab', tabId: 'p2' },
    { type: 'answer-dialog', requestId: 'leave_1', accept: true, documentId },
  ]) {
    assert.ok((await animated()) < 15, `the page moves by itself before ${control.type}`);
    assert.ok(page.inFlight > 0, 'frames are held');
    await f.control('s', control);
    assert.equal(page.inFlight, 0, `${control.type} gives them back`);
    assert.equal(await animated(), 30, `every paint after ${control.type}`);
    await idle(5_000);
  }
  await f.control('s', { type: 'viewport', width: 390, height: 400, deviceScaleFactor: 3 });
  assert.ok((await animated()) < 15, 'the keyboard’s viewport is no input');

  // A navigation takes longer than that to load: the page it brings still answers the input.
  await f.control('s', { type: 'reload' });
  f.a.isLoadingMainFrame = () => true;
  await idle(12_000);
  f.a.isLoadingMainFrame = () => false;
  assert.equal(await animated(), 30);
  assert.deepEqual([page.acked, page.overAcked], [page.captured.length, false]);
});

test('the last paint of a movement is published with little more than its turn', async (t) => {
  const f = fixture(t);
  const page = chromium(f, f.a);
  const publishedAt = new Map();
  f.gates.publish = async (frame) => frame.image && publishedAt.set(frame.image.data, Date.now());
  await f.remote.remoteBrowserStream('s', SIZE);
  await animate(f, page, 480);
  await rest(f, 500);
  const waits = [];
  // Ended at any point between two publishes, after a short and a long movement.
  for (const ms of [48, 64, 80, 96, 112, 128, 960, 976, 992, 1_008, 1_024, 1_040]) {
    await f.remote.remoteBrowserStream('s', SIZE);
    await animate(f, page, ms);
    const paintedAt = Date.now() - 16;
    await rest(f, 500);
    waits.push(publishedAt.get(picture(page.paints)) - paintedAt);
  }
  // Its turn comes every six of the test's 16 ms steps; finding the page still, and picturing it again, may take two more.
  assert.ok(Math.max(...waits) <= 96 + 32, `waited ${waits.join(', ')} ms`);
});

test('a paint that the screencast started anew misses is still published', async (t) => {
  const f = fixture(t);
  const page = chromium(f, f.a);
  await f.remote.remoteBrowserStream('s', SIZE);
  page.paint();
  // Movements until the last paint of one is sent only by a screencast started anew.
  let session = page.session;
  for (let ms = 480; ms < 640 && page.captured.at(-1) === page.paints; ms += 16) {
    await rest(f, 500);
    await f.remote.remoteBrowserStream('s', SIZE);
    ({ session } = page);
    await animate(f, page, ms);
  }
  assert.notEqual(page.captured.at(-1), page.paints);
  await rest(f, 96);
  assert.deepEqual([page.captured.at(-1), page.session], [page.paints, session + 1]);
  // The pause ends right there, and the young capturer refuses that paint for good.
  const { inFlight } = page;
  page.inFlight = 3;
  page.paint();
  page.inFlight = inFlight;
  await rest(f, 600);
  assert.equal(images(f).at(-1), picture(page.paints));
  const settled = [page.captured.length, page.session];
  await rest(f, 1_000);
  assert.deepEqual([page.captured.length, page.session], settled, 'and the page is left alone after that');
});

test('so is the last paint of a movement when Chromium never sends it, though every frame was acknowledged', async (t) => {
  const f = fixture(t);
  const page = chromium(f, f.a);
  await f.remote.remoteBrowserStream('s', SIZE);
  const documentId = browserLoadId(f.state, f.a);
  await f.control('s', { type: 'wheel', x: 1, y: 1, deltaX: 0, deltaY: 5, documentId });
  await animate(f, page, 48);
  page.inFlight = 3;
  page.paint();
  page.inFlight = 0;
  await rest(f, 400);
  assert.equal(images(f).at(-1), picture(page.paints));
  const settled = [page.captured.length, page.session];
  await rest(f, 1_000);
  assert.deepEqual([page.captured.length, page.session, page.overAcked], [...settled, false]);
});

test('a tab switch and a navigation each push a frame with the new document and url', async (t) => {
  const f = fixture(t);
  await f.remote.remoteBrowserStream('s', SIZE);
  f.screencastFrame(f.a);
  await settle();
  const first = f.frames.at(-1);

  f.current.guest = f.b;
  await f.advance(150);
  await f.advance(100);
  assert.ok(f.calls.some(([id, method]) => id === 1 && method === 'Page.stopScreencast'));
  assert.ok(
    f.calls.some(([id, method]) => id === 2 && method === 'Page.startScreencast'),
    'restarted on the new guest'
  );
  const afterSwitch = f.frames.at(-1);
  assert.equal(afterSwitch.documentId, browserLoadId(f.state, f.b));
  assert.notEqual(afterSwitch.documentId, first.documentId);
  assert.equal(afterSwitch.url, 'https://b.test/');
  assert.equal(afterSwitch.image, undefined, 'metadata-only until the new image arrives');
  f.screencastFrame(f.b);
  await advance100(f);
  assert.equal(f.frames.at(-1).documentId, afterSwitch.documentId);
  assert.ok(f.frames.at(-1).image);

  f.b.url = 'https://b.test/next';
  f.state.beginDocument(f.b);
  f.b.emit('did-navigate');
  await settle();
  await f.advance(100);
  const afterNavigation = f.frames.at(-1);
  assert.equal(afterNavigation.url, 'https://b.test/next');
  assert.notEqual(afterNavigation.documentId, afterSwitch.documentId);
  assert.equal(afterNavigation.documentId, browserLoadId(f.state, f.b));
});

/** A page whose navigation waits for its server: Chromium does its own part of a command at once and answers it once `free`d. */
function unanswering(f, guest) {
  let free;
  const answer = new Promise((resolve) => (free = resolve));
  const atOnce = ['Page.screencastFrameAck', 'Page.captureScreenshot'];
  f.gates.call = (page, method) => (page === guest && !atOnce.includes(method) ? answer : undefined);
  f.gates.drive = (page) => (page === guest ? answer : undefined);
  return () => {
    f.gates.call = undefined;
    f.gates.drive = undefined;
    free();
    return settle();
  };
}
/** The guest's link was followed: the document is retired, the page still shows it. */
function beginNavigation(f, guest) {
  f.state.beginDocument(guest);
  guest.emit('did-start-loading');
  return settle();
}
function commitNavigation(f, guest) {
  f.state.commitDocument(guest);
  guest.emit('did-navigate');
  return settle();
}
/** Two pages `a` and `b` in tabs `p1` and `p2`; a new tab opens `b`, closing one leaves the other. */
function tabbed(t, options) {
  const show = (tabId) => {
    f.current.guest = tabId === 'p1' ? f.a : f.b;
  };
  const f = fixture(t, {
    ...options,
    tabs: {
      list: () => [],
      select: (_sessionId, tabId) => show(tabId),
      create: () => show('p2'),
      close: () => show('p2'),
    },
  });
  return f;
}
const FIT = { width: 411, height: 782, deviceScaleFactor: 2.625 };
const captures = (f, guestId) => methods(f, guestId).filter((method) => /Screencast$/.test(method));

for (const [name, chosen] of [
  ['another tab', { type: 'select-tab', tabId: 'p2' }],
  ['a new tab', { type: 'new-tab' }],
  ['the tab left by a closed one', { type: 'close-tab', tabId: 'p1' }],
]) {
  test(`${name} shows and takes taps at once while the page before it answers nothing`, async (t) => {
    const f = tabbed(t, { video: { on: true } });
    await f.remote.remoteBrowserStream('s', { ...SIZE, fit: FIT });
    f.screencastFrame(f.a, 1, undefined, 'OLD');
    await f.advance(100);
    const free = unanswering(f, f.a);
    await beginNavigation(f, f.a);
    f.calls.length = 0;

    await f.control('s', chosen);
    await settle();
    assert.deepEqual(methods(f, 1), ['drive.restore'], 'its capture was stopped as the navigation began');
    assert.deepEqual(methods(f, 2), ['drive.apply', 'Page.startScreencast']);
    f.screencastFrame(f.a, 2, undefined, 'OLD');
    f.screencastFrame(f.b, 1, undefined, 'NEW');
    await f.advance(100);
    const documentId = browserLoadId(f.state, f.b);
    assert.deepEqual(
      [images(f).at(-1), f.frames.at(-1).documentId, f.frames.at(-1).fitSettled],
      ['NEW', documentId, true]
    );
    assert.equal(f.pictures.at(-1)[1].data, 'NEW', 'the video shows it too');
    await f.control('s', { type: 'pointer', phase: 'mousePressed', x: 1, y: 1, buttons: 1, documentId });
    assert.deepEqual(f.dispatched, [[2, 'pointer']]);

    // The page left answers and paints at last: nothing of it reaches the viewer, and nothing starts there.
    const [frames, pictures] = [f.frames.length, f.pictures.length];
    await free();
    await commitNavigation(f, f.a);
    f.screencastFrame(f.a, 3, undefined, 'LATE');
    await f.advance(1_000);
    assert.ok(f.frames.slice(frames).every((frame) => frame.documentId === documentId));
    assert.equal(f.pictures.length, pictures);
    assert.deepEqual(captures(f, 1), []);
    assert.deepEqual([f.viewports.get(1), f.viewports.get(2)], ['pane', 'phone']);
  });
}

test('a page left while it was captured is stopped at once, and none of its pictures follows the switch', async (t) => {
  const f = tabbed(t);
  await f.remote.remoteBrowserStream('s', SIZE);
  unanswering(f, f.a);
  // The chosen page's debugger is not ready yet: it has no picture for a while.
  f.gates.debugger = new Promise(() => undefined);
  f.calls.length = 0;
  const choosing = f.control('s', { type: 'select-tab', tabId: 'p2' });
  f.screencastFrame(f.a, 2, undefined, 'OLD');
  await choosing;
  await settle();
  assert.deepEqual(captures(f, 1), ['Page.stopScreencast']);
  await f.advance(1_000);
  assert.deepEqual(images(f), []);
  assert.equal(f.frames.at(-1).documentId, browserLoadId(f.state, f.b));
});

test('switching back and forth ends on the last chosen tab, also when that is the page that answers nothing', async (t) => {
  const f = tabbed(t);
  await f.remote.remoteBrowserStream('s', { ...SIZE, fit: FIT });
  f.screencastFrame(f.a);
  await f.advance(100);
  const free = unanswering(f, f.a);
  await beginNavigation(f, f.a);
  f.calls.length = 0;
  const select = (tabId) => f.control('s', { type: 'select-tab', tabId });
  await Promise.all(['p2', 'p1', 'p2'].map(select));
  await settle();
  assert.equal(captures(f, 2).at(-1), 'Page.startScreencast');
  assert.notEqual(captures(f, 1).at(-1), 'Page.startScreencast', 'nothing captures the page left');

  await select('p1');
  await settle();
  assert.equal(captures(f, 2).at(-1), 'Page.stopScreencast');
  assert.deepEqual(methods(f, 1).slice(-2), ['drive.apply', 'Page.startScreencast']);
  f.screencastFrame(f.a, 5, undefined, 'STILL');
  await f.advance(100);
  const documentId = browserLoadId(f.state, f.a);
  assert.deepEqual([images(f).at(-1), f.frames.at(-1).documentId], ['STILL', documentId], 'what it shows meanwhile');
  assert.equal(f.frames.at(-1).fitSettled, undefined, 'its fit is not confirmed yet');
  await f.control('s', { type: 'pointer', phase: 'mousePressed', x: 1, y: 1, buttons: 1, documentId });
  assert.deepEqual(f.dispatched, [[1, 'pointer']]);

  // The new document is there: the picture of the one before is no longer described.
  const before = f.frames.length;
  f.calls.length = 0;
  f.a.url = 'https://a.test/next';
  await commitNavigation(f, f.a);
  f.screencastFrame(f.a, 6, undefined, 'STILL');
  await free();
  await f.advance(200);
  assert.ok(f.frames.slice(before).every((frame) => !frame.image && frame.width === 0));
  assert.deepEqual(methods(f, 1), ['Page.stopScreencast', 'drive.apply', 'Page.startScreencast']);
  f.screencastFrame(f.a, 7, undefined, 'NEXT');
  await f.advance(100);
  assert.deepEqual([images(f).at(-1), f.frames.at(-1).fitSettled], ['NEXT', true]);
});

test('a viewer that leaves a page that answers nothing and comes back is shown the tab it chooses', async (t) => {
  const f = tabbed(t);
  await f.remote.remoteBrowserStream('s', { ...SIZE, fit: FIT });
  unanswering(f, f.a);
  await beginNavigation(f, f.a);
  await f.remote.remoteBrowserStream('s', null);
  await settle();
  assert.equal(methods(f, 1).at(-1), 'drive.restore', 'the pane has its page back');
  void f.remote.remoteBrowserStream('s', { ...SIZE, fit: FIT });
  await settle();
  assert.equal(methods(f, 1).at(-1), 'Page.startScreencast', 'it shows what the page still shows');
  await f.control('s', { type: 'select-tab', tabId: 'p2' });
  await settle();
  assert.equal(methods(f, 2).at(-1), 'Page.startScreencast');
  assert.equal(captures(f, 1).at(-1), 'Page.stopScreencast');
});

test('a page that does not tell its pixel ratio holds back the geometry of no other page', async (t) => {
  const f = tabbed(t);
  await f.remote.remoteBrowserStream('s', SIZE);
  f.screencastFrame(f.a);
  unanswering(f, f.a);
  f.screencastFrame(f.a, 2, { deviceWidth: 500, deviceHeight: 300 });
  await f.control('s', { type: 'select-tab', tabId: 'p2' });
  await settle();
  f.screencastFrame(f.b, 1, { deviceWidth: 600, deviceHeight: 300 });
  await settle();
  assert.equal(f.geometries.at(-1)[1].cssWidth, 600);
});

test('a capture that had to wait never starts once its page was left', async (t) => {
  const f = tabbed(t);
  let lift;
  const fence = new Promise((resolve) => (lift = resolve));
  // A stop passes the fence of a settling page; a start does not.
  f.gates.fence = (guest, method) => (guest === f.a && method === 'Page.startScreencast' ? fence : undefined);
  void f.remote.remoteBrowserStream('s', SIZE);
  await settle();
  await f.control('s', { type: 'select-tab', tabId: 'p2' });
  lift();
  await settle();
  assert.deepEqual(captures(f, 1), ['Page.stopScreencast']);
  assert.deepEqual(captures(f, 2), ['Page.startScreencast']);
});

test('after a navigation no frame describes the old document’s picture before the new screencast sends one', async (t) => {
  const f = fixture(t);
  await f.remote.remoteBrowserStream('s', SIZE);
  f.screencastFrame(f.a);
  await f.advance(100);
  assert.deepEqual([f.frames.at(-1).width, f.frames.at(-1).viewportWidth], [400, 400], 'the image is described');

  const count = f.frames.length;
  f.a.url = 'https://a.test/next';
  f.state.beginDocument(f.a);
  f.a.emit('did-navigate');
  // The new document's screencast starts but sends no pixels; facts keep coming.
  await f.advance(1_000);
  f.a.title = 'Next';
  f.a.emit('page-title-updated');
  await f.advance(1_000);
  assert.ok(
    f.calls.filter(([id, method]) => id === 1 && method === 'Page.startScreencast').length >= 2,
    'a new screencast runs for the new document'
  );
  const facts = f.frames.slice(count);
  assert.ok(facts.length > 0);
  assert.equal(facts.at(-1).title, 'Next');
  for (const frame of facts) {
    assert.equal(frame.documentId, browserLoadId(f.state, f.a));
    assert.deepEqual(
      [frame.image, frame.width, frame.height, frame.viewportWidth, frame.viewportHeight],
      [undefined, 0, 0, 0, 0],
      'the old document’s picture is never described for the new one'
    );
  }

  // Its own image is.
  f.screencastFrame(f.a);
  await f.advance(100);
  assert.deepEqual([f.frames.at(-1).width, f.frames.at(-1).viewportWidth], [400, 400]);
  assert.ok(f.frames.at(-1).image);
});

const PHONE = { type: 'viewport', width: 390, height: 780, deviceScaleFactor: 3 };
const methods = (f, guestId) =>
  f.calls
    .filter(([id, method]) => id === guestId && !['Page.screencastFrameAck', 'Page.getLayoutMetrics'].includes(method))
    .map(([, method]) => method);

test('the phone viewport and renewals are presentation: the page keeps its geometry and capture', async (t) => {
  const f = fixture(t);
  await f.remote.remoteBrowserStream('s', SIZE);
  f.screencastFrame(f.a);
  await settle();
  f.calls.length = 0;
  // The keyboard and rotation resend a viewport and a smaller bound.
  await f.remote.remoteBrowserControl('s', PHONE);
  await f.remote.remoteBrowserControl('s', { ...PHONE, height: 400 });
  await f.remote.remoteBrowserStream('s', { maxWidth: 800, maxHeight: 300 });
  await f.advance(200);
  assert.deepEqual(methods(f, 1), [], 'no drive, no re-layout, no screencast restart');
  assert.deepEqual(
    f.geometries.map(([, geometry]) => geometry.generation),
    [1],
    'one geometry generation, locked from the first frame'
  );
  assert.deepEqual(f.geometries[0][1], {
    generation: 1,
    cssWidth: 400,
    cssHeight: 300,
    deviceScaleFactor: 1,
    pixelWidth: 400,
    pixelHeight: 300,
  });
});

test('an explicit fit-client resize drives the page before a fresh screencast, once per page and document', async (t) => {
  const f = fixture(t);
  await f.remote.remoteBrowserStream('s', SIZE);
  f.screencastFrame(f.a);
  await settle();
  f.calls.length = 0;
  const RESIZE = { mode: 'fit-client', cssWidth: 390, cssHeight: 780, deviceScaleFactor: 3 };
  await f.remote.resize('s', RESIZE);
  assert.deepEqual(methods(f, 1), ['Page.stopScreencast', 'drive.apply', 'Page.startScreencast']);
  assert.deepEqual(f.calls.find(([, method]) => method === 'drive.apply')[2], {
    sessionId: 's',
    width: 390,
    height: 780,
    deviceScaleFactor: 3,
  });

  // The old size's view is gone: page facts go out describing no picture
  // until the new size's image arrives.
  const count = f.frames.length;
  f.a.title = 'Renamed';
  f.a.emit('page-title-updated');
  await f.advance(200);
  const facts = f.frames.slice(count);
  assert.equal(facts.at(-1)?.title, 'Renamed');
  for (const frame of facts) {
    assert.deepEqual(
      [frame.image, frame.width, frame.height, frame.viewportWidth, frame.viewportHeight],
      [undefined, 0, 0, 0, 0],
      'no frame describes the new size with the old image'
    );
  }
  f.screencastFrame(f.a);
  await f.advance(100);
  assert.ok(f.frames.at(-1).image);
  assert.equal(f.frames.at(-1).viewportWidth, 400);

  // The same resize again changes nothing.
  f.calls.length = 0;
  await f.remote.resize('s', RESIZE);
  await f.advance(200);
  assert.deepEqual(methods(f, 1), []);

  // A new document does not keep the emulation: it is applied again.
  f.state.beginDocument(f.a);
  f.a.emit('did-navigate');
  await f.advance(200);
  assert.deepEqual(methods(f, 1), ['Page.stopScreencast', 'drive.apply', 'Page.startScreencast']);

  // Another page of the session takes the drive; the previous one is restored.
  f.calls.length = 0;
  f.current.guest = f.b;
  await f.advance(200);
  assert.deepEqual(methods(f, 2), ['drive.apply', 'Page.startScreencast']);
  assert.ok(methods(f, 1).includes('drive.restore'));

  // An explicit stop hands the page back to its pane, without a reload.
  f.calls.length = 0;
  await f.remote.remoteBrowserStream('s', null);
  await settle();
  assert.deepEqual(methods(f, 2), ['Page.stopScreencast', 'drive.restore']);
});

test('a page resize returns the page geometry without a reload; so does a lapsed lease', async (t) => {
  const f = fixture(t);
  await f.remote.resize('s', { mode: 'fit-client', cssWidth: 390, cssHeight: 780, deviceScaleFactor: 3 });
  assert.deepEqual(methods(f, 1), [], 'no stream, no drive');

  await f.remote.remoteBrowserStream('s', SIZE);
  await f.remote.resize('s', { mode: 'fit-client', cssWidth: 390, cssHeight: 780, deviceScaleFactor: 3 });
  assert.ok(methods(f, 1).includes('drive.apply'));
  f.calls.length = 0;
  await f.remote.resize('s', { mode: 'page' });
  assert.deepEqual(methods(f, 1), ['drive.restore', 'Page.stopScreencast', 'Page.startScreencast']);

  await f.remote.resize('s', { mode: 'fit-client', cssWidth: 390, cssHeight: 780, deviceScaleFactor: 3 });
  f.calls.length = 0;
  await f.advance(4_000);
  assert.deepEqual(f.changes.at(-1), ['s', false]);
  assert.deepEqual(methods(f, 1), ['Page.stopScreencast', 'drive.restore']);
  assert.equal(f.geometries.at(-1)[1], null, 'the ended stream retires its geometry');

  // A renewed stream keeps the page geometry: nothing drives it.
  f.calls.length = 0;
  await f.remote.remoteBrowserStream('s', SIZE);
  assert.deepEqual(methods(f, 1), ['Page.startScreencast']);
});

test('a take-over fits the page once, before the first frame, and keeps it until the stream ends', async (t) => {
  const f = fixture(t);
  const FIT = { width: 411, height: 782, deviceScaleFactor: 2.625 };
  const TAKEOVER = { maxWidth: 1080, maxHeight: 2100, fit: FIT };
  await f.remote.remoteBrowserStream('s', TAKEOVER);
  // The fit is emulated before the screencast starts: no frame or geometry
  // of the unfitted page exists.
  assert.deepEqual(methods(f, 1), ['drive.apply', 'Page.startScreencast']);
  assert.deepEqual(f.calls.find(([, method]) => method === 'drive.apply')[2], { sessionId: 's', ...FIT });
  assert.deepEqual(f.geometries, []);
  assert.ok(f.frames.every((frame) => !frame.image));
  f.screencastFrame(f.a, 1, { deviceWidth: 411, deviceHeight: 782 });
  await f.advance(100);
  assert.deepEqual(
    f.geometries.map(([, geometry]) => [geometry.generation, geometry.cssWidth, geometry.cssHeight]),
    [[1, 411, 782]],
    'the first geometry is the fitted one'
  );
  assert.equal(f.frames.find((frame) => frame.image).viewportWidth, 411);
  assert.equal(f.frames.find((frame) => frame.image).fitSettled, true, 'marked as the settled layout');

  // Locked: the keyboard's viewport, renewals with another fit and a smaller
  // bound change nothing.
  f.calls.length = 0;
  await f.remote.remoteBrowserControl('s', { type: 'viewport', width: 411, height: 400, deviceScaleFactor: 2.625 });
  await f.remote.remoteBrowserStream('s', { ...TAKEOVER, fit: { ...FIT, height: 400 } });
  await f.remote.remoteBrowserStream('s', { maxWidth: 1080, maxHeight: 1000, fit: { ...FIT, width: 360 } });
  await f.advance(200);
  assert.deepEqual(methods(f, 1), [], 'no re-fit, no re-layout, no capture restart');
  assert.equal(f.geometries.length, 1);

  // The stream ends: the pane's own emulation comes back, without a reload.
  await f.remote.remoteBrowserStream('s', null);
  await settle();
  assert.deepEqual(methods(f, 1), ['Page.stopScreencast', 'drive.restore']);
  assert.ok(!f.calls.some(([, method]) => /reload/.test(method)));
});

test('a take-over joining a watched stream fits it; only the fitted capture is marked settled', async (t) => {
  const f = fixture(t);
  await f.remote.remoteBrowserStream('s', SIZE);
  f.screencastFrame(f.a, 1);
  await f.advance(100);
  const before = f.frames.length;
  f.calls.length = 0;
  await f.remote.remoteBrowserStream('s', { ...SIZE, fit: { width: 411, height: 782, deviceScaleFactor: 2.625 } });
  assert.deepEqual(methods(f, 1), ['Page.stopScreencast', 'drive.apply', 'Page.startScreencast']);
  // Until the fitted capture's first picture, nothing is marked settled.
  await f.advance(200);
  assert.ok(f.frames.slice(before).every((frame) => !frame.fitSettled));
  f.screencastFrame(f.a, 3, { deviceWidth: 411, deviceHeight: 782 });
  await f.advance(100);
  const settled = f.frames.slice(before).filter((frame) => frame.fitSettled);
  assert.ok(settled.some((frame) => frame.image));
  assert.ok(settled.every((frame) => frame.viewportWidth === 411));
});

test('when the last take-over leaves, the page gets its metrics back and the watcher keeps streaming', async (t) => {
  const f = fixture(t);
  const FIT = { width: 411, height: 782, deviceScaleFactor: 2.625 };
  // Take-over and watcher: the service passes the fit while the take-over subscribes.
  await f.remote.remoteBrowserStream('s', { ...SIZE, fit: FIT });
  f.screencastFrame(f.a, 1, { deviceWidth: 411, deviceHeight: 782 });
  await f.advance(100);
  assert.equal(f.viewports.get(1), 'phone');

  // The take-over leaves; the watcher's renewal carries no fit.
  f.calls.length = 0;
  await f.remote.remoteBrowserStream('s', SIZE);
  await settle();
  assert.deepEqual(methods(f, 1), ['drive.restore', 'Page.stopScreencast', 'Page.startScreencast']);
  assert.equal(f.viewports.get(1), 'pane', 'the agent’s page has its own metrics again');
  f.screencastFrame(f.a, 2);
  await f.advance(100);
  assert.deepEqual(f.changes, [['s', true]], 'the stream never stopped');
  const last = f.frames.at(-1);
  assert.ok(last.image && last.viewportWidth === 400, 'the watcher streams the page as it is');
  assert.equal(last.fitSettled, undefined);
  assert.deepEqual(
    f.geometries.map(([, geometry]) => geometry.cssWidth),
    [411, 400],
    'a new geometry generation for the unfitted page'
  );

  // A later take-over fits once more.
  f.calls.length = 0;
  await f.remote.remoteBrowserStream('s', { ...SIZE, fit: FIT });
  assert.ok(methods(f, 1).includes('drive.apply'));

  // An explicit resize the person chose is kept when the take-over leaves.
  await f.remote.resize('s', { mode: 'fit-client', cssWidth: 390, cssHeight: 780, deviceScaleFactor: 3 });
  await settle();
  f.calls.length = 0;
  await f.remote.remoteBrowserStream('s', SIZE);
  await settle();
  assert.deepEqual(methods(f, 1), [], 'the explicit fit stays');
});

test('a fit that cannot be applied is reported as failed, never as settled', async (t) => {
  const f = fixture(t);
  f.gates.applyFails = true;
  await f.remote.remoteBrowserStream('s', { ...SIZE, fit: { width: 411, height: 782, deviceScaleFactor: 2.625 } });
  // Given up: the page is restored and captured as it is.
  assert.deepEqual(methods(f, 1), ['drive.apply', 'drive.restore', 'Page.startScreencast']);
  f.screencastFrame(f.a, 1);
  await f.advance(100);
  const imaged = f.frames.filter((frame) => frame.image);
  assert.ok(imaged.length > 0);
  for (const frame of f.frames) {
    assert.equal(frame.fitSettled, undefined, 'an unfitted picture is never marked settled');
  }
  assert.equal(imaged.at(-1).fitFailed, true, 'the take-over learns the fit will not come');
  assert.equal(imaged.at(-1).viewportWidth, 400);
  // Renewals do not retry it in a loop.
  f.calls.length = 0;
  await f.remote.remoteBrowserStream('s', { ...SIZE, fit: { width: 411, height: 782, deviceScaleFactor: 2.625 } });
  await f.advance(200);
  assert.deepEqual(methods(f, 1), []);
});

test('a fit that fails after the fit changed is still undone before the newer fit applies', async (t) => {
  const f = fixture(t);
  // While the take-over's fit is being applied, the person asks for another
  // fit; then the first apply fails having changed the page partway.
  f.gates.applyFails = true;
  f.gates.duringApply = () =>
    void f.remote.resize('s', { mode: 'fit-client', cssWidth: 390, cssHeight: 780, deviceScaleFactor: 3 });
  await f.remote.remoteBrowserStream('s', { ...SIZE, fit: { width: 411, height: 782, deviceScaleFactor: 2.625 } });
  await settle();
  const drive = f.calls.filter(([, method]) => method.startsWith('drive.'));
  assert.deepEqual(
    drive.map(([, method, params]) => (params ? `${method}:${params.width}` : method)),
    ['drive.apply:411', 'drive.restore', 'drive.apply:390'],
    'the partial apply is restored first, then the newer fit applies'
  );
  assert.equal(f.viewports.get(1), 'phone');
  f.screencastFrame(f.a, 1, { deviceWidth: 390, deviceHeight: 780 });
  await f.advance(100);
  assert.equal(f.frames.filter((frame) => frame.image).at(-1).fitSettled, true, 'the newer fit applied');
  assert.ok(
    f.frames.every((frame) => !frame.fitFailed),
    'a stale failure is not reported'
  );
});

test('watching never fits the page; an explicit page resize locks out a later take-over fit', async (t) => {
  const f = fixture(t);
  await f.remote.remoteBrowserStream('s', SIZE);
  await f.remote.remoteBrowserControl('s', PHONE);
  await f.remote.remoteBrowserStream('s', SIZE);
  f.screencastFrame(f.a);
  await f.advance(200);
  assert.ok(!methods(f, 1).includes('drive.apply'), 'a watcher keeps the agent’s page geometry');
  assert.ok(f.frames.some((frame) => frame.image));
  assert.ok(
    f.frames.every((frame) => !frame.fitSettled),
    'an undecided layout is never marked settled'
  );
  await f.remote.remoteBrowserStream('s', null);
  await settle();

  // A person who chose the page geometry keeps it.
  await f.remote.remoteBrowserStream('s', SIZE);
  await f.remote.resize('s', { mode: 'page' });
  f.calls.length = 0;
  await f.remote.remoteBrowserStream('s', { ...SIZE, fit: { width: 411, height: 782, deviceScaleFactor: 2.625 } });
  await f.advance(200);
  assert.deepEqual(methods(f, 1), []);
});

test('a page re-laid out on the PC locks a new geometry generation; generations never repeat across streams', async (t) => {
  const f = fixture(t);
  await f.remote.remoteBrowserStream('s', SIZE);
  f.screencastFrame(f.a, 1);
  await f.advance(100);
  f.screencastFrame(f.a, 2, { deviceWidth: 500, deviceHeight: 300 });
  await f.advance(100);
  assert.deepEqual(
    f.geometries.map(([, geometry]) => [geometry.generation, geometry.cssWidth]),
    [
      [1, 400],
      [2, 500],
    ]
  );
  await f.remote.remoteBrowserStream('s', null);
  await settle();
  await f.remote.remoteBrowserStream('s', SIZE);
  f.screencastFrame(f.a, 3);
  await f.advance(100);
  assert.equal(f.geometries.at(-1)[1].generation, 3);
});

test('an idle-released session keeps counting geometry generations; a deleted one forgets them', async (t) => {
  const f = fixture(t);
  await f.remote.remoteBrowserStream('s', SIZE);
  f.screencastFrame(f.a, 1);
  await f.advance(100);
  f.remote.releaseViewer('s');
  await settle();
  await f.remote.remoteBrowserStream('s', SIZE);
  f.screencastFrame(f.a, 2);
  await f.advance(100);
  assert.equal(f.geometries.at(-1)[1].generation, 2, 'a viewer holding generation 1 still sees a newer one');
  f.remote.releaseViewer('s');
  f.remote.forgetGeometry('s');
  await settle();
  await f.remote.remoteBrowserStream('s', SIZE);
  f.screencastFrame(f.a, 3);
  await f.advance(100);
  assert.equal(f.geometries.at(-1)[1].generation, 1);
});

test('a page with more device pixels than CSS pixels is captured at its device pixels', async (t) => {
  // A 2.625× page whose device pixels fit the client's bound: screenshots, not
  // the CSS-sized screencast picture, carry the frames.
  const f = fixture(t, { pixelRatio: 2.625, screenshot: 'SHOT' });
  await f.remote.remoteBrowserStream('s', { maxWidth: 1080, maxHeight: 2100 });
  f.screencastFrame(f.a, 1, { deviceWidth: 411, deviceHeight: 782 });
  await f.advance(100);
  await f.advance(100);
  const geometry = f.geometries.at(-1)[1];
  assert.deepEqual([geometry.pixelWidth, geometry.pixelHeight, geometry.deviceScaleFactor], [1078, 2052, 2.625]);
  assert.ok(f.calls.some(([, method]) => method === 'Page.captureScreenshot'));
  const imaged = f.frames.filter((frame) => frame.image);
  assert.equal(imaged.at(-1).image.data, 'SHOT', 'the screencast picture itself is not sent');
  assert.equal(imaged.at(-1).viewportWidth, 411);
  assert.deepEqual(
    f.pictures.map(([, picture]) => picture.data),
    ['SHOT'],
    'the WebRTC sender is fed the same picture'
  );
});

test('a page captured at its device pixels is screenshot at the pace of publishing, and a refused screenshot stalls nothing', async (t) => {
  const f = fixture(t, { pixelRatio: 2.625, screenshot: 'SHOT' });
  const page = chromium(f, f.a);
  let refused = false;
  const signals = f.gates.call;
  f.gates.call = async (guest, method, params) => {
    if (method === 'Page.captureScreenshot' && refused) throw new Error('Unable to capture screenshot');
    await signals(guest, method, params);
  };
  await f.remote.remoteBrowserStream('s', { maxWidth: 1080, maxHeight: 2100 });
  const shots = () => f.calls.filter(([, method]) => method === 'Page.captureScreenshot').length;
  await animate(f, page, 1_600);
  const published = images(f).length;
  assert.ok(published >= 16, `the stream keeps its rate (${published} in 1.6 s)`);
  assert.ok(shots() <= published + 3, `${shots()} screenshots for ${published} published`);
  await rest(f, 400);
  assert.deepEqual([page.inFlight, page.overAcked], [0, false]);

  refused = true;
  const before = shots();
  page.paint();
  await rest(f, 1_000);
  assert.equal(shots(), before + 1, 'retried by the next repaint only');
  await animate(f, page, 480);
  refused = false;
  const count = images(f).length;
  page.paint();
  await rest(f, 400);
  assert.ok(images(f).length > count);
  assert.deepEqual([page.acked, page.inFlight, page.overAcked], [page.captured.length, 0, false]);
});

test('a screenshot is taken for a paint of the page, not for the one the screenshot itself causes', async (t) => {
  const f = fixture(t, { pixelRatio: 2.625, screenshot: 'SHOT' });
  const page = chromium(f, f.a);
  const shots = () => f.calls.filter(([, method]) => method === 'Page.captureScreenshot').length;
  await f.remote.remoteBrowserStream('s', { maxWidth: 1080, maxHeight: 2100 });
  page.paint();
  await rest(f, 1_000);
  assert.equal(shots(), 1);
  assert.deepEqual([images(f).length, page.inFlight, page.overAcked], [1, 0, false]);
  // Painted while the screenshot is taken: that may not show it.
  page.paint();
  await settle();
  page.paint();
  await rest(f, 1_000);
  assert.equal(shots(), 3);
  assert.deepEqual([page.inFlight, page.overAcked], [0, false]);
});

test('the enlarged view a screenshot gives a fitted page is neither a paint nor a new geometry', async (t) => {
  const f = fixture(t, { pixelRatio: 1.5, screenshot: 'SHOT' });
  const size = { deviceWidth: 411, deviceHeight: 782 };
  let shots = 0;
  f.gates.call = async (guest, method) => {
    if (method !== 'Page.captureScreenshot') return;
    shots += 1;
    f.screencastFrame(guest, 1, { deviceWidth: 719, deviceHeight: 1368 }, 'ENLARGED');
    await new Promise((resolve) => setTimeout(resolve, 24));
    f.screencastFrame(guest, 1, size, 'PAGE');
  };
  await f.remote.remoteBrowserStream('s', {
    maxWidth: 1080,
    maxHeight: 2100,
    fit: { width: 411, height: 782, deviceScaleFactor: 2.625 },
  });
  f.screencastFrame(f.a, 1, size, 'PAGE');
  await rest(f, 1_000);
  assert.equal(shots, 1);
  assert.deepEqual(
    f.geometries.map(([, geometry]) => [geometry.cssWidth, geometry.cssHeight]),
    [[411, 782]]
  );
});

async function advance100(f) {
  await f.advance(100);
}

test('a title change alone pushes a metadata-only frame', async (t) => {
  const f = fixture(t);
  await f.remote.remoteBrowserStream('s', SIZE);
  f.screencastFrame(f.a);
  await f.advance(100);
  const count = f.frames.length;
  f.a.title = 'Renamed';
  f.a.emit('page-title-updated');
  await settle();
  await f.advance(100);
  assert.equal(f.frames.length, count + 1);
  assert.equal(f.frames.at(-1).title, 'Renamed');
  assert.equal(f.frames.at(-1).image, undefined, 'the unchanged image is not resent');
});

/** The page's side of remote-field.ts; the live read is remote-field.electron.test.mjs. */
function pageFocus(port, answer, world = () => 7) {
  port.sendCommand = async (method, params) => {
    if (method === 'Page.getFrameTree') return { frameTree: { frame: { id: 'main' } } };
    if (method === 'Page.createIsolatedWorld') return { executionContextId: world() };
    return answer(params.contextId);
  };
}
/** What the viewer is told where the PC cannot tell what has the focus, and before it could. */
const UNKNOWN = { id: '', secret: true };
const PENDING = { ...UNKNOWN, pending: true };

test('frames tell whether the focused field takes a secret, on a focus change alone, and only for its document', async (t) => {
  const f = fixture(t);
  let answer = '1:';
  pageFocus(f.portOf(f.a), () => ({ result: { value: answer } }));
  /** The next check asks the page, and its answer goes out at the pace of publishing. */
  const told = async () => {
    await f.advance(200);
    await f.advance(200);
  };
  await f.remote.remoteBrowserStream('s', SIZE);
  f.screencastFrame(f.a);
  await told();
  const { id: name, secret } = f.frames.at(-1).focusedField;
  assert.match(name, /^\d+$/, 'the id names no frame, script world or element');
  assert.equal(secret, false);

  const count = f.frames.length;
  answer = '2:secret';
  await told();
  assert.equal(f.frames.length, count + 1, 'one frame for the change');
  const password = f.frames.at(-1).focusedField;
  assert.match(password.id, /^\d+$/);
  assert.notEqual(password.id, name);
  assert.equal(password.secret, true);
  assert.equal(f.frames.at(-1).image, undefined);
  answer = '';
  await told();
  assert.deepEqual(f.frames.at(-1).focusedField, { id: '', secret: false }, 'no field has the focus');

  answer = '2:secret';
  await told();
  assert.deepEqual(f.frames.at(-1).focusedField, password, 'a field keeps its number');
  pageFocus(f.portOf(f.a), () => new Promise(() => {}));
  f.a.url = 'https://a.test/next';
  f.state.beginDocument(f.a);
  f.a.emit('did-navigate');
  await f.advance(300);
  assert.equal(f.frames.at(-1).url, 'https://a.test/next');
  assert.deepEqual(f.frames.at(-1).focusedField, PENDING, 'the new document has not told');
});

test('a page whose focus cannot be read streams on, its field taken for a secret one', async (t) => {
  const f = fixture(t);
  pageFocus(f.portOf(f.a), () => {
    throw new Error('the page is gone');
  });
  await f.remote.remoteBrowserStream('s', SIZE);
  f.screencastFrame(f.a);
  await f.advance(200);
  await f.advance(200);
  assert.ok(f.frames.at(-1).url);
  assert.deepEqual(f.frames.at(-1).focusedField, UNKNOWN);
});

test('a first read that comes late is told from one that fails, and stands though its run could not start', async (t) => {
  for (const [answer, told] of [
    [{ result: { value: '1:' } }, { secret: false }],
    [{ exceptionDetails: {} }, UNKNOWN],
  ]) {
    const f = fixture(t);
    const asked = [];
    pageFocus(f.portOf(f.a), () => new Promise((resolve) => asked.push(() => resolve(answer))));
    f.gates.call = async (_guest, method) => {
      if (method === 'Page.startScreencast') throw new Error('the page cannot be captured');
    };
    await f.remote.remoteBrowserStream('s', SIZE).catch(() => undefined);
    await f.advance(3_000);
    assert.deepEqual(f.frames.at(-1).focusedField, PENDING);
    const known = f.frames.length;
    for (let index = 0; index < asked.length; index += 1) {
      asked[index]();
      await settle();
    }
    await f.advance(200);
    assert.ok(f.frames.length > known);
    const { id, ...field } = f.frames.at(-1).focusedField;
    assert.deepEqual(field, { secret: told.secret });
    assert.equal(id === '', told === UNKNOWN);
    f.remote.releaseViewer('s');
    t.mock.timers.reset();
  }
});

test('the focus is read as a run starts and as the viewer acts, and once more after a read that was under way', async (t) => {
  const f = fixture(t);
  const asked = [];
  pageFocus(f.portOf(f.a), () => new Promise((resolve) => asked.push((value) => resolve({ result: { value } }))));
  await f.remote.remoteBrowserStream('s', SIZE);
  await settle();
  assert.equal(asked.length, 1, 'no check of the page came yet');
  f.remote.viewerActed('s');
  await settle();
  assert.equal(asked.length, 1);
  asked[0]('1:');
  await settle();
  assert.equal(asked.length, 2, 'the focus may have moved while the first read was answered');
  asked[1]('2:secret');
  await settle();
  f.remote.viewerActed('s');
  await settle();
  assert.equal(asked.length, 3);
});

test('a frame that loaded another document is read again at once', async (t) => {
  const f = fixture(t);
  let world = 1;
  const answer = (contextId) => {
    if (contextId !== world) throw new Error('Cannot find context with specified id');
    return { result: { value: '1:secret' } };
  };
  pageFocus(f.portOf(f.a), answer, () => world);
  await f.remote.remoteBrowserStream('s', SIZE);
  f.screencastFrame(f.a);
  await f.advance(200);
  await f.advance(200);
  const { id } = f.frames.at(-1).focusedField;
  const known = f.frames.length;
  world = 2;
  await f.advance(200);
  await f.advance(200);
  assert.deepEqual(
    f.frames.slice(known).map((frame) => [frame.focusedField.id === id, frame.focusedField.id !== '']),
    [[false, true]],
    'never told as unknown in between'
  );
});

/** A page whose focus the test sets, streamed; `type` sends typed input tagged with the field a secret was typed for. */
async function secretPage(t) {
  const f = fixture(t);
  const page = { focus: '2:secret' };
  pageFocus(f.portOf(f.a), () => {
    if (page.focus === null) throw new Error('the page does not tell');
    return { result: { value: page.focus } };
  });
  await f.remote.remoteBrowserStream('s', SIZE);
  f.screencastFrame(f.a);
  const field = async () => {
    await f.advance(200);
    await f.advance(200);
    return f.frames.at(-1).focusedField.id;
  };
  const documentId = browserLoadId(f.state, f.a);
  const type = async (secretField, control = { type: 'text', text: 'hunter2' }) => {
    const before = f.dispatched.length;
    const refused = await f.control('s', { ...control, documentId, secretField }).then(
      () => '',
      (error) => error.message
    );
    await settle();
    return refused || f.dispatched.length - before;
  };
  return { ...f, page, field, type };
}
const ENTER = { type: 'key', key: 'Enter' };
const REFUSED = 'The focus left the field; input was not sent.';

test('a secret is typed only into the field it was typed for, and refused with its Enter once the focus moved', async (t) => {
  const f = await secretPage(t);
  const password = await f.field();
  assert.equal(await f.type(password), 1);
  assert.equal(await f.type(password, ENTER), 1);

  f.page.focus = '1:';
  assert.equal(await f.type(password), REFUSED);
  assert.equal(await f.type(password, { type: 'composition-end', text: 'hunter2' }), REFUSED);
  assert.equal(await f.type(password, ENTER), REFUSED, 'the text its Enter would send never arrived');
  assert.equal(await f.type(undefined), 1, 'what was typed for the plain field goes to it');
  f.page.focus = '';
  assert.equal(await f.type(password), REFUSED, 'no field has the focus');
  f.page.focus = null;
  assert.equal(await f.type(password), REFUSED, 'nobody can tell where it would go');

  f.page.focus = '2:secret';
  assert.equal(await f.type(password, ENTER), 1);
  f.page.focus = '1:';
  assert.equal(await f.type(password, ENTER), 1, 'an Enter behind text that arrived is no secret');
});

test('a secret typed while nobody could tell its field is refused only by a plain one', async (t) => {
  const f = await secretPage(t);
  assert.equal(await f.type(''), 1);
  f.page.focus = null;
  assert.equal(await f.type(''), 1);
  f.page.focus = '1:';
  assert.equal(await f.type(''), REFUSED);
  f.page.focus = '';
  assert.equal(await f.type(''), REFUSED);
});

test('a one-time code goes on through the boxes the page moves the focus to', async (t) => {
  const f = await secretPage(t);
  f.page.focus = '1:secret';
  const box = await f.field();
  let next = 2;
  f.gates.input = () => {
    f.page.focus = `${next++}:`;
  };
  for (let digit = 0; digit < 4; digit += 1) assert.equal(await f.type(box), 1, `digit ${digit}`);
  f.gates.input = undefined;
  f.page.focus = '9:';
  assert.equal(await f.type(box), REFUSED, 'the page did not move it there for the code');
});

test('frames carry the dialog the pane offers, and a new or answered dialog pushes a frame', async (t) => {
  const shown = { dialog: undefined };
  const f = fixture(t, { dialog: (guest) => (guest.id === 1 ? shown.dialog : undefined) });
  await f.remote.remoteBrowserStream('s', SIZE);
  f.screencastFrame(f.a);
  await f.advance(100);
  assert.equal(f.frames.at(-1).dialog, undefined);

  const count = f.frames.length;
  shown.dialog = { id: 'leave_1', type: 'beforeunload', message: '' };
  await f.advance(200);
  assert.equal(f.frames.length, count + 1, 'the dialog reaches the client without a repaint');
  assert.deepEqual(f.frames.at(-1).dialog, shown.dialog);
  assert.equal(f.frames.at(-1).image, undefined);

  shown.dialog = undefined;
  await f.advance(200);
  assert.equal(f.frames.length, count + 2);
  assert.equal(f.frames.at(-1).dialog, undefined, 'an answered dialog leaves the client too');
});

test('a fresh stream carries a pending dialog before any pixels, so the client can answer what blocks them', async (t) => {
  const shown = { dialog: { id: 'leave_1', type: 'beforeunload', message: '' } };
  // The dialog holds back painting: no screencast frame, and no layout
  // metrics for a first-frame capture (the fixture answers {}).
  const f = fixture(t, { dialog: () => shown.dialog });
  await f.remote.remoteBrowserStream('s', SIZE);
  await f.advance(1_000);
  assert.ok(f.frames.length > 0, 'a frame goes out without pixels');
  const card = f.frames.at(-1);
  assert.deepEqual(card.dialog, shown.dialog);
  assert.equal(card.image, undefined);
  assert.equal(card.documentId, browserLoadId(f.state, f.a), 'answerable for the page’s document');

  // Answered, the page paints again and its first image arrives with its size.
  shown.dialog = undefined;
  f.screencastFrame(f.a);
  await f.advance(200);
  const painted = f.frames.at(-1);
  assert.equal(painted.dialog, undefined);
  assert.ok(painted.image);
  assert.deepEqual([painted.viewportWidth, painted.viewportHeight], [400, 300]);
});

test('a dialog holding back debugger initialization still reaches the client, and a new one is pushed meanwhile', async (t) => {
  const shown = { dialog: { id: 'd_1', type: 'alert', message: 'Hello' } };
  const f = fixture(t, { dialog: () => shown.dialog });
  let release;
  f.gates.debugger = new Promise((resolve) => {
    release = resolve;
  });
  // The stream start itself waits on the debugger; its facts do not.
  void f.remote.remoteBrowserStream('s', SIZE);
  await f.advance(100);
  assert.equal(f.frames.length, 1, 'the card goes out before the debugger is ready');
  assert.deepEqual(f.frames[0].dialog, shown.dialog);
  assert.deepEqual(
    [f.frames[0].image, f.frames[0].width, f.frames[0].height, f.frames[0].viewportWidth, f.frames[0].viewportHeight],
    [undefined, 0, 0, 0, 0],
    'no picture is described'
  );
  assert.equal(f.frames[0].documentId, browserLoadId(f.state, f.a));
  assert.equal(
    f.calls.some(([, method]) => method === 'Page.startScreencast'),
    false
  );

  // The watch keeps reporting while the start is still stuck.
  shown.dialog = { id: 'd_2', type: 'confirm', message: 'Sure?' };
  await f.advance(1_000);
  assert.deepEqual(f.frames.at(-1).dialog, shown.dialog);

  shown.dialog = undefined;
  release();
  await f.advance(1_000);
  assert.ok(
    f.calls.some(([, method]) => method === 'Page.startScreencast'),
    'the screencast starts once it can'
  );
  f.screencastFrame(f.a);
  await f.advance(200);
  assert.ok(f.frames.at(-1).image);
  assert.equal(f.frames.at(-1).dialog, undefined);
});

test("remote toolbar navigation is a leave request like the pane's", async (t) => {
  const requests = [];
  const f = fixture(t, { leave: { request: (guest, run) => requests.push([guest.id, run]) } });
  await f.remote.remoteBrowserControl('s', { type: 'navigate', url: 'https://b.test/' });
  await f.remote.remoteBrowserControl('s', { type: 'back' });
  await f.remote.remoteBrowserControl('s', { type: 'reload' });
  assert.deepEqual(
    requests.map(([id]) => id),
    [1, 1, 1]
  );
  assert.deepEqual(f.dispatched, [], 'navigation never reaches page input');
});

test('input for a superseded document is rejected, current input is dispatched', async (t) => {
  const f = fixture(t);
  const documentId = browserLoadId(f.state, f.a);
  const wheel = { type: 'wheel', x: 1, y: 1, deltaX: 0, deltaY: 5 };
  await f.remote.remoteBrowserControl('s', { ...wheel, documentId });
  assert.deepEqual(f.dispatched, [[1, 'wheel']]);
  f.state.beginDocument(f.a);
  // Re-run assertCurrent through the real guard: the dispatcher stub is bypassed
  // by checking a stale id before dispatch.
  await assert.rejects(f.remote.remoteBrowserControl('s', { ...wheel, documentId }), /page changed/);
  assert.equal(f.dispatched.length, 1);
  f.current.guest = f.b;
  await assert.rejects(
    f.remote.remoteBrowserControl('s', { ...wheel, documentId: browserLoadId(f.state, f.a) }),
    /page changed/
  );
});

test('an address the page changes by itself while a person types stops neither their input nor the picture', async (t) => {
  const f = fixture(t);
  await f.remote.remoteBrowserStream('s', SIZE);
  f.screencastFrame(f.a);
  await settle();
  const { documentId } = f.frames.at(-1);
  const began = () => f.calls.filter(([, method]) => method === 'Page.startScreencast').length;
  const starts = began();
  await f.control('s', { type: 'composition', text: '하', selectionStart: 1, selectionEnd: 1, documentId });
  f.a.url = 'https://a.test/draft/1';
  f.state.beginDocument(f.a, true);
  await f.control('s', { type: 'composition-end', text: '한', documentId });
  assert.deepEqual(f.dispatched.at(-1), [1, 'composition-end']);
  await f.advance(200);
  assert.equal(f.frames.at(-1).url, 'https://a.test/draft/1');
  assert.equal(f.frames.at(-1).documentId, documentId, 'the viewer keeps what it holds for the page');
  assert.equal(began(), starts, 'the capture goes on');
});
