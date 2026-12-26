// The session terminal in two windows of one browser: pages of one origin, each with its own connection to a scripted core,
// and the app's own panel, surface, xterm, storage, locks and channels between them.
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { join } from 'node:path';
import test from 'node:test';
import { appStyles } from '../test-support/app-styles.mjs';
import { build } from '../test-support/cached-build.mjs';
import { fakeTerminalCore } from '../test-support/fake-terminal-core.mjs';
import { pageAssets } from '../test-support/page-assets.mjs';
import { sharedBrowser } from '../test-support/shared-chrome.mjs';
import { waitFor } from '../test-support/wait-for.mjs';
import { clearOrigin, openBeside, openKeeper } from '../test-support/warm-pages.mjs';

const xtermCss = createRequire(import.meta.url).resolve('@xterm/xterm/css/xterm.css');
const FIRST = 'session-terminal:s';
const PART = { kind: 'terminal', sessionId: 's', tabIds: [FIRST] };

/** The panel and its terminals; what else the app would load on demand stays out. */
const onlyTerminalChunks = {
  name: 'only-terminal-chunks',
  setup(builder) {
    builder.onResolve({ filter: /.*/ }, (args) =>
      args.kind === 'dynamic-import' && !/terminal-feed|TerminalPane/.test(args.path)
        ? { path: args.path, external: true }
        : null
    );
  },
};

const bundled = () =>
  build({
    stdin: {
      contents: `
        import { createRoot } from 'react-dom/client';
        import { createTerminalApi } from './core-direct/api-terminal.ts';
        import { SessionTerminalTabs } from './SessionTerminalTabs.tsx';
        import { getSessionTerminalTabs, openSessionTerminalTab, selectSessionTerminalTab } from './session-terminal-tabs.ts';
        import { clearTerminalPane } from './lazy-widgets';
        import { terminalSurface } from './separate/terminal-surface.tsx';
        const listeners = new Set();
        window.emitEvent = (event) => { for (const listener of listeners) listener(event); };
        window.mixdogDesktop = createTerminalApi({
          connection: {
            onEvent: (listener) => listeners.add(listener),
            onReplaced() {},
            onStoreChange() {},
            notify: (method, params) => void window.coreNotify(method, params),
            protocolClient: () => undefined,
          },
          call: (method, params) => window.coreCall(method, params),
        });
        const root = createRoot(document.getElementById('root'));
        window.showPanel = () => root.render(<SessionTerminalTabs sessionId="s" cwd="C:/proj" active />);
        window.showSeparate = (part, handover) =>
          root.render(<terminalSurface.Surface part={part} handover={handover} onClose={() => { window.ended = true; }} />);
        window.hide = () => root.render(null);
        window.collect = (part) => terminalSurface.collect(part);
        window.restore = (part, handover) => terminalSurface.restore(part, handover);
        window.end = (part, handover) => terminalSurface.end(part, handover);
        window.twoTabs = () => { openSessionTerminalTab('s', '', 'C:/proj'); selectSessionTerminalTab('s', '${FIRST}'); };
        window.clear = (id) => void clearTerminalPane(id);
        window.tabs = () => getSessionTerminalTabs('s').tabs.map((tab) => tab.id);
        window.strip = () => [...document.querySelectorAll('[role="tab"]')].map((tab) => tab.dataset.terminalId);
        window.rows = () => [...document.querySelectorAll('.xterm-rows > div')].map((row) => row.textContent.replace(/\\u00a0/g, ' ').trimEnd());`,
      resolveDir: join(import.meta.dirname, '..'),
      loader: 'tsx',
    },
    bundle: true,
    format: 'iife',
    jsx: 'automatic',
    loader: Object.fromEntries(['.css', '.jpg', '.png', '.svg', '.webp', '.webm'].map((kind) => [kind, 'empty'])),
    plugins: [onlyTerminalChunks],
    logLevel: 'error',
    write: false,
  });

let assets;
const loadAssets = () =>
  (assets ??= Promise.all([bundled(), readFile(xtermCss, 'utf8'), appStyles()]).then(([bundle, xterm, app]) =>
    pageAssets(bundle.outputFiles[0].text, `${xterm}\n${app}`)
  ));

// A secure context, as the app's own page is: the tabs hold their windows by navigator.locks.
const ORIGIN = 'http://localhost';
const BODY =
  '<!doctype html><html data-mixdog-theme="dark"><head><meta charset="utf-8"></head><body><div id="root" style="display:flex;width:100vw;height:100vh"></div></body></html>';

/** By browser: the context whose storage the windows share, and by a window's name the page that keeps its process. */
const contexts = new WeakMap();
async function keptWindows() {
  const browser = await sharedBrowser();
  if (!contexts.has(browser))
    contexts.set(browser, { context: await browser.createBrowserContext(), keepers: new Map() });
  return contexts.get(browser);
}

async function desktop(t) {
  const load = await loadAssets();
  const { context, keepers } = await keptWindows();
  for (const keeper of keepers.values()) await clearOrigin(keeper, ORIGIN);
  const pages = [];
  t.after(async () => {
    for (const page of pages) if (!page.isClosed()) await page.close();
  });
  const core = fakeTerminalCore({ id: FIRST, replayChars: 500 });
  const errors = [];
  return {
    core,
    errors,
    async open(name, viewport) {
      if (!keepers.has(name)) keepers.set(name, await openKeeper(context, ORIGIN));
      const page = await openBeside(keepers.get(name));
      pages.push(page);
      page.on('pageerror', (error) => {
        errors.push(`${name}: ${error.stack}`);
        t.diagnostic(errors.at(-1));
      });
      await page.setViewport(viewport);
      // Without WebGL xterm draws its rows as text, which the page can be asked for.
      await page.evaluateOnNewDocument(() => {
        const { getContext } = HTMLCanvasElement.prototype;
        HTMLCanvasElement.prototype.getContext = function context(kind, ...rest) {
          return kind === 'webgl2' ? null : getContext.call(this, kind, ...rest);
        };
      });
      await page.setRequestInterception(true);
      page.on('request', (request) => request.respond({ contentType: 'text/html', body: BODY }));
      await page.goto(ORIGIN);
      const wire = core.connect(
        name,
        (event) => void page.evaluate((sent) => window.emitEvent(sent), event).catch(() => {})
      );
      page.once('close', wire.close);
      const others = new Set();
      const started = new Set();
      // The second tab is a shell that prints nothing.
      await page.exposeFunction('coreCall', (method, params) => {
        const id = params.tabId ?? params.feedId?.slice('process:'.length);
        if (method === 'terminal/profiles') return [];
        if (method === 'terminal/dispose') others.add(id);
        if (method === 'terminal/ensure') started.add(id);
        if (id === FIRST) return wire.call(method, params);
        if (!/ensure|attach/.test(method)) return {};
        return { id, replay: '', subscription: { mode: 'snapshot', epoch: id, startSeq: 1 } };
      });
      await page.exposeFunction('coreNotify', (method, params) => {
        if (params.tabId === FIRST) wire.notify(method, params);
      });
      await load(page);
      return { page, disposed: others, started };
    },
  };
}

const until = (page, check, ...args) =>
  page.waitForFunction(check, { timeout: 15_000 }, ...args).catch(async () => {
    const seen = await page.evaluate(() => [
      window.strip?.(),
      window.rows?.(),
      document.body.textContent.slice(0, 400),
    ]);
    throw new Error(`never: ${check}\nthe page: ${JSON.stringify(seen)}`);
  });
const lineNumbers = (replay) => [...replay.matchAll(/line (\d+);/g)].map((match) => Number(match[1]));
const counted = (count) => Array.from({ length: count }, (_, index) => index + 1);

/** Holds back the frames of `page`, with the scroll events that begin them. `letGo` runs what was held in a frame's order; with
 *  `toFit` the frames then go on only until the terminal has taken its next grid, and are held again from there. */
async function holdFrames(page) {
  await page.evaluate(() => {
    const { requestAnimationFrame: request, cancelAnimationFrame: cancel, coreNotify: notify } = window;
    const callbacks = new Map();
    const scrolled = new Set();
    let held = true;
    let sawScroll;
    window.heldScroll = new Promise((resolve) => {
      sawScroll = resolve;
    });
    window.requestAnimationFrame = (callback) => {
      const id = request((time) => (held ? callbacks.set(id, callback) : callback(time)));
      return id;
    };
    window.cancelAnimationFrame = (id) => {
      callbacks.delete(id);
      cancel(id);
    };
    const hold = (event) => {
      if (!held) return;
      event.stopImmediatePropagation();
      scrolled.add(event.target);
      sawScroll();
    };
    window.addEventListener('scroll', hold, true);
    window.framesPassed = () => new Promise((resolve) => request(() => request(resolve)));
    window.letGo = (toFit) => {
      held = false;
      if (toFit) {
        window.coreNotify = (method, params) => {
          if (method === 'terminal/resize') held = true;
          return notify(method, params);
        };
      } else {
        window.removeEventListener('scroll', hold, true);
        Object.assign(window, { requestAnimationFrame: request, cancelAnimationFrame: cancel, coreNotify: notify });
      }
      const events = [...scrolled];
      const frame = [...callbacks.values()];
      scrolled.clear();
      callbacks.clear();
      for (const target of events) target.dispatchEvent(new Event('scroll'));
      for (const callback of frame) callback(performance.now());
    };
  });
  return {
    heldScroll: () => page.evaluate(() => window.heldScroll),
    /** The browser has drawn: a scroll event that was due is held. */
    passed: () => page.evaluate(async () => void (await window.framesPassed())),
    letGo: ({ toFit = false } = {}) => page.evaluate((again) => window.letGo(again), toFit),
  };
}

/** Prints `count` lines after `from` and waits until the terminal has parsed them: it answers where its cursor is. */
async function printParsed(core, from, count) {
  core.inputs.length = 0;
  for (let line = from + 1; line <= from + count; line += 1) core.print(`line ${line};\r\n`);
  core.print('\x1b[6n');
  await waitFor(() => core.inputs.some(([, data]) => data.endsWith('R')));
}

test('a printing terminal moves out and back with its scrollback, place, selection, size and typing', async (t) => {
  const pc = await desktop(t);
  const { core } = pc;
  let count = 0;
  const print = () => {
    count += 1;
    core.print(`\x1b[3${count % 8}mline ${count};\x1b[0m\r\n`);
  };
  const main = await pc.open('main', { width: 900, height: 500 });
  await main.page.evaluate(() => {
    window.twoTabs();
    window.showPanel();
  });
  await until(main.page, () => window.strip().length === 2 && document.querySelector('.xterm-rows'));
  for (let index = 0; index < 300; index += 1) print();
  await until(main.page, () => window.rows().includes('line 300;'));

  const [, second] = await main.page.evaluate(() => window.tabs());

  // The user reads further up, and has a word selected there.
  const box = await (await main.page.$('.xterm-screen')).boundingBox();
  await main.page.mouse.move(box.x + 20, box.y + 60);
  await main.page.mouse.wheel({ deltaY: -2000 });
  await until(main.page, () => !window.rows().includes('line 300;'));
  await main.page.mouse.click(box.x + 12, box.y + 60, { count: 2 });
  await until(main.page, () => document.querySelector('.xterm-selection > div'));
  const read = await main.page.evaluate(() => window.rows()[0]);
  assert.match(read, /^line \d+;$/);

  const program = setInterval(print, 4);
  t.after(() => clearInterval(program));
  const separate = await pc.open('separate', { width: 520, height: 300 });
  const handover = await main.page.evaluate((part) => window.collect(part), PART);
  await separate.page.bringToFront();
  await separate.page.evaluate((part, given) => window.showSeparate(part, given), PART, handover);
  await until(separate.page, (top) => window.rows()[0] === top, read);
  await until(separate.page, () => document.querySelector('.xterm-selection > div'));
  assert.deepEqual(await separate.page.evaluate(() => window.strip()), [FIRST]);
  await until(main.page, () => window.strip().length === 1);
  assert.deepEqual(await main.page.evaluate(() => window.strip()), [second]);

  // Typing goes to the shell at once, and brings the view to its end.
  await separate.page.keyboard.type('x');
  await until(separate.page, () => document.activeElement?.classList.contains('xterm-helper-textarea'));
  await until(
    separate.page,
    (last) => window.rows().some((row) => Number(row.match(/line (\d+);/)?.[1]) > last),
    count
  );
  assert.deepEqual(core.inputs, [['separate', 'x']]);
  const [who, cols, rows] = core.sizes.at(-1);
  assert.equal(who, 'separate');
  const wide = core.sizes.findLast(([name]) => name === 'main');
  assert.ok(cols < wide[1] && rows < wide[2], `${cols}x${rows} after ${wide}`);
  // The other window's changes of size are not this terminal's.
  await main.page.setViewport({ width: 1000, height: 600 });

  // Find works without the main window around it.
  await separate.page.keyboard.down('Control');
  await separate.page.keyboard.press('f');
  await separate.page.keyboard.up('Control');
  await until(separate.page, () => document.querySelector('.terminal-find input'));

  const back = await separate.page.evaluate((part) => window.collect(part), PART);
  assert.deepEqual(core.sizes.at(-1), [who, cols, rows]);
  await main.page.bringToFront();
  await main.page.evaluate((part, given) => window.restore(part, given), PART, back);
  await separate.page.close();
  await until(
    main.page,
    (ids) => window.strip().join() === ids && document.querySelector('.xterm-rows'),
    `${FIRST},${second}`
  );
  clearInterval(program);
  print();
  await until(main.page, (last) => window.rows().includes(`line ${last};`), count);
  await waitFor(() => core.sizes.at(-1)[0] === 'main');
  const kept = await main.page.evaluate((part) => window.collect(part), PART);
  assert.deepEqual(lineNumbers(kept.carries[FIRST].replay), counted(count), 'every line once, from the first');
  assert.deepEqual(pc.errors, []);
});

test('a terminal back in its window stays at its end when output comes before the frame after its fit', async (t) => {
  const pc = await desktop(t);
  const { core } = pc;
  const main = await pc.open('main', { width: 900, height: 500 });
  await main.page.evaluate(() => {
    window.twoTabs();
    window.showPanel();
  });
  await until(main.page, () => window.strip().length === 2 && document.querySelector('.xterm-rows'));
  await printParsed(core, 0, 300);
  const separate = await pc.open('separate', { width: 520, height: 300 });
  const handover = await main.page.evaluate((part) => window.collect(part), PART);
  await separate.page.bringToFront();
  await separate.page.evaluate((part, given) => window.showSeparate(part, given), PART, handover);
  await waitFor(() => core.sizes.at(-1)[0] === 'separate');
  await until(separate.page, () => window.rows().includes('line 300;'));
  const back = await separate.page.evaluate((part) => window.collect(part), PART);
  assert.equal(back.carries[FIRST].top, undefined, 'at its end');
  await separate.page.close();
  await main.page.bringToFront();

  // Its first frame comes once its lines are in, at the other window's height; the next ones fit it to this window's.
  const frames = await holdFrames(main.page);
  await main.page.evaluate((part, given) => window.restore(part, given), PART, back);
  await printParsed(core, 300, 0);
  await frames.letGo({ toFit: true });
  await frames.heldScroll();
  await printParsed(core, 300, 40);
  await frames.letGo();
  await until(main.page, () => window.rows().includes('line 340;'));
  assert.deepEqual(pc.errors, []);
});

test('a terminal made taller while it prints stays at its end, or at the place the user reads', async (t) => {
  const pc = await desktop(t);
  const { core } = pc;
  const { page } = await pc.open('main', { width: 900, height: 300 });
  await page.evaluate(() => window.showPanel());
  await until(page, () => document.querySelector('.xterm-rows'));
  await printParsed(core, 0, 300);
  await until(page, () => window.rows().includes('line 300;'));
  let frames = await holdFrames(page);
  await page.setViewport({ width: 900, height: 500 });
  await frames.heldScroll();
  await printParsed(core, 300, 40);
  await frames.letGo();
  await until(page, () => window.rows().includes('line 340;'));

  const box = await (await page.$('.xterm-screen')).boundingBox();
  await page.mouse.move(box.x + 20, box.y + 60);
  await page.mouse.wheel({ deltaY: -2000 });
  await until(page, () => !window.rows().includes('line 340;'));
  const read = await page.evaluate(() => window.rows()[0]);
  const before = await page.evaluate(() => window.rows().length);
  frames = await holdFrames(page);
  await page.setViewport({ width: 900, height: 700 });
  await printParsed(core, 340, 40);
  await frames.letGo();
  await until(page, (rows) => window.rows().length > rows, before);
  assert.equal(await page.evaluate(() => window.rows()[0]), read);
  assert.deepEqual(pc.errors, []);
});

/** What the terminal shows once its next frames are drawn. */
const drawnRows = (page) =>
  page.evaluate(async () => {
    for (let frame = 0; frame < 2; frame += 1) await new Promise(requestAnimationFrame);
    return window.rows();
  });

test('a scroll up from the end of a printing terminal, by a pixel or as its pane grows, holds', async (t) => {
  const pc = await desktop(t);
  const { core } = pc;
  const { page } = await pc.open('main', { width: 900, height: 300 });
  await page.evaluate(() => window.showPanel());
  await until(page, () => document.querySelector('.xterm-rows'));
  await printParsed(core, 0, 300);
  let last = 300;
  await until(page, () => window.rows().includes('line 300;'));
  const box = await (await page.$('.xterm-screen')).boundingBox();
  await page.mouse.click(box.x + 20, box.y + 60);
  const wheel = (deltaY) => page.mouse.wheel({ deltaY });
  const touch = (up) =>
    page.evaluate((moved) => {
      const target = document.querySelector('.xterm-screen');
      const at = (type, pageY) => {
        const touches = [new Touch({ identifier: 1, target, pageY })];
        target.dispatchEvent(new TouchEvent(type, { touches, bubbles: true, cancelable: true }));
      };
      at('touchstart', 100);
      at('touchmove', 100 + moved);
    }, up);
  const moves = {
    'a wheel by 1 px': () => wheel(-1),
    'a wheel by 1.5 px': () => wheel(-1.5),
    'a finger by 1 px': () => touch(1),
    // As a drag of the bar: the area moves without an event of its own before.
    'the scrollbar by 1 px': () =>
      page.evaluate(() => {
        document.querySelector('.xterm-viewport').scrollTop -= 1;
      }),
    'a wheel, then a taller pane': async () => {
      await wheel(-50);
      await page.setViewport({ width: 900, height: 420 });
    },
    'a taller pane, then a wheel': async () => {
      await page.setViewport({ width: 900, height: 540 });
      await wheel(-50);
    },
  };
  for (const [name, move] of Object.entries(moves)) {
    // The scroll event of the last output is over: held with the user's, the two would be one.
    await drawnRows(page);
    const frames = await holdFrames(page);
    await move();
    await frames.heldScroll();
    await printParsed(core, last, 40);
    last += 40;
    await frames.letGo();
    const [read] = await drawnRows(page);
    await printParsed(core, last, 40);
    last += 40;
    const seen = await drawnRows(page);
    assert.ok(!seen.includes(`line ${last};`), `${name}: let go of the end`);
    if (!name.includes('pane')) assert.equal(seen[0], read, `${name}: the place holds`);
    // Typing brings the view to its end again.
    await page.keyboard.type('x');
    await printParsed(core, last, 1);
    last += 1;
    await until(page, (line) => window.rows().includes(`line ${line};`), last);
  }
  assert.deepEqual(pc.errors, []);
});

for (const [name, { deltaY, change }] of Object.entries({
  'a taller pane, long after a wheel up by less than half a row': {
    deltaY: -5,
    change: (page) => page.setViewport({ width: 900, height: 500 }),
  },
  'Clear, after a wheel up': {
    deltaY: -2000,
    change: (page) => page.evaluate(() => window.clear('session-terminal:s')),
  },
})) {
  test(`a terminal follows its output from its end on through ${name}`, async (t) => {
    const pc = await desktop(t);
    const { core } = pc;
    const { page } = await pc.open('main', { width: 900, height: 300 });
    await page.evaluate(() => window.showPanel());
    await until(page, () => document.querySelector('.xterm-rows'));
    await printParsed(core, 0, 300);
    await until(page, () => window.rows().includes('line 300;'));
    const box = await (await page.$('.xterm-screen')).boundingBox();
    await page.mouse.move(box.x + 20, box.y + 60);
    await page.mouse.wheel({ deltaY });
    await drawnRows(page);
    const frames = await holdFrames(page);
    await change(page);
    await frames.passed();
    await printParsed(core, 300, 40);
    await frames.letGo();
    await until(page, () => window.rows().includes('line 340;'));
    assert.deepEqual(pc.errors, []);
  });
}

/** Sets the browser's own zoom, which only its settings page can, until `t` ends. A tab that goes to that page changes its process and
 *  Puppeteer loses the frame: the tab is made with the address, and spoken to once the page's own script context is there. */
async function browserZoom(t, browser) {
  const session = await browser.target().createCDPSession();
  const { targetId } = await session.send('Target.createTarget', { url: 'chrome://settings/' });
  const target = await browser.waitForTarget((one) => one.url().startsWith('chrome://settings'));
  const settings = await target.createCDPSession();
  const ready = new Promise((resolve) => {
    settings.on('Runtime.executionContextCreated', ({ context }) => {
      if (context.origin === 'chrome://settings' && context.auxData?.isDefault) resolve(context.id);
    });
  });
  await settings.send('Runtime.enable');
  const contextId = await ready;
  const set = async (factor) => {
    const { exceptionDetails } = await settings.send('Runtime.evaluate', {
      contextId,
      expression: `new Promise((resolve) => chrome.settingsPrivate.setDefaultZoom(${factor}, resolve))`,
      awaitPromise: true,
    });
    assert.equal(exceptionDetails, undefined);
  };
  t.after(async () => {
    await set(1);
    await session.send('Target.closeTarget', { targetId });
    await session.detach();
  });
  return set;
}

test('a printing terminal stays at its end as the zoom, or its pane at a zoom, changes', async (t) => {
  const pc = await desktop(t);
  const { core } = pc;
  const { page } = await pc.open('main', { width: 900, height: 700 });
  const setZoom = await browserZoom(t, page.browser());
  const zoom = async (factor) => {
    await setZoom(factor);
    await page.waitForFunction((value) => Math.abs(devicePixelRatio - value) < 0.001, { polling: 20 }, factor);
  };
  await page.bringToFront();
  await zoom(0.67);
  const pane = (height) =>
    page.evaluate((pixels) => {
      document.getElementById('root').style.height = `${pixels}px`;
    }, height);
  await pane(301);
  await page.evaluate(() => window.showPanel());
  await until(page, () => document.querySelector('.xterm-rows'));
  let last = 0;
  const print = async (count) => {
    await printParsed(core, last, count);
    last += count;
  };
  const atEnd = () => until(page, (line) => window.rows().includes(`line ${line};`), last);
  const fitted = async (change) => {
    const before = core.sizes.length;
    await change();
    await waitFor(() => core.sizes.length > before);
  };
  const lateFrame = async (name, change) => {
    t.diagnostic(name);
    await fitted(async () => {
      const frames = await holdFrames(page);
      await change();
      await frames.passed();
      await print(40);
      await frames.letGo();
    });
    await atEnd();
  };
  // With so many lines the end of the scroll area, in whole pixels, is more than one off where the browser stands at it.
  await print(396);
  await atEnd();
  await lateFrame('a pane of 301 px grows to 475', () => pane(475));
  await fitted(() => pane(305));
  await print(540 - last);
  await atEnd();
  await lateFrame('a pane of 305 px grows to 493', () => pane(493));
  for (const factor of [1.25, 1, 1.25, 0.8, 0.9]) await lateFrame(`zoom ${factor}`, () => zoom(factor));
  assert.deepEqual(pc.errors, []);
});

test('a full-screen program is drawn as it stands, and the last tab closed ends the window and its shell', async (t) => {
  const pc = await desktop(t);
  const main = await pc.open('main', { width: 700, height: 400 });
  await main.page.evaluate(() => window.showPanel());
  await until(main.page, () => document.querySelector('.xterm-rows'));
  pc.core.print('$ htop\r\n\x1b[?1049h\x1b[?25l\x1b[2J\x1b[1;1HCPU 1%\x1b[3;1H\x1b[7mPID USER\x1b[0m');
  // More than the core's replay holds: what began the program is no longer in it.
  for (let index = 1; index <= 80; index += 1) pc.core.print(`\x1b[1;5H${index}%`);
  await until(main.page, () => window.rows()[0] === 'CPU 80%');
  const drawn = (await main.page.evaluate(() => window.rows())).filter(Boolean);

  const part = { kind: 'terminal', sessionId: 's' };
  const separate = await pc.open('separate', { width: 700, height: 400 });
  const handover = await main.page.evaluate((whole) => {
    const collected = window.collect(whole);
    return collected.then((given) => {
      window.hide();
      return given;
    });
  }, part);
  await separate.page.bringToFront();
  await separate.page.evaluate((whole, given) => window.showSeparate(whole, given), part, handover);
  await until(separate.page, () => window.rows()[0] === 'CPU 80%');
  assert.deepEqual((await separate.page.evaluate(() => window.rows())).filter(Boolean), drawn);
  assert.equal(await separate.page.evaluate(() => Boolean(document.querySelector('.xterm-cursor'))), false);
  pc.core.print('\x1b[1;5H9%\x1b[K\x1b[?1049l\x1b[?25h$ back');
  await until(separate.page, () => window.rows().slice(0, 2).join('|') === '$ htop|$ back');

  await separate.page.click('.browser-tab-new');
  await until(separate.page, () => window.strip().length === 2);
  const [kept, added] = await separate.page.evaluate(() => window.strip());
  assert.equal(kept, FIRST);
  await separate.page.click('.browser-tab:nth-child(2) .browser-tab-close');
  await until(separate.page, () => window.strip().length === 1);
  assert.equal(await separate.page.evaluate(() => Boolean(window.ended)), false);
  await separate.page.click('.browser-tab-close');
  await until(separate.page, () => window.ended);
  // Drawn once more without a tab, the window makes none in place of the last.
  await separate.page.evaluate(() => new Promise((resolve) => requestAnimationFrame(() => setTimeout(resolve, 0))));
  assert.deepEqual(await separate.page.evaluate(() => window.strip()), []);
  assert.deepEqual([...separate.disposed].sort(), [...separate.started].sort(), 'every shell of the window is ended');
  assert.deepEqual([...separate.disposed], [added, FIRST]);
  await separate.page.close();
  await until(main.page, () => window.tabs().length === 0);
  assert.deepEqual(pc.errors, []);
});

test('the tabs closed with their window end as by their own X, those opened there too, and the panel goes on without them', async (t) => {
  const pc = await desktop(t);
  const main = await pc.open('main', { width: 700, height: 400 });
  await main.page.evaluate(() => {
    window.twoTabs();
    window.showPanel();
  });
  await until(main.page, () => window.strip().length === 2 && document.querySelector('.xterm-rows'));
  const [, second] = await main.page.evaluate(() => window.tabs());
  const separate = await pc.open('separate', { width: 700, height: 400 });
  const handover = await main.page.evaluate((part) => window.collect(part), PART);
  await separate.page.bringToFront();
  await separate.page.evaluate((part, given) => window.showSeparate(part, given), PART, handover);
  await until(separate.page, () => window.strip().length === 1);
  await separate.page.click('.browser-tab-new');
  await until(separate.page, () => window.strip().length === 2);
  const [, made] = await separate.page.evaluate(() => window.strip());
  const left = await separate.page.evaluate((part) => window.collect(part), PART);
  await separate.page.close();
  await main.page.bringToFront();
  await main.page.evaluate((part, given) => window.end(part, given), PART, left);
  await waitFor(() => main.disposed.size === 2);
  assert.deepEqual([...main.disposed].sort(), [FIRST, made]);
  assert.deepEqual(await main.page.evaluate(() => [window.tabs(), window.strip()]), [[second], [second]]);
  assert.deepEqual(pc.errors, []);
});
