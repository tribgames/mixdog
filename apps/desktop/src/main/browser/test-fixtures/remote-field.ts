/**
 * Fixture for remote-field.electron.test.mjs: a hidden page with text, password
 * and one-time code fields of its own, in open and closed shadow roots, in a
 * same-origin frame, in an out-of-process one and in one nested inside that.
 * Real clicks move the focus. Prints `REMOTE_FIELD_RESULT <json>`: what the
 * focus reader said after each of them.
 */
import { createServer } from 'node:http';
import type { AddressInfo } from 'node:net';
import { setTimeout as pause } from 'node:timers/promises';
import { app, BrowserWindow } from 'electron';

import type { DesktopRemoteBrowserFocusedField } from '../../../shared/contract-browser';
import { createBrowserGuestCdp } from '../cdp';
import { BrowserGuestStateStore } from '../host-state';
import { createFocusMemory, createFocusReader } from '../remote-field';

// Electron would show an uncaught error in a dialog on the screen.
const fail = (error: unknown) => {
  process.stderr.write(`${(error as Error)?.stack ?? error}\n`);
  app.exit(1);
};
process.on('uncaughtException', fail);
app.setPath('userData', String(process.env.REMOTE_FIELD_DIRECTORY));
app.commandLine.appendSwitch('site-per-process');
app.commandLine.appendSwitch('no-proxy-server');

const FIELD = 'position:absolute;left:0;width:90px;height:20px;box-sizing:border-box;margin:0';
const field = (id: string, top: number, attributes: string) =>
  `<input id="${id}" style="${FIELD};top:${top}px" value="hunter2" ${attributes}>`;
const frame = (src: string, top: number, height: number) =>
  `<iframe src="${src}" style="position:absolute;left:0;top:${top}px;width:300px;height:${height}px;border:0"></iframe>`;

const pages: Record<string, (port: number) => string> = {
  '/': (port) => `${field('name', 0, '')}${field('password', 40, 'type="password"')}
    ${field('code', 80, 'autocomplete="section-a one-time-code" inputmode="numeric"')}
    <div id="open" style="position:absolute;top:120px"></div>
    <div id="closed" tabindex="-1" style="position:absolute;top:160px"></div>
    <div id="plain" tabindex="0" style="${FIELD};top:200px"></div>
    ${frame('/inner', 240, 80)}${frame(`http://a.localhost:${port}/outer`, 340, 160)}
    <script>
      const inside = ${JSON.stringify(field('secret', 0, 'type="password"') + field('text', 20, ''))};
      document.querySelector('#open').attachShadow({ mode: 'open' }).innerHTML = inside;
      document.querySelector('#closed').attachShadow({ mode: 'closed' }).innerHTML = inside;
    </script>`,
  '/inner': () => field('secret', 0, 'type="password"') + field('text', 40, ''),
  '/outer': (port) =>
    field('secret', 0, 'type="password"') + field('text', 40, '') + frame(`http://b.localhost:${port}/nested`, 80, 80),
  '/later': () => field('later', 0, 'type="password"'),
  '/nested': () => `${field('secret', 0, 'type="password"')}${field('text', 40, '')}
    <div id="closed" tabindex="-1" style="position:absolute;top:60px"></div>
    <script>
      document.querySelector('#closed').attachShadow({ mode: 'closed' }).innerHTML =
        ${JSON.stringify(field('unseen', 0, 'type="password"'))};
    </script>`,
};

/** Where to click, by step. */
const STEPS: Array<[string, number]> = [
  ['name', 10],
  ['password', 50],
  ['code', 90],
  ['open shadow secret', 130],
  ['open shadow text', 150],
  ['closed shadow secret', 170],
  ['closed shadow text', 190],
  ['plain', 210],
  ['frame secret', 250],
  ['frame text', 290],
  ['process secret', 350],
  ['process text', 390],
  ['nested secret', 430],
  ['nested text', 470],
  ['nested closed shadow', 490],
  ['password again', 50],
];

async function run() {
  await app.whenReady();
  const server = createServer((request, response) => {
    response.setHeader('Content-Type', 'text/html');
    response.end(
      `<!doctype html><body style="margin:0">${pages[request.url ?? '']?.((server.address() as AddressInfo).port) ?? ''}`
    );
  });
  await new Promise<void>((resolve) => server.listen(0, resolve));
  const { port } = server.address() as AddressInfo;
  const state = new BrowserGuestStateStore();
  const cdp = createBrowserGuestCdp({ state, interceptFetchPatterns: () => [], matchInterceptRule: () => undefined });
  const window = new BrowserWindow({ show: false, width: 600, height: 700, webPreferences: { sandbox: true } });
  const guest = window.webContents;
  const attached = await cdp.guestDebugger(guest);
  await guest.loadURL(`http://127.0.0.1:${port}/`);

  let latest: DesktopRemoteBrowserFocusedField | null | undefined;
  const ask = createFocusReader(
    { port: attached, sessions: () => state.peek(guest)?.cdpSessions, focusedFrame: () => guest.focusedFrame },
    createFocusMemory(),
    (found) => {
      latest = found;
    }
  );
  /** What the reader says once the page has settled after a step. */
  const read = async () => {
    await pause(150);
    latest = undefined;
    for (let tries = 0; tries < 100 && latest === undefined; tries += 1) {
      ask();
      await pause(20);
    }
    return latest;
  };
  // The nested frame's own process attaches last.
  await pause(1_000);
  const results: Record<string, unknown> = {
    sessions: [...(state.peek(guest)?.cdpSessions.values() ?? [])].length,
    none: await read(),
  };
  const click = async (y: number) => {
    for (const type of ['mousePressed', 'mouseReleased']) {
      await attached.sendCommand('Input.dispatchMouseEvent', { type, x: 20, y, button: 'left', clickCount: 1 });
    }
  };
  for (const [name, y] of STEPS) {
    await click(y);
    results[name] = await read();
  }
  const page = (script: string) => guest.executeJavaScript(`${script}; undefined`);
  await page(`document.querySelector('#password').type = 'text'`);
  results['password shown'] = await read();
  await page(`document.querySelector('#password').type = 'password'`);
  results['password hidden'] = await read();
  await page(`document.activeElement.blur()`);
  results.blurred = await read();
  // A page busy for longer than any command's deadline is only waited for.
  void page(`{ const end = Date.now() + 1500; while (Date.now() < end); window.finished = true; }`);
  ask();
  await pause(1_800);
  results.finished = await guest.executeJavaScript('window.finished === true');
  // Another document in the frame: what was known of its script world is stale.
  await page(`document.querySelector('iframe').src = '/later'`);
  await pause(500);
  await click(250);
  results['frame navigated'] = await read();
  await guest.loadURL(`http://127.0.0.1:${port}/inner`);
  results.navigated = await read();
  process.stdout.write(`REMOTE_FIELD_RESULT ${JSON.stringify(results)}\n`);
  server.close();
  window.destroy();
  app.exit(0);
}

run().catch(fail);
