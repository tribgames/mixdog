import assert from 'node:assert/strict';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { build } from './test-support/cached-build.mjs';
import { freshPage } from './test-support/shared-chrome.mjs';

const ENTRY = `
  import React, { startTransition, useLayoutEffect, useRef, useState } from 'react';
  import { createRoot } from 'react-dom/client';
  import { WorkbenchSidePanel } from './workbench-side-view-layout.tsx';
  import { SessionSidebar } from './session-sidebar.tsx';
  import { paintDrawerIntent, settleDrawerIntent, drawerIntentOpen } from './drawer-intent.ts';
  import { installEdgeSwipe } from './touch-gestures.ts';
  const descriptors = new Map([['sessions', { id: 'sessions', label: 'Sessions', icon: () => null }]]);
  const session = (index, at) => ({
    id: 's-' + index, title: 'Session ' + index, preview: '', updatedAt: at, activityAt: at,
    messageCount: 2, cwd: '', classification: 'task', projectPath: null, working: false,
  });
  const sessions = Array.from({ length: 80 }, (_, index) => session(index, 1e6 - index));
  const none = async () => {};
  window.resumed = 0;
  function Shell() {
    const [open, setOpen] = useState(false);
    const [motion, setMotion] = useState('instant');
    const [loading, setLoading] = useState(false);
    window.setLoading = setLoading;
    const intent = useRef(false);
    const openRef = useRef(open);
    openRef.current = open;
    // use-app-shell-panels.ts applySidebarOpen, line for line.
    window.apply = (next, nextMotion = 'animated') => {
      intent.current = next;
      if (nextMotion === 'animated') {
        paintDrawerIntent(next);
        startTransition(() => {
          setMotion(nextMotion);
          setOpen(next);
        });
        return;
      }
      setMotion(nextMotion);
      setOpen(next);
    };
    window.toggle = () => window.apply(!drawerIntentOpen(openRef.current));
    useLayoutEffect(() => {
      settleDrawerIntent(open, intent.current);
    });
    React.useEffect(
      () =>
        installEdgeSwipe(window, [
          {
            side: 'left',
            isOpen: () => openRef.current,
            setOpen: (next) => window.apply(next),
            element: () => document.querySelector('.sidebar-drawer-frame'),
            backdrop: () => document.querySelector('.sidebar-backdrop'),
          },
        ]),
      []
    );
    return React.createElement(
      React.Fragment,
      null,
      React.createElement(
        'div',
        { className: 'sidebar-drawer-frame', 'data-state': open ? 'open' : 'closed', 'data-motion': motion },
        React.createElement('nav', { className: 'activity-rail' }, React.createElement('button', { type: 'button', 'data-side-view': 'sessions' }, 'rail')),
        React.createElement(WorkbenchSidePanel, {
          side: 'left',
          open,
          motion,
          groups: [['sessions']],
          activeRoot: 'sessions',
          descriptors,
          onSelect() {},
          hiddenKey: loading ? 'loading' : '',
          renderView: (id, active) =>
            React.createElement(
              React.Fragment,
              null,
              React.createElement('button', { id: 'inside', type: 'button' }, 'Session'),
              React.createElement(SessionSidebar, {
                open: active,
                sessions: loading ? [] : sessions,
                sessionsReady: !loading,
                selection: { kind: 'new' },
                onNewTask() {},
                onResumeSession() {
                  window.resumed += 1;
                  window.log.push('resume');
                },
                onRenameSession: none,
                onArchiveSession: none,
                onFavoriteSession: none,
                onDeleteSession: none,
              })
            ),
        })
      ),
      React.createElement('div', {
        className: 'sidebar-backdrop',
        'data-state': open ? 'open' : 'closed',
        onClick: () => window.apply(false),
      }),
      React.createElement('button', {
        id: 'toggle',
        type: 'button',
        style: { position: 'fixed', right: 0, bottom: 0, width: 80, height: 80, zIndex: 1000 },
        onClick: () => window.toggle(),
      })
    );
  }
  createRoot(document.getElementById('root')).render(React.createElement(Shell));
`;

const PROBES = `
  window.frameEl = () => document.querySelector('.sidebar-drawer-frame');
  window.panelEl = () => document.querySelector('.workbench-side-panel');
  window.sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
  // The timeouts the page has pending (the gesture's settle hold among them):
  // once none is left and two frames passed, nothing scheduled can still start
  // a slide.
  const pending = new Set();
  let onQuiet = [];
  const forget = (id) => {
    pending.delete(id);
    if (pending.size === 0) for (const resolve of onQuiet.splice(0)) resolve();
  };
  const setTimer = window.setTimeout.bind(window);
  const clearTimer = window.clearTimeout.bind(window);
  window.setTimeout = (callback, ms, ...args) => {
    const id = setTimer(() => {
      try {
        if (typeof callback === 'function') callback(...args);
      } finally {
        forget(id);
      }
    }, ms);
    pending.add(id);
    return id;
  };
  window.clearTimeout = (id) => {
    clearTimer(id);
    forget(id);
  };
  window.timersQuiet = async () => {
    if (pending.size > 0) await new Promise((resolve) => onQuiet.push(resolve));
    await window.frames(2);
  };
  // Ordered record of the frame's transform transitions (run / end) and of
  // every change of the panel's inert attribute (a mutation record lands right
  // after the change, before the next event).
  window.log = [];
  window.flips = [];
  window.commits = [];
  window.clicks = 0;
  // Every app read of the frame's animations (a forced style flush); the
  // probes' own reads are excluded.
  window.animationReads = 0;
  const readAnimations = Element.prototype.getAnimations;
  Element.prototype.getAnimations = function (...args) {
    if (!window.probing && this.classList?.contains('sidebar-drawer-frame')) window.animationReads += 1;
    return readAnimations.apply(this, args);
  };
  addEventListener('click', (event) => {
    if (event.target.id !== 'inside') return;
    clicks += 1;
    log.push('inside');
  }, true);
  window.watch = () => {
    window.log.length = 0;
    window.commits.length = 0;
    for (const [type, name] of [['transitionrun', 'run'], ['transitionend', 'end'], ['transitioncancel', 'cancel']]) {
      addEventListener(
        type,
        (event) => {
          if (event.target === frameEl() && event.propertyName === 'transform') log.push(name);
        },
        true
      );
    }
    addEventListener('mixdog-drawer-committed', (event) => {
      if (event.target !== frameEl()) return;
      const cleared = frameEl().style.transform === '';
      queueMicrotask(() => {
        window.commits.push({ cleared, inert: panelEl().inert });
      });
    });
    // The gesture's inline end-state paint going away (its own completion).
    new MutationObserver(() => {
      if (frameEl().style.transform === '' && !log.includes('clear')) log.push('clear');
    }).observe(frameEl(), { attributes: true, attributeFilter: ['style'] });
    // Each flip also records whether a transform transition was running on the
    // frame at that moment (getAnimations() flushes style, so a transition the
    // same task just caused counts).
    new MutationObserver((records) => {
      for (const record of records) {
        if (record.attributeName !== 'inert') continue;
        log.push(panelEl().inert ? 'inert' : 'live');
        window.probing = true;
        flips.push(
          frameEl()
            .getAnimations()
            .some((a) => a.transitionProperty === 'transform' && a.playState === 'running')
        );
        window.probing = false;
      }
    }).observe(panelEl(), { attributes: true });
  };
  window.frames = async (count = 2) => {
    for (let i = 0; i < count; i += 1) await new Promise((resolve) => requestAnimationFrame(resolve));
  };
  window.settled = async () => {
    for (;;) {
      await window.frames(2);
      window.probing = true;
      const running = frameEl()
        .getAnimations()
        .filter((a) => a.playState === 'running');
      window.probing = false;
      const intent = document.documentElement.getAttribute('data-drawer-intent');
      if (running.length === 0 && frameEl().style.transform === '' && intent === null) break;
      await Promise.all(running.map((a) => a.finished.catch(() => {})));
    }
    log.length = 0;
    flips.length = 0;
    commits.length = 0;
  };
  const slides = () => {
    window.probing = true;
    const list = frameEl().getAnimations();
    window.probing = false;
    return list;
  };
  // Stops the frame's slide at a share of its way; endSlide ends it.
  window.holdSlide = (share) => {
    for (const slide of slides()) {
      if (slide.transitionProperty !== 'transform') continue;
      slide.pause();
      slide.currentTime = slide.effect.getComputedTiming().duration * share;
    }
  };
  window.endSlide = () => {
    for (const slide of slides()) slide.finish();
  };
  window.state = () => ({
    inert: panelEl().inert,
    ariaHidden: panelEl().getAttribute('aria-hidden'),
    pointerEvents: getComputedStyle(panelEl()).pointerEvents,
  });
  // A point on the target while it is on screen, or null. Sliding in, 24px in
  // from its left edge (it moves right, so the point stays on it); sliding out,
  // 24px in from the screen edge (it moves left past a point it still covers).
  const pointOn = (target, out = false) => {
    const rect = target?.getBoundingClientRect();
    if (!rect || rect.height === 0) return null;
    const x = (out ? Math.max(rect.left, 0) : rect.left) + Math.min(24, rect.width / 2);
    return x > 2 && x < rect.right - 2 ? { x, y: rect.top + rect.height / 2 } : null;
  };
  // Resolves on the first frame the target is on screen, with that point.
  window.onScreen = (selector, out = false) =>
    new Promise((resolve) => {
      const step = () => {
        const point = pointOn(document.querySelector(selector), out);
        if (point) resolve({ ...point, sliding: !log.includes('end') });
        else requestAnimationFrame(step);
      };
      step();
    });
  // Moves a held slide on, one step each frame once 'ready' says so, then ends it, and reads on each frame whether a
  // finger on the target's on-screen point lands on it (hit testing honours inert and pointer-events).
  window.hitsUntilEnd = (selector, ready = () => true) =>
    new Promise((resolve) => {
      const samples = [];
      let moved = 0;
      const step = () => {
        if (moved < 50 && log.includes('run') && ready()) holdSlide((moved += 1) / 51);
        const target = document.querySelector(selector);
        const point = pointOn(target, true);
        if (point) {
          const hit = document.elementFromPoint(point.x, point.y);
          samples.push({
            moved,
            committed: frameEl().dataset.state === 'open',
            hit: Boolean(hit && target.contains(hit)),
          });
        }
        if (moved === 50) endSlide();
        if (log.includes('end')) resolve(samples);
        else requestAnimationFrame(step);
      };
      requestAnimationFrame(step);
    });
`;

let assets;
async function launch(t) {
  const resolveDir = fileURLToPath(new URL('.', import.meta.url));
  assets ??= Promise.all([
    build({
      stdin: {
        resolveDir,
        loader: 'css',
        contents: '@import "./ui/tokens.css"; @import "./styles.css"; @import "./desktop.css";',
      },
      outfile: 'mobile-drawer-inert-gesture.css',
      bundle: true,
      write: false,
      loader: {
        '.woff': 'dataurl',
        '.woff2': 'dataurl',
        '.ttf': 'dataurl',
        '.svg': 'dataurl',
        '.jpg': 'dataurl',
        '.png': 'dataurl',
      },
    }),
    build({
      stdin: { resolveDir, loader: 'tsx', contents: ENTRY },
      bundle: true,
      write: false,
      format: 'iife',
      platform: 'browser',
      jsx: 'automatic',
      define: { 'process.env.NODE_ENV': '"production"' },
      loader: { '.svg': 'dataurl', '.png': 'dataurl', '.css': 'empty' },
      // The sidebar's lazy chunks (the editor among them) stay out of the bundle.
      plugins: [
        {
          name: 'no-lazy-chunks',
          setup(builder) {
            builder.onResolve({ filter: /.*/ }, (args) =>
              args.kind === 'dynamic-import' ? { path: args.path, external: true } : null
            );
          },
        },
      ],
    }),
  ]);
  const [styles, script] = await assets;
  const page = await freshPage(t);
  const errors = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.setViewport({ width: 390, height: 844, isMobile: true, hasTouch: true });
  // A real origin: the session sidebar keeps its list preferences in localStorage.
  await page.setRequestInterception(true);
  page.on('request', (request) =>
    request.respond({
      contentType: 'text/html',
      body: '<!doctype html><html data-mixdog-mobile-tabs><head><meta name="viewport" content="width=device-width, initial-scale=1"></head><body><div id="root"></div></body></html>',
    })
  );
  await page.goto('http://drawer.test/');
  // No page to go back to: an edge drag is never taken as the browser's back swipe.
  await (await page.createCDPSession()).send('Page.resetNavigationHistory');
  await page.addStyleTag({ content: styles.outputFiles[0].text });
  await page.addScriptTag({ content: script.outputFiles[0].text });
  await page.addScriptTag({ content: PROBES });
  await page.waitForSelector('.sidebar-drawer-frame > .workbench-side-panel').catch((error) => {
    throw new Error(`${error.message}\n${errors.join('\n')}`);
  });
  await page.evaluate(() => watch());
  await page.evaluate(() => settled());
  t.after(() => assert.deepEqual(errors, []));
  return page;
}

const tap = (page) => page.touchscreen.tap(350, 800);

/** A slide no test outlasts: it is over when the test ends it. */
const HELD_SLIDE = 'html[data-mixdog-mobile-tabs] { --mx-sheet-motion: 600s linear; }';

/** Waits for the frame's transform transition to end, then returns the log. */
async function finish(page) {
  await page.waitForFunction(() => log.includes('end'));
  return page.evaluate(() => [...log]);
}

/** Ends a held closing slide once the content went inert, then returns the log. */
async function finishClose(page) {
  await page.waitForFunction(() => log.includes('run') && log.includes('inert'));
  await page.evaluate(() => endSlide());
  return finish(page);
}

const OPEN = { inert: false, ariaHidden: null, pointerEvents: 'auto' };
const CLOSED = { inert: true, ariaHidden: 'true', display: 'none' };
const closedState = (page) =>
  page.evaluate(() => ({
    inert: panelEl().inert,
    ariaHidden: panelEl().getAttribute('aria-hidden'),
    display: getComputedStyle(panelEl()).display,
  }));

const record = (page) =>
  page.evaluate(() => ({ log: [...window.log], flips: [...window.flips], commits: [...window.commits] }));

/** An open never leaves the content inert past its start: any inert goes
 *  before the slide's first frame, and none comes back. */
function assertReachableThroughOpen({ log }) {
  assert.ok(!log.includes('inert'), `the content went inert during an open: ${log}`);
  const live = log.indexOf('live');
  const run = log.indexOf('run');
  assert.ok(live === -1 || run === -1 || live < run, `inert went only after the slide started: ${log}`);
}

/** A close makes the content inert inside its slide, after the slide's first
 *  frame (the restyle never delays the slide's start), and before it ends. */
function assertInertInsideClose({ log, flips }) {
  const run = log.lastIndexOf('run');
  const inert = log.lastIndexOf('inert');
  const end = log.lastIndexOf('end');
  assert.ok(run >= 0 && run < inert && inert < end, `inert landed inside the slide: ${log}`);
  assert.equal(flips.at(-1), true, 'a transform transition was running when inert landed');
}

test('a tap opens the drawer reachable from its start and closes it inert inside the slide, which runs on the compositor', async (t) => {
  const page = await launch(t);
  await tap(page);
  await finish(page);
  assert.deepEqual(await page.evaluate(() => state()), OPEN);
  assertReachableThroughOpen(await record(page));
  await page.evaluate(() => settled());
  await page.addStyleTag({ content: HELD_SLIDE });
  await page.tracing.start({ categories: ['blink.animations', 'devtools.timeline'] });
  await tap(page);
  await finishClose(page);
  const trace = JSON.parse(Buffer.from(await page.tracing.stop()).toString('utf8'));
  const started = new Map();
  for (const event of trace.traceEvents ?? trace) {
    if (event.name !== 'Animation') continue;
    const key = event.id2?.local ?? event.id;
    if (event.ph === 'b') started.set(key, { ...event.args?.data, failed: [] });
    const failed = event.ph === 'n' ? event.args?.data?.compositeFailed : undefined;
    if (failed !== undefined) started.get(key)?.failed.push(failed);
  }
  const slides = [...started.values()].filter(
    (run) => run.displayName === 'transform' && /sidebar-drawer-frame/.test(run.nodeName ?? '')
  );
  assert.ok(slides.length > 0, 'the close runs a transform transition');
  assert.deepEqual(
    slides.flatMap((run) => run.failed),
    [],
    'the close slide runs on the compositor (no compositeFailed)'
  );
  assertInertInsideClose(await record(page));
  await page.evaluate(() => settled());
  assert.deepEqual(await closedState(page), CLOSED);
});

const ROW = '.recent-session-list .session-row[data-session-id]';
const LIST = '.session-sidebar-sessions .session-sidebar-scroll';

/** Stops the opening drawer's held slide where its content is on screen. */
async function holdOpening(page) {
  await page.waitForFunction(() => log.includes('run') && frameEl().dataset.state === 'open');
  await page.evaluate(() => holdSlide(0.9));
}

/** Taps the target inside the held opening slide and ends the slide once the tap did `entry`; the log then. */
async function tapMidSlide(page, selector, entry) {
  await holdOpening(page);
  const point = await page.evaluate((target) => onScreen(target), selector);
  assert.equal(point.sliding, true, 'the target came on screen inside the slide');
  await page.touchscreen.tap(point.x, point.y);
  await page.waitForFunction((wanted) => log.includes(wanted), {}, entry);
  await page.evaluate(() => endSlide());
  return finish(page);
}

const landedInSlide = (log, entry) => log.includes(entry) && log.indexOf(entry) < log.indexOf('end');

test('a row tapped while the button-opened drawer still slides in opens its session', async (t) => {
  const page = await launch(t);
  await page.addStyleTag({ content: HELD_SLIDE });
  await tap(page);
  const log = await tapMidSlide(page, ROW, 'resume');
  assert.ok(landedInSlide(log, 'resume'), `the row took the tap inside the slide: ${log}`);
});

test('the session list scrolls under a finger while the drawer still slides in', async (t) => {
  const page = await launch(t);
  await page.addStyleTag({ content: HELD_SLIDE });
  await tap(page);
  await holdOpening(page);
  const point = await page.evaluate((list) => onScreen(list), LIST);
  const cdp = await page.createCDPSession();
  let time = Date.now() / 1000;
  const at = (y) => [{ x: point.x, y }];
  await cdp.send('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: at(point.y + 150), timestamp: time });
  for (let step = 1; step <= 8; step += 1) {
    time += 0.016;
    await cdp.send('Input.dispatchTouchEvent', {
      type: 'touchMove',
      touchPoints: at(point.y + 150 - step * 40),
      timestamp: time,
    });
  }
  await cdp.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [], timestamp: time + 0.008 });
  await page.waitForFunction((list) => document.querySelector(list).scrollTop > 0, {}, LIST);
  assert.equal(await page.evaluate(() => !log.includes('end')), true, 'the list scrolled inside the slide');
});

test('a scrim tap during the opening slide, then a tap on a row sliding out, opens no session', async (t) => {
  const page = await launch(t);
  await page.addStyleTag({ content: HELD_SLIDE });
  await tap(page);
  // Well into the opening slide, so the row is still on screen as it slides back out.
  await holdOpening(page);
  assert.equal(await page.evaluate(() => !log.includes('end')), true, 'the opening slide still runs');
  await page.touchscreen.tap(370, 300);
  await page.waitForFunction(
    () =>
      frameEl().dataset.state === 'closed' || document.documentElement.getAttribute('data-drawer-intent') === 'closed'
  );
  const point = await page.evaluate((row) => onScreen(row, true), ROW);
  await page.touchscreen.tap(point.x, point.y);
  await page.evaluate(() => frames(2));
  await page.evaluate(() => endSlide());
  await page.evaluate(() => settled());
  assert.equal(await page.evaluate(() => resumed), 0, 'the row sliding out took the tap');
  assert.equal(await page.evaluate(() => frameEl().dataset.state), 'closed');
});
