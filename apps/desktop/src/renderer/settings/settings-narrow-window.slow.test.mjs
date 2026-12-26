import assert from 'node:assert/strict';
import test from 'node:test';
import puppeteer from 'puppeteer-core';
import { createElement as h } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { appStyles } from '../test-support/app-styles.mjs';
import { Row } from '../ui/group.tsx';
import { Button } from '../ui/primitives.tsx';
import { Select } from '../ui/select.tsx';
import { Slider } from '../ui/slider.tsx';

// A 400px window: Settings in its narrow layout, the Connections page and a connection dialog over it, drawn with the
// app's own parts and styles.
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
const drawn = (...args) => renderToStaticMarkup(h(...args));
const time = (label, value) => h(Select, { key: label, width: 132, label, value, options: [{ value, label: value }] });
const NOTIFICATIONS = `
  <section class="settings-group"><header><h3>Quiet hours</h3></header><div class="settings-group-body">
    <div id="times">${drawn(Row, { title: 'Time', layout: 'auto' }, [time('Start', '22:00'), time('End', '08:00')])}</div>
    <div id="volume">${drawn(Row, { title: 'Notification volume', layout: 'auto' }, [
      h('span', { key: 'volume', className: 'notification-volume' }, h(Slider, { max: 100, step: 10, value: 70 })),
      h(Button, { key: 'test' }, 'Play test sound'),
    ])}</div>
  </div></section>`;
const CONNECTIONS = `
  <div class="conn-page">
    <div class="conn-card"><div class="conn-row"><span class="conn-tile"></span><div><strong>This PC</strong></div>${drawn(Button, { size: 'sm' }, 'Rename')}</div></div>
    <div class="conn-toolbar">
      ${drawn(Button, null, 'Open another PC')}
      ${drawn(Button, null, 'Connect SSH server')}
      ${drawn(Button, { variant: 'primary' }, 'Connect a device')}
    </div>
  </div>
  <div class="mx-dialog-layer mx-dialog-room"><section class="mx-dialog-card is-small" role="dialog" aria-modal="true">
    <header class="mx-dialog-head"><div class="mx-dialog-name"><h2>Connect a device</h2></div></header>
    <div class="mx-dialog-main"><div class="mx-dialog-content"><p>Scan the QR code with the Mixdog app on your phone.</p></div></div>
    <footer class="mx-dialog-foot"><span class="mx-dialog-gap"></span>${drawn(Button, { variant: 'quiet' }, 'Close')}</footer>
  </section></div>`;

let browser;
let styles;
test.before(async () => {
  styles = await appStyles();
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

test("in a narrow window a notification row's time pickers and volume controls stay beside or under its label, inside the row", async () => {
  const page = await open(SETTINGS(NOTIFICATIONS));
  const misplaced = await page.evaluate(() =>
    ['#times', '#volume'].flatMap((row) => {
      const box = document.querySelector(row).getBoundingClientRect();
      const label = document.querySelector(`${row} .mixdog-settings__row-title`).getBoundingClientRect();
      return [...document.querySelectorAll(`${row} :is(.mx-pick, .mx-slider, .mx-button)`)]
        .map((control) => [control.className, control.getBoundingClientRect()])
        .filter(([, rect]) => {
          const inside = rect.left >= box.left - 0.5 && rect.right <= box.right + 0.5;
          const overLabel =
            rect.left < label.right && rect.right > label.left && rect.top < label.bottom && rect.bottom > label.top;
          return !inside || overLabel || rect.width < 40;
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
    const page = [...document.querySelectorAll('.conn-page :is(.conn-card, .mx-button)')]
      .filter((node) => !within(node.getBoundingClientRect(), stage))
      .map((node) => node.textContent.trim() || node.className);
    const dialog = document.querySelector('.mx-dialog-card').getBoundingClientRect();
    return within(dialog, { left: 0, right: window.innerWidth }) ? page : [...page, 'the dialog'];
  });
  assert.deepEqual(outside, []);
  await page.close();
});
