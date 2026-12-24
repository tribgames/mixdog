import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import test from 'node:test';
import { appStyles } from './test-support/app-styles.mjs';
import { build } from './test-support/cached-build.mjs';
import { freshPage, launchWithWebgl } from './test-support/shared-chrome.mjs';

const xtermCss = createRequire(import.meta.url).resolve('@xterm/xterm/css/xterm.css');

/** Two of xterm's DOM-rendered terminals: `app` as TerminalPane mounts it, `own` with xterm's own cursor loop. */
async function openTerminals(t) {
  const bundle = await build({
    stdin: {
      contents: `
        import { WebglAddon } from '@xterm/addon-webgl';
        import { Terminal } from '@xterm/xterm';
        import { blinkTerminalCursor } from './terminal-cursor-blink';
        window.WebglAddon = WebglAddon;
        window.terminals = {};
        // The cursor's steps in progress.
        window.timers = new Set();
        const { setInterval, clearInterval } = window;
        window.setInterval = (run, ms) => {
          const timer = setInterval(run, ms);
          if (ms === 500) window.timers.add(timer);
          return timer;
        };
        window.clearInterval = (timer) => {
          window.timers.delete(timer);
          clearInterval(timer);
        };
        window.openTerminal = (id) => {
          const term = new Terminal({
            allowProposedApi: true,
            cursorBlink: true,
            cursorStyle: 'bar',
            theme: { cursor: '#e9e9e9', foreground: '#e9e9e9', cursorAccent: '#121215', background: '#121215' },
          });
          const host = document.getElementById(id);
          term.open(host);
          window.terminals[id] = term;
          if (id === 'app') window.stopBlink = blinkTerminalCursor(term, host);
        };`,
      resolveDir: import.meta.dirname,
      loader: 'ts',
    },
    bundle: true,
    format: 'iife',
    write: false,
  });
  const page = await freshPage(t, { launch: launchWithWebgl });
  await page.setViewport({ width: 900, height: 900 });
  await page.setContent(
    `<!doctype html><html data-mixdog-theme="dark"><head><style>${await readFile(xtermCss, 'utf8')}\n${await appStyles()}</style></head>
     <body><div class="dock-terminal" id="app" style="height:400px"></div><div id="own" style="height:400px"></div></body></html>`
  );
  await page.addScriptTag({ content: bundle.outputFiles[0].text });
  const cdp = await page.createCDPSession();
  await cdp.send('Emulation.setFocusEmulationEnabled', { enabled: true });
  await page.evaluate(() => {
    for (const id of ['app', 'own']) window.openTerminal(id);
    window.frames = async (count) => {
      for (let frame = 0; frame < count; frame += 1) await new Promise(requestAnimationFrame);
    };
    window.until = async (holds) => {
      while (!holds()) await window.frames(1);
    };
    window.print = async (id, data) => {
      await new Promise((resolve) => window.terminals[id].write(data, resolve));
      await window.frames(2);
    };
    window.off = () => document.getElementById('app').hasAttribute('data-cursor-off');
    window.cursorOf = (id) => document.querySelector(`#${id} .xterm-cursor-blink`);
    window.lookOf = (id) => {
      const { boxShadow, borderBottomStyle, backgroundColor, color } = getComputedStyle(window.cursorOf(id));
      // Animated to `none`, a shadow reads as a transparent one.
      return { boxShadow: boxShadow.replace(/^rgba\(0, 0, 0, 0\).*/, 'none'), borderBottomStyle, backgroundColor, color };
    };
  });
  return page;
}

/** The window's main-thread frames in a second with the terminal `id` focused. */
async function mainFrames(page, id) {
  await page.evaluate(async (id) => {
    window.terminals[id].focus();
    await window.until(() => window.cursorOf(id));
    await window.frames(5);
  }, id);
  await page.tracing.start({ categories: ['cc'] });
  await new Promise((resolve) => setTimeout(resolve, 1000));
  const { traceEvents } = JSON.parse(new TextDecoder().decode(await page.tracing.stop()));
  return traceEvents.filter(({ name, ph }) => name === 'ProxyMain::BeginMainFrame' && (ph === 'X' || ph === 'B')).length;
}

test("a focused terminal's cursor asks for a frame when it changes, not at every screen refresh", async (t) => {
  const page = await openTerminals(t);
  const frames = { own: await mainFrames(page, 'own'), app: await mainFrames(page, 'app') };
  t.diagnostic(`main frames a second: ${JSON.stringify(frames)}`);
  assert.ok(frames.own > 20, `xterm's own loop runs on the main thread: ${JSON.stringify(frames)}`);
  assert.ok(frames.app <= 12, `the stepped cursor takes the frames it changes in: ${JSON.stringify(frames)}`);
});

/** The cells an application or the user puts under a cursor, each coloured by an inline style of xterm's. */
const CELLS = ['plain', 'true colour', 'selected', 'search mark'];

test("the stepped cursor shows what xterm's loop shows, in each shape and over each kind of cell", async (t) => {
  const page = await openTerminals(t);
  // DECSCUSR's blinking shapes.
  for (const [shape, code] of Object.entries({ block: 1, underline: 3, bar: 5 })) {
    for (const cell of CELLS) {
      const looks = await page.evaluate(
        async (code, cell) => {
          const looks = {};
          for (const id of ['own', 'app']) {
            const term = window.terminals[id];
            term.focus();
            term.reset();
            const colour = cell === 'true colour' ? '\x1b[38;2;250;250;210;48;2;20;40;90m' : '';
            await window.print(id, `\x1b[${code} q${colour}word\x1b[0m\x1b[H`);
            if (cell === 'selected') term.select(0, 0, 4);
            if (cell === 'search mark') {
              term.registerDecoration({
                marker: term.registerMarker(0),
                width: 4,
                backgroundColor: '#fff2b0',
                foregroundColor: '#fafad2',
                layer: 'top',
              });
            }
            await window.frames(3);
            if (id === 'own') {
              const [loop] = window.cursorOf(id).getAnimations();
              loop.pause();
              loop.currentTime = 100;
              const on = window.lookOf(id);
              loop.currentTime = 600;
              looks[id] = { on, off: window.lookOf(id) };
              continue;
            }
            const host = document.getElementById(id);
            const lookWhen = (off) => {
              host.toggleAttribute('data-cursor-off', off);
              return window.lookOf(id);
            };
            looks[id] = { on: lookWhen(false), off: lookWhen(true) };
          }
          return looks;
        },
        code,
        cell
      );
      assert.deepEqual(looks.app, looks.own, `${shape} over ${cell}`);
      assert.notDeepEqual(looks.app.on, looks.app.off, `${shape} over ${cell}`);
    }
  }
});

test('the cursor shows at once when it moves, and holds once the terminal is left', async (t) => {
  const page = await openTerminals(t);
  const states = await page.evaluate(async () => {
    const term = window.terminals.app;
    term.focus();
    await window.until(window.off);
    await window.print('app', 'x');
    const moved = window.off();
    await window.until(window.off);
    term.blur();
    const left = { off: window.off(), timers: window.timers.size };
    term.focus();
    await window.until(window.off);
    window.stopBlink();
    return { moved, left, stopped: { off: window.off(), timers: window.timers.size } };
  });
  const held = { off: false, timers: 0 };
  assert.deepEqual(states, { moved: false, left: held, stopped: held });
});

test('no timer runs while the page is hidden, and the cursor is shown on the return', async (t) => {
  const page = await openTerminals(t);
  const states = await page.evaluate(async () => {
    const see = (state) => {
      Object.defineProperty(document, 'visibilityState', { configurable: true, get: () => state });
      document.dispatchEvent(new Event('visibilitychange'));
      return { off: window.off(), timers: window.timers.size };
    };
    window.terminals.app.focus();
    await window.until(window.off);
    return { hidden: see('hidden'), back: see('visible') };
  });
  assert.deepEqual(states, { hidden: { off: false, timers: 0 }, back: { off: false, timers: 1 } });
});

test('a timer runs only where the DOM renderer draws a blinking cursor, which starts shown', async (t) => {
  const page = await openTerminals(t);
  const states = await page.evaluate(async () => {
    const term = window.terminals.app;
    const states = {};
    const after = async (name, sequence) => {
      await window.print('app', sequence);
      states[name] = { off: window.off(), timers: window.timers.size };
    };
    term.focus();
    await window.until(window.off);
    await after('hidden', '\x1b[?25l');
    await after('shown again', '\x1b[?25h');
    await window.until(window.off);
    await after('steady', '\x1b[2 q');
    await after('blinking again', '\x1b[1 q');
    await window.until(window.off);
    term.loadAddon(new window.WebglAddon());
    await after('WebGL', 'x');
    return states;
  });
  const held = { off: false, timers: 0 };
  const blinks = { off: false, timers: 1 };
  assert.deepEqual(states, {
    hidden: held,
    'shown again': blinks,
    steady: held,
    'blinking again': blinks,
    WebGL: held,
  });
});