// The session terminal in two windows of one browser: pages of one origin, each with its own connection to a scripted core,
// and the app's own panel, surface, xterm, storage, locks and channels between them.
import assert from 'node:assert/strict';
import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { pathToFileURL } from 'node:url';
import { appStyles } from '../test-support/app-styles.mjs';
import { build } from '../test-support/cached-build.mjs';
import { fakeTerminalCore } from '../test-support/fake-terminal-core.mjs';
import { freshContext } from '../test-support/shared-chrome.mjs';
import { waitFor } from '../test-support/wait-for.mjs';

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

async function desktop(t) {
  const folder = await mkdtemp(join(tmpdir(), 'terminal-windows-'));
  t.after(() => rm(folder, { recursive: true, force: true }));
  const file = join(folder, 'index.html');
  await writeFile(
    file,
    `<!doctype html><html data-mixdog-theme="dark"><head><meta charset="utf-8"><style>${await readFile(xtermCss, 'utf8')}\n${await appStyles()}</style></head>
     <body><div id="root" style="display:flex;width:100vw;height:100vh"></div></body></html>`
  );
  const script = (await bundled()).outputFiles[0].text;
  const context = await freshContext(t);
  const core = fakeTerminalCore({ id: FIRST, replayChars: 500 });
  const errors = [];
  return {
    core,
    errors,
    async open(name, viewport) {
      const page = await context.newPage();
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
      await page.goto(pathToFileURL(file).href);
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
      await page.addScriptTag({ content: script });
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
