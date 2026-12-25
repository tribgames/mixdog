/**
 * Fixture for page-lists.electron.test.mjs: a real page window of the Browser Use partition with the real page preload,
 * its lists opened with the mouse and the keys and answered through createBrowserPageLists. Prints `PAGE_LISTS_RESULT`.
 */
import { createServer } from 'node:http';
import type { AddressInfo } from 'node:net';
import { join } from 'node:path';
import { setTimeout as pause } from 'node:timers/promises';

import { app, BrowserWindow, ipcMain } from 'electron';

import { offscreenWindowOptions } from '../guest-lifecycle';
import { BrowserGuestStateStore } from '../guest-state';
import { createBrowserPageLists } from '../page-lists';
import { createBrowserPageWindow } from '../page-window';
import { createBrowserPartition } from '../partition';

app.setPath('userData', join(process.env.PAGE_LISTS_DIRECTORY!, 'profile'));
if (process.env.PAGE_LISTS_SOFTWARE === '1') app.disableHardwareAcceleration();
if (process.env.PAGE_LISTS_SCALE)
  app.commandLine.appendSwitch('force-device-scale-factor', process.env.PAGE_LISTS_SCALE);

const LOG = `<script>window.log = [];
for (const type of ['keydown', 'keyup', 'beforeinput', 'input', 'change', 'submit'])
  addEventListener(type, (event) => log.push(type + ':' + event.target.id + (event.isTrusted ? '' : ':untrusted')), true);
</script><style>* { box-sizing: border-box } select, input, iframe { position: absolute; width: 120px; height: 24px }</style>`;
const ROOT = (other: string) => `<!doctype html>${LOG}<body style="margin:0;height:3000px"><form>
<select id=s style="left:50px;top:60px"><option>one<option disabled>no<optgroup label=Group><option>two<option hidden>gone</optgroup>
<optgroup label=Off disabled><option>three</optgroup><option>four</select>
<select id=big style="left:200px;top:60px">${Array.from({ length: 600 }, (_, at) => `<option>row ${at}`).join('')}</select>
<select id=many multiple style="left:350px;top:60px;height:60px"><option>a<option>b</select>
<input id=field list=words style="left:50px;top:160px"><datalist id=words><option>apple<option>apricot<option value=pear>Birne</datalist>
</form><iframe id=frame src="${other}/frame" style="left:300px;top:200px;width:300px;height:200px;border:5px solid;padding:7px"></iframe>`;
const FRAME = `<!doctype html>${LOG}<body style="margin:0;height:900px"><select id=inner style="left:20px;top:30px"><option>x<option>y</select>`;

async function run(): Promise<void> {
  const keep = new BrowserWindow({ show: false });
  const server = createServer((request, response) => {
    response.setHeader('content-type', 'text/html');
    const { port } = server.address() as AddressInfo;
    response.end(request.url === '/frame' ? FRAME : ROOT(`http://localhost:${port}`));
  });
  await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve));
  const { port } = server.address() as AddressInfo;
  const partition = createBrowserPartition({
    windowSession: keep.webContents.session,
    assertResolvedResourceUrlAllowed: async () => {},
    downloadsDirectory: () => process.env.PAGE_LISTS_DIRECTORY!,
    sessionIdForGuest: () => undefined,
    defaultSessionId: 'none',
  });
  // Its dictionary download would outlive the test's directory.
  partition.session.setSpellCheckerEnabled(false);
  const state = new BrowserGuestStateStore();
  const { window, guest } = createBrowserPageWindow(offscreenWindowOptions());
  guest.on('paint', ({ texture }) => texture?.release());
  const cdp = (method: string, params: Record<string, unknown> = {}) => guest.debugger.sendCommand(method, params);
  const lists = createBrowserPageLists({
    ipc: ipcMain,
    partition: () => partition.session,
    state,
    press: (_guest, method, params) => cdp(method, params),
  });
  const results: Record<string, unknown> = {};
  try {
    window.setContentSize(800, 600);
    await guest.loadURL(`http://127.0.0.1:${port}/`);
    guest.debugger.attach('1.3');
    // An offscreen page takes no mouse for an out-of-process frame at its root (input-dispatch.ts).
    let frameSession = '';
    guest.debugger.on('message', (_event, method, params) => {
      if (method === 'Target.attachedToTarget') frameSession = params.sessionId;
    });
    await cdp('Target.setAutoAttach', { autoAttach: true, waitForDebuggerOnStart: false, flatten: true });
    await cdp('Emulation.setFocusEmulationEnabled', { enabled: true });
    await pause(300);
    const read = (script: string) => guest.executeJavaScript(script);
    const until = async (open: boolean) => {
      const end = Date.now() + 4_000;
      while (Boolean(lists.describe(guest, 'pane')) !== open && Date.now() < end) await pause(20);
      return lists.describe(guest, 'pane') ?? null;
    };
    const press = async (x: number, y: number, session?: string) => {
      for (const type of ['mousePressed', 'mouseReleased'])
        await guest.debugger.sendCommand(
          'Input.dispatchMouseEvent',
          { type, x, y, button: 'left', buttons: 1, clickCount: 1 },
          session
        );
    };
    const key = async (name: string, code: number) => {
      for (const type of ['rawKeyDown', 'keyUp'])
        await cdp('Input.dispatchKeyEvent', { type, key: name, code: name, windowsVirtualKeyCode: code });
    };
    const choose = async (index: number | null) => {
      const list = lists.describe(guest, 'pane');
      if (!list) return 'no list';
      return lists.choose(guest, { requestId: list.id, index }, cdp).then(
        () => 'sent',
        (error: Error) => error.message
      );
    };
    const page = () =>
      read(
        `({ s: s.value, big: big.value, field: field.value, open: !!document.querySelector('select:open'), log: log.splice(0) })`
      );

    state.for(guest).actor = 'agent';
    const engineOpen = async (open: boolean) => {
      const end = Date.now() + 4_000;
      while ((await read('s.matches(":open")')) !== open && Date.now() < end) await pause(20);
    };
    await press(100, 72);
    await engineOpen(true);
    await pause(200);
    results.agent = lists.describe(guest, 'pane') ?? null;
    await key('Escape', 27);
    await engineOpen(false);
    state.for(guest).actor = 'person';
    await page();

    await press(100, 72);
    results.select = await until(true);
    results.elsewhere = lists.describe(guest, 'client') ?? null;
    results.disabledChoice = await choose(1);
    results.stale = await lists.choose(guest, { requestId: 'list_0', index: 0 }, cdp).then(
      () => 'sent',
      (error: Error) => error.message
    );
    results.chosen = [await choose(4), await page()];
    await press(100, 72);
    await until(true);
    results.dismissed = [await choose(null), await page()];

    await read('big.focus()');
    await key('F4', 115);
    results.byKey = (await until(true))?.options.length;
    await page();
    results.far = [await choose(450), await page()];

    await press(400, 80);
    await pause(300);
    results.multiple = lists.describe(guest, 'pane') ?? null;

    await press(60, 172);
    await pause(100);
    await press(60, 172);
    results.suggestions = await until(true);
    await cdp('Input.insertText', { text: 'ap' });
    await pause(300);
    results.typed = lists.describe(guest, 'pane')?.options.map(({ label }) => label);
    await page();
    results.suggested = [await choose(1), await page()];
    await read('field.blur()');
    results.left = await page();

    await press(80, 42, frameSession);
    const nested = await until(true);
    results.nested = nested?.box;
    results.nestedChoice = await choose(1);
    const inner = guest.mainFrame.framesInSubtree.find((frame) => frame.url.endsWith('/frame'))!;
    results.nestedPage = await inner.executeJavaScript('[inner.value, log.splice(0)]');
    await press(80, 42, frameSession);
    await until(true);
    await read('scrollTo(0, 20)');
    results.afterScroll = await until(false);
    await pause(300);
    results.nativeAfterScroll = await inner.executeJavaScript('inner.matches(":open")');

    await press(100, 52);
    results.scrolledBox = (await until(true))?.box;
    await read('s.style.left = "70px"');
    await pause(300);
    results.movedBox = lists.describe(guest, 'pane')?.box;
    await read('s.remove()');
    results.afterRemoval = await until(false);
    guest.setZoomFactor(1.5);
    await pause(300);
    await press(250, 52);
    results.zoomed = (await until(true))?.box;
    await guest.loadURL(`http://127.0.0.1:${port}/again`);
    results.afterNavigation = lists.describe(guest, 'pane') ?? null;
  } finally {
    lists.dispose();
    window.destroy();
    keep.destroy();
    partition.dispose();
    server.close();
  }
  console.log(`PAGE_LISTS_RESULT ${JSON.stringify(results)}`);
}

void app
  .whenReady()
  .then(run)
  .then(
    () => app.exit(0),
    (error) => {
      console.error(error);
      app.exit(1);
    }
  );
