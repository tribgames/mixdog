import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import test from 'node:test';
import { appStyles } from './test-support/app-styles.mjs';
import { build } from './test-support/cached-build.mjs';
import { leftOutButTerminal } from './test-support/left-out-libraries.mjs';
import { freshPage, launchWithWebgl } from './test-support/shared-chrome.mjs';
import { VIRTUAL_CLOCK } from './test-support/virtual-clock.mjs';

const xtermCss = createRequire(import.meta.url).resolve('@xterm/xterm/css/xterm.css');

/** The app's own terminal pane over a scripted shell: `window.emit` is the shell's output, `window.lose` the GPU taking
 *  the context away. */
async function openPane(t) {
  const bundle = await build({
    stdin: {
      contents: `
        import { createRoot } from 'react-dom/client';
        import { liftItem } from './drag-lift.ts';
        window.liftItem = liftItem;
        const listeners = new Set();
        window.mixdogDesktop = {
          termEnsure: async (id) => ({ id, replay: '' }),
          termAttach: async () => null,
          termDetach() {},
          termDispose: async () => {},
          termAcknowledge() {},
          termResize() {},
          termWrite() {},
          termFocus() {},
          termProfiles: async () => [],
          subscribeTermData: (listener) => {
            listeners.add(listener);
            return () => listeners.delete(listener);
          },
          subscribeTermSizeOwner: () => () => {},
          subscribeTermActivity: () => () => {},
        };
        window.emit = (data) => { for (const listener of [...listeners]) listener({ id: 'shell', data }); };
        window.gl = () => [...document.querySelectorAll('.xterm-screen canvas')].map((canvas) => canvas.getContext('webgl2')).find(Boolean);
        window.lose = () => window.gl().getExtension('WEBGL_lose_context').loseContext();
        window.rows = () => document.querySelector('.xterm-rows')?.textContent ?? '';
        // What the pane cuts off the right end of each line.
        window.cut = () => document.querySelector('.xterm-screen').getBoundingClientRect().right - document.getElementById('root').getBoundingClientRect().right;
        window.mount = async () => {
          const { default: TerminalPane } = await import('./TerminalPane.tsx');
          createRoot(document.getElementById('root')).render(<TerminalPane terminalId="shell" cwd="C:/proj" active />);
        };
        // Opens and closes another terminal, count times.
        window.openAndClose = async (count) => {
          const { default: TerminalPane } = await import('./TerminalPane.tsx');
          const host = document.getElementById('other');
          for (let index = 0; index < count; index += 1) {
            const root = createRoot(host);
            root.render(<TerminalPane terminalId={'other-' + index} cwd="C:/proj" active />);
            while (!host.querySelector('canvas')) await new Promise(requestAnimationFrame);
            root.unmount();
          }
        };`,
      resolveDir: import.meta.dirname,
      loader: 'tsx',
    },
    bundle: true,
    format: 'iife',
    jsx: 'automatic',
    loader: { '.css': 'empty' },
    define: { 'import.meta.url': '"http://localhost/renderer/"' },
    logLevel: 'error',
    plugins: [leftOutButTerminal],
    write: false,
  });
  const page = await freshPage(t, { launch: launchWithWebgl });
  const errors = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.setViewport({ width: 1700, height: 500 });
  await page.setContent(
    `<!doctype html><html data-mixdog-theme="dark"><head><style>${await readFile(xtermCss, 'utf8')}\n${await appStyles()}</style></head>
     <body><div id="root" style="display:flex;width:1600px;height:400px"></div>
     <div id="other" style="display:flex;width:400px;height:90px"></div></body></html>`
  );
  // The terminal's library gives a lost context three seconds to come back.
  await page.evaluate(VIRTUAL_CLOCK);
  await page.addScriptTag({ content: bundle.outputFiles[0].text });
  await page.evaluate(() => window.mount());
  await page.waitForFunction(() => window.gl());
  return { page, errors };
}

test('a terminal whose WebGL context is lost keeps its text, shows what the shell prints next and fits its pane', async (t) => {
  const { page, errors } = await openPane(t);
  await page.evaluate(() => window.emit('printed before\r\n'));
  await page.evaluate(() => window.lose());
  await page.waitForFunction(() => !window.gl());
  await page.evaluate(() => window.emit('printed after\r\n'));
  await page.waitForFunction(() => window.rows().includes('printed after'), { timeout: 5000 }).catch(() => {});
  const rows = await page.evaluate(() => window.rows());
  assert.match(rows, /printed before/);
  assert.match(rows, /printed after/);
  // The DOM renderer's cells are wider than the WebGL ones, which are cut to whole pixels.
  await page.waitForFunction(() => window.cut() <= 0, { timeout: 5000 }).catch(() => {});
  assert.ok((await page.evaluate(() => window.cut())) <= 0, 'the last columns are inside the pane');
  assert.deepEqual(errors, []);
});
