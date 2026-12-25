/** A page whose navigation waits for its server does Chromium's part of a command at once and answers it whenever it likes. Every order
 *  of those answers and of what the person does meanwhile is played through here. */
import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import test from 'node:test';
import { setImmediate as flush } from 'node:timers/promises';

import { createBrowserEmulation } from './emulation.ts';
import { BrowserGuestStateStore, browserDocumentId } from './host-state.ts';
import { createBrowserRemoteControl } from './remote-control.ts';
import { createBrowserRemoteDrive } from './remote-drive.ts';

/** Too narrow for the page's device pixels: the screencast itself is the picture. */
const BOUND = { maxWidth: 400, maxHeight: 800 };
const FIT = { width: 412, height: 780, deviceScaleFactor: 2 };
const OTHER_FIT = { width: 390, height: 640, deviceScaleFactor: 3 };
const PANE = { size: { width: 900, height: 700 }, zoom: 0.8 };
const LATE = new Set([
  'Page.startScreencast',
  'Page.stopScreencast',
  'Page.getLayoutMetrics',
  'Emulation.setDeviceMetricsOverride',
  'Emulation.clearDeviceMetricsOverride',
]);

const cssOf = (page) => {
  const { width, height } = page.metrics ?? page.size;
  return { width, height };
};
const layout = (page) => ({
  css: `${cssOf(page).width}x${cssOf(page).height}`,
  window: `${page.size.width}x${page.size.height}`,
  ratio: page.metrics?.deviceScaleFactor ?? 1,
  zoom: page.zoom,
});
const OWN = { css: '900x700', window: '900x700', ratio: 1, zoom: 0.8 };
const fittedTo = ({ width, height, deviceScaleFactor }) => ({
  css: `${width}x${height}`,
  window: `${width}x${height}`,
  ratio: deviceScaleFactor,
  zoom: 1,
});

function world(t) {
  const state = new BrowserGuestStateStore();
  const pages = new Map();
  const frames = [];
  const geometries = [];
  /** Answers page `a` still owes, oldest first. */
  const owed = [];
  /** What is told apart of the way here: each thing sent, with what was done and answered before it. */
  const sent = [];
  let done = 0;
  const answeredSoFar = new Set();
  const owe = (what, release) => {
    sent.push(`::`);
    owed.push({ id: sent.length, what, release });
  };
  let late = false;
  let shown;
  let wanted = FIT;

  function openPage(id) {
    const guest = Object.assign(new EventEmitter(), {
      id,
      destroyed: false,
      isDestroyed: () => guest.destroyed,
      getURL: () => `https://${id}.test/`,
      getTitle: () => id,
      getUserAgent: () => 'Fixture/1.0',
      isLoadingMainFrame: () => false,
      getZoomFactor: () => page.zoom,
      navigationHistory: { canGoBack: () => false, canGoForward: () => false },
    });
    // Which field has the focus never gets told.
    const port = Object.assign(new EventEmitter(), { sendCommand: () => new Promise(() => {}) });
    const page = {
      id,
      guest,
      port,
      size: PANE.size,
      zoom: PANE.zoom,
      metrics: null,
      casting: false,
      shots: new Set(),
      strayShots: 0,
    };
    state.for(guest);
    pages.set(guest, page);
    return page;
  }
  const a = openPage('a');
  const b = openPage('b');
  shown = a;

  /** What Chromium does at once, and what it answers when it comes to that. */
  const carryOut = (page, method, params) => {
    if (method === 'Page.startScreencast') page.casting = true;
    if (method === 'Page.stopScreencast') page.casting = false;
    if (method === 'Emulation.setDeviceMetricsOverride') page.metrics = params;
    if (method === 'Emulation.clearDeviceMetricsOverride') page.metrics = null;
    return () => {
      const { width, height } = cssOf(page);
      return {
        cssVisualViewport: { clientWidth: width, clientHeight: height },
        visualViewport: { clientWidth: width * layout(page).ratio },
      };
    };
  };
  /** A screenshot of an emulated page puts back, when it ends, the size and metrics it began with. */
  function screenshot(page) {
    const { size, metrics } = page;
    const shot = Promise.withResolvers();
    page.shots.add(shot.promise);
    owe('screenshot', () => {
      page.shots.delete(shot.promise);
      if (metrics) Object.assign(page, { size, metrics });
      shot.resolve({ data: 'SHOT' });
    });
    return shot.promise;
  }

  const cdp = {
    bounded: (promise) => promise,
    waitForIdle: async () => {},
    waitForInitialDocument: async () => {},
    guestDebugger: async (guest) => pages.get(guest).port,
    call: async (guest, method, params, _signal, options) => {
      const page = pages.get(guest);
      options?.beforeDispatch?.();
      if (method === 'Page.captureScreenshot') {
        if (shown !== page || !page.casting) page.strayShots += 1;
        return late && page === a ? screenshot(page) : { data: 'SHOT' };
      }
      const answer = carryOut(page, method, params);
      if (!late || page !== a || !LATE.has(method)) return answer();
      return new Promise((resolve) => owe(method, () => resolve(answer())));
    },
  };
  const emulation = createBrowserEmulation({
    cdp,
    invalidateInteractionState() {},
    onViewportChanged: (guest, viewport) => {
      pages.get(guest).mirrored = viewport;
    },
    snapshotResult: async () => ({ text: '' }),
  });
  const drive = createBrowserRemoteDrive({
    setGeometry: (guest, size, zoom) => {
      const page = pages.get(guest);
      if (size) page.size = size;
      if (zoom !== undefined) page.zoom = zoom;
    },
    paneGeometry: () => PANE,
    emulate: async (guest, config) => void (await emulation.configureEmulation(guest, config)),
    fitMetrics: emulation.fitMetrics,
    unfitMetrics: emulation.unfitMetrics,
    capturing: (guest) => {
      const { shots } = pages.get(guest);
      return shots.size ? Promise.all(shots).then(() => undefined) : undefined;
    },
  });
  const remote = createBrowserRemoteControl({
    state,
    cdp,
    drive,
    urlPolicy: {},
    ensureGuest: async () => shown.guest,
    currentGuest: () => shown.guest,
    dispatchPageInput: async () => {},
    assertResolvedUrlAllowed: async () => {},
    geometryChanged: (_sessionId, geometry) => geometries.push(geometry),
    publishFrame: async (frame) => void frames.push(frame),
    tabs: {
      list: () => [],
      create() {},
      select: (_sessionId, tabId) => {
        shown = tabId === 'a' ? a : b;
      },
      close: () => {
        shown = b;
        a.guest.destroyed = true;
        a.guest.emit('destroyed');
      },
    },
  });

  const tick = async (ms) => {
    t.mock.timers.tick(ms);
    await flush();
  };
  const paint = (page, css = cssOf(page)) => {
    page.port.emit('message', {}, 'Page.screencastFrame', {
      data: `${page.id} ${frames.length}`,
      sessionId: 1,
      metadata: { deviceWidth: css.width, deviceHeight: css.height },
    });
  };
  const view = (options) => remote.remoteBrowserStream('s', options);
  const tab = (type, tabId) => void remote.remoteBrowserControl('s', { type, tabId });
  const actions = {
    b: () => tab('select-tab', 'b'),
    a: () => tab('select-tab', 'a'),
    /** Both within one turn, the second `steps` promises later. */
    thereAndBack: async (steps) => {
      actions.b();
      for (let step = 0; step < steps; step += 1) await null;
      actions.a();
    },
    closeA: () => tab('close-tab', 'a'),
    leave: () => {
      wanted = null;
      void view(null);
    },
    /** The phone's view is open again. */
    come: () => {
      wanted = FIT;
      void view({ ...BOUND, fit: FIT });
    },
    /** The take-over ended; somebody still watches. */
    takeoverEnds: () => {
      wanted = null;
      void view(BOUND);
    },
    dropFit: () => {
      wanted = null;
      void remote.resize('s', { mode: 'page' });
    },
    refit: () => {
      wanted = OTHER_FIT;
      const { width: cssWidth, height: cssHeight, deviceScaleFactor } = OTHER_FIT;
      void remote.resize('s', { mode: 'fit-client', cssWidth, cssHeight, deviceScaleFactor });
    },
    navigate: () => {
      state.beginDocument(a.guest);
      a.guest.emit('did-start-loading');
    },
    commit: () => {
      state.commitDocument(a.guest);
      a.guest.emit('did-navigate');
    },
    /** The capture begins anew, at another size. */
    widen: () => remote.widenVideo('s', { maxWidth: 500, maxHeight: 800 }),
    /** An agent looks at the page. */
    shoot: () => void screenshot(a),
    /** The page is laid out anew: its pixel ratio is read again. */
    relayout: () => paint(a, { width: 500, height: 700 }),
    /** No picture came in time: one is taken. */
    firstPictureDue: () => tick(300),
  };

  return {
    async act(name) {
      done += 1;
      const [action, steps] = name.split(' ');
      await actions[action](Number(steps));
      await flush();
    },
    owed: () => owed,
    /** Two ways that differ only in the order of answers nothing was sent or shown between are the same from here on. */
    fingerprint: () =>
      JSON.stringify([
        done,
        sent,
        [...answeredSoFar].sort((x, y) => x - y),
        [a, b].map((page) => [layout(page), page.casting, page.mirrored, drive.driven(page.guest)]),
        geometries,
        frames.map(({ fitSettled, documentId, width }) => [
          fitSettled,
          frames.findIndex((frame) => frame.documentId === documentId),
          width,
        ]),
      ]),
    async start() {
      actions.come();
      await flush();
      paint(a);
      await tick(200);
      assert.deepEqual([layout(a), frames.at(-1).fitSettled], [fittedTo(FIT), true]);
      late = true;
    },
    async answer(index) {
      const [{ id, release }] = owed.splice(index, 1);
      answeredSoFar.add(id);
      release();
      await flush();
    },
    /** Every answer is there: the pages and the pictures come to rest. */
    async rest() {
      for (let round = 0; round < 8; round += 1) {
        while (owed.length) await this.answer(0);
        await tick(150);
      }
      late = false;
    },
    async verify(path) {
      const say = (what) => `${what} after ${path.join(', ')}`;
      for (const page of [a, b]) {
        if (page.guest.destroyed) continue;
        const visible = page === shown && remote.streamedPage('s');
        const fit = visible ? wanted : null;
        assert.deepEqual(layout(page), fit ? fittedTo(fit) : OWN, say(`the layout of ${page.id}`));
        assert.equal(drive.driven(page.guest), Boolean(fit), say(`${page.id} is driven`));
        assert.equal(page.casting, Boolean(visible), say(`${page.id} is captured`));
        assert.equal(page.strayShots, 0, say(`${page.id} is not photographed for a view it left`));
        if (page.mirrored !== undefined) {
          assert.equal(page.mirrored?.width, fit?.width, say(`the pane frames ${page.id}`));
        }
      }
      if (!remote.streamedPage('s')) return;
      paint(shown);
      await tick(200);
      const last = frames.at(-1);
      assert.equal(last.documentId, browserDocumentId(state, shown.guest), say('the picture is of the page shown'));
      assert.ok(last.image, say('there is a picture'));
      if (wanted) assert.equal(last.fitSettled, true, say('the fit is settled'));
      const { cssWidth, deviceScaleFactor } = geometries.at(-1);
      assert.deepEqual(
        [cssWidth, deviceScaleFactor],
        [cssOf(shown).width, layout(shown).ratio],
        say('the geometry is the page’s')
      );
    },
    async end() {
      actions.leave();
      await this.rest();
    },
  };
}

/** Play `script` with the answers in between, `choices` first: at each step the next thing happens (0) or a waiting answer comes. */
async function play(t, script, choices, seen) {
  const w = world(t);
  const options = [];
  const path = [];
  await w.start();
  const waiting = [...script];
  for (;;) {
    const count = w.owed().length + (waiting.length ? 1 : 0);
    if (!count) break;
    const choice = choices[options.length] ?? 0;
    options.push(count);
    if (waiting.length && choice === 0) {
      const name = waiting.shift();
      path.push(name);
      await w.act(name);
    } else {
      const index = choice - (waiting.length ? 1 : 0);
      path.push(`[${w.owed()[index].what}]`);
      await w.answer(index);
    }
    if (options.length >= choices.length) {
      const here = w.fingerprint();
      if (seen.has(here)) {
        await w.act('leave');
        return options;
      }
      seen.add(here);
    }
    assert.ok(options.length < 60, `the page is sent commands without end after ${path.join(', ')}`);
  }
  await w.rest();
  await w.verify(path);
  await w.end();
  await w.verify([...path, 'the end']);
  return options;
}

/** Every way through `script`; those that came to the same are followed on once. */
async function playAll(t, script) {
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval', 'Date'] });
  const seen = new Set();
  let choices = [];
  for (let paths = 1; ; paths += 1) {
    const options = await play(t, script, choices, seen);
    const taken = options.map((_count, index) => choices[index] ?? 0);
    while (taken.length && taken.at(-1) + 1 >= options[taken.length - 1]) taken.pop();
    if (!taken.length) return paths;
    taken[taken.length - 1] += 1;
    choices = taken;
  }
}

for (const [name, ...script] of [
  ['switch', 'navigate', 'b'],
  ['switch while the pixel ratio is read', 'relayout', 'widen', 'b'],
  ['return', 'b', 'a'],
  ['return to a page that commits', 'navigate', 'b', 'a', 'commit'],
  ...[0, 1, 3, 5].map((steps) => [`quick there and back (${steps})`, 'b', 'a', `thereAndBack ${steps}`]),
  ['another fit', 'b', 'a', 'refit'],
  ['drop the fit', 'b', 'a', 'dropFit'],
  ['drop the fit, then switch', 'b', 'a', 'dropFit', 'b'],
  ['take-over end', 'b', 'a', 'takeoverEnds'],
  ['leave', 'navigate', 'leave'],
  ['leave the page come back to', 'b', 'a', 'leave'],
  ['leave before the first picture', 'widen', 'firstPictureDue', 'leave'],
  ['leave and come again', 'leave', 'come'],
  ['close', 'navigate', 'closeA'],
  ['close the page come back to', 'b', 'a', 'closeA'],
  ['switch while the page is photographed', 'shoot', 'b'],
  ['return while the page is photographed', 'shoot', 'b', 'a'],
  ['drop the fit while the page is photographed', 'shoot', 'dropFit'],
  ['another fit while the page is photographed', 'shoot', 'refit'],
  ['leave while the page is photographed', 'shoot', 'leave'],
]) {
  test(`${name}: whatever order the page answers in, it ends fitted if shown and as its own if not`, async (t) => {
    const paths = await playAll(t, script);
    t.diagnostic(`${paths} orders`);
  });
}
