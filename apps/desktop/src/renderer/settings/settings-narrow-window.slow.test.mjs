import assert from 'node:assert/strict';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { build } from '../test-support/cached-build.mjs';
import puppeteer from 'puppeteer-core';

// A 400px window: Settings in its narrow layout, the Connections page and a connection dialog over it, as the app draws
// them (its own classes and styles).
const SETTINGS = (page) => `
  <div class="mixdog-settings-layer">
    <section class="mixdog-settings mixdog-settings-v2" role="dialog">
      <aside class="mixdog-settings__rail"><nav></nav></aside>
      <div class="mixdog-settings__panel">
        <header class="mixdog-settings__header"><div class="mixdog-settings__header-title"><h2>Settings</h2></div></header>
        <div class="mixdog-settings__body"><div class="mixdog-settings__category-stage">${page}</div></div>
      </div>
    </section>
  </div>`;
const select = (value) =>
  `<div class="mx-select-root settings-select"><button type="button" class="mx-select-trigger"><span class="mx-select-value">${value}</span></button></div>`;
const NOTIFICATIONS = `
  <section class="settings-group"><header><h3>Quiet hours</h3></header><div class="settings-group-body">
    <div class="mixdog-settings__row" id="times">
      <div class="mixdog-settings__copy"><span class="mixdog-settings__row-title">Time</span></div>
      <div class="settings-row-control"><span class="notif-times">${select('22:00')}<span aria-hidden="true">–</span>${select('08:00')}</span></div>
    </div>
    <div class="mixdog-settings__row" id="volume">
      <div class="mixdog-settings__copy"><span class="mixdog-settings__row-title">Notification volume</span></div>
      <div class="settings-row-control notification-volume-control">
        <input type="range" min="0" max="100" step="10" value="70"><output>70%</output>
        <button type="button" class="settings-action">Play test sound</button>
      </div>
    </div>
  </div></section>`;
const CONNECTIONS = `
  <div class="conn-page">
    <div class="conn-card"><div class="conn-row"><span class="conn-tile"></span><div><strong>This PC</strong></div><button type="button" class="conn-btn conn-btn--sm">Rename</button></div></div>
    <div class="conn-toolbar">
      <button type="button" class="conn-btn">Open another PC</button>
      <button type="button" class="conn-btn">Connect SSH server</button>
      <button type="button" class="conn-btn conn-btn--primary conn-connect-device">Connect a device</button>
    </div>
  </div>
  <div class="settings-confirm-layer"><section class="conn-dialog" role="dialog" aria-modal="true">
    <header><div><h3>Connect a device</h3><p>Scan the QR code with the Mixdog app on your phone.</p></div></header>
    <footer><span class="conn-grow"></span><button type="button" class="conn-btn">Close</button></footer>
  </section></div>`;

let browser;
let styles;
test.before(async () => {
  const bundle = await build({
    stdin: {
      resolveDir: fileURLToPath(new URL('..', import.meta.url)),
      loader: 'css',
      contents:
        '@import "./font-faces.css"; @import "./ui/tokens.css"; @import "./styles.css"; @import "./desktop.css"; @import "./settings/settings.css";',
    },
    outfile: 'settings-narrow-window.css',
    bundle: true,
    write: false,
    loader: { '.woff': 'dataurl', '.woff2': 'dataurl', '.ttf': 'dataurl', '.svg': 'dataurl' },
  });
  styles = bundle.outputFiles[0].text;
  browser = await puppeteer.launch({
    ...(process.env.CHROME_PATH ? { executablePath: process.env.CHROME_PATH } : { channel: 'chrome' }),
    headless: true,
  });
});
test.after(() => browser?.close());

async function open(html) {
  const page = await browser.newPage();
  await page.setViewport({ width: 400, height: 600 });
  await page.setContent(`<!doctype html><html><body style="margin:0">${html}</body></html>`);
  await page.addStyleTag({ content: styles });
  await page.evaluate(() => document.fonts.ready);
  return page;
}

test("in a narrow window a notification row's time pickers and volume controls take the line under its label, inside the row", async () => {
  const page = await open(SETTINGS(NOTIFICATIONS));
  const misplaced = await page.evaluate(() =>
    ['#times', '#volume'].flatMap((row) => {
      const box = document.querySelector(row).getBoundingClientRect();
      const label = document.querySelector(`${row} .mixdog-settings__row-title`).getBoundingClientRect();
      return [...document.querySelectorAll(`${row} :is(.mx-select-root, input, output, button)`)]
        .filter((control) => !control.closest('.mx-select-root') || control.matches('.mx-select-root'))
        .map((control) => [
          control.tagName + (control.className ? `.${control.className}` : ''),
          control.getBoundingClientRect(),
        ])
        .filter(([, rect]) => {
          const inside = rect.left >= box.left - 0.5 && rect.right <= box.right + 0.5;
          const overLabel =
            rect.left < label.right && rect.right > label.left && rect.top < label.bottom && rect.bottom > label.top;
          return !inside || overLabel;
        })
        .map(
          ([name, rect]) =>
            `${row} ${name}: ${Math.round(rect.left)}..${Math.round(rect.right)} in ${Math.round(box.left)}..${Math.round(box.right)}`
        );
    })
  );
  assert.deepEqual(misplaced, []);
  await page.close();
});

test('in a narrow window the Connections page and a connection dialog stay inside the window', async () => {
  const page = await open(SETTINGS(CONNECTIONS));
  const outside = await page.evaluate(() => {
    const stage = document.querySelector('.mixdog-settings__category-stage').getBoundingClientRect();
    const within = (rect, frame) => rect.left >= frame.left - 0.5 && rect.right <= frame.right + 0.5;
    const page = [...document.querySelectorAll('.conn-page :is(.conn-card, .conn-btn)')]
      .filter((node) => !within(node.getBoundingClientRect(), stage))
      .map((node) => node.textContent.trim() || node.className);
    const dialog = document.querySelector('.conn-dialog').getBoundingClientRect();
    return within(dialog, { left: 0, right: window.innerWidth }) ? page : [...page, 'the dialog'];
  });
  assert.deepEqual(outside, []);
  await page.close();
});
