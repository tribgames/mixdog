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

function fixture(t, { tabs, dialog, leave, pixelRatio, video, zoom = 1 } = {}) {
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
      getZoomFactor: () => (viewports.get(id) === 'phone' ? zoom : 1),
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
      zoomFor: () => zoom,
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
 *  paints past that for good, and a start counts from zero. Only one after a stop sends the page as it is now: a running capturer may refuse. */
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

test('a fitted page is captured with every pixel for a video alone, and under load only while it rests', async (t) => {
  const f = fixture(t, { zoom: 2.625 });
  const page = chromium(f, f.a);
  const stream = (video) =>
    f.remote.remoteBrowserStream('s', { maxWidth: 1_082, maxHeight: 2_056, fit: FIT, ...(video ? { video } : {}) });
  const bound = () => f.calls.filter(([, method]) => method === 'Page.startScreencast').at(-1)[2].maxWidth;
  const rate = async (paint) => {
    const from = images(f).length;
    await animate(f, page, 1_600);
    if (paint) assert.equal(bound(), paint);
    return Math.round((images(f).length - from) / 1.6);
  };
  await stream();
  page.paint();
  await rest(f, 400);
  assert.equal(bound(), 411, 'the pixels a page of its size has on this PC');
  assert.deepEqual(
    f.geometries.map(([, locked]) => [locked.pixelWidth, locked.pixelHeight]),
    [[1_078, 2_052]],
    'a video starts at the size it keeps'
  );
  assert.ok((await rate(411)) <= 12);

  await stream({ intervalMs: 30, light: false });
  await rest(f, 400);
  assert.equal(bound(), 1_082, 'a page at rest is taken anew');
  assert.ok((await rate(1_082)) > 20);

  await stream({ intervalMs: 84, light: true });
  assert.ok((await rate(411)) <= 12);
  await stream({ intervalMs: 84, light: true });
  assert.equal(bound(), 411, 'a renewal changes nothing');
  await rest(f, 400);
  assert.equal(bound(), 1_082);
  assert.equal(images(f).at(-1), picture(page.paints));

  await stream();
  await rest(f, 400);
  assert.ok((await rate(411)) <= 12, 'the video failed: back to what its pictures had');
  assert.equal(f.geometries.length, 1);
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
  f.gates.call = (page, method) => (page === guest && method !== 'Page.screencastFrameAck' ? answer : undefined);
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

const methods = (f, guestId) =>
  f.calls
    .filter(([id, method]) => id === guestId && !['Page.screencastFrameAck', 'Page.getLayoutMetrics'].includes(method))
    .map(([, method]) => method);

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

async function advance100(f) {
  await f.advance(100);
}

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
