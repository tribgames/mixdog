/**
 * Fixture for part-windows.electron.test.mjs: the desktop's browser host with its real panes in two windows, a tab going
 * from the one to the other and back. No window comes on a screen. Prints `PART_WINDOWS_RESULT <json>`.
 */
import { readFileSync } from 'node:fs';
import { createServer } from 'node:http';
import type { AddressInfo } from 'node:net';
import { join } from 'node:path';
import { setTimeout as pause } from 'node:timers/promises';

import { app, BrowserWindow, screen, webContents, type WebContents } from 'electron';

import { registerBrowserIpc } from '../../ipc-browser';
import { createBrowserHost } from '../host';
import { overPageWindow } from '../over-page-view';
import { browserPageView, browserPageWindow } from '../page-window';
import { type BrowserPart, type BrowserViewPart, type BrowserPartWindows, separateBrowserHost } from '../part-views';

const directory = process.env.PART_WINDOWS_DIRECTORY as string;
const native = process.env.PART_WINDOWS_NATIVE === '1';
process.env.MIXDOG_DATA_DIR = join(directory, 'data');
process.env.MIXDOG_BROWSER_NATIVE_VIEW = native ? '1' : '0';
app.setPath('userData', join(directory, 'profile'));
app.commandLine.appendSwitch('no-proxy-server');
if (process.platform === 'win32') app.commandLine.appendSwitch('disable-features', 'CalculateNativeWinOcclusion');
app.on('window-all-closed', () => undefined);

const loads: Record<string, number> = {};
/** Takes the answer to the request a hung page waits on. */
let hung: (release: () => void) => void = () => undefined;
const server = createServer((request, response) => {
  const { pathname } = new URL(request.url ?? '/', 'http://localhost');
  if (pathname.startsWith('/pane.')) {
    response.setHeader('content-type', pathname.endsWith('css') ? 'text/css' : 'text/javascript');
    response.end(readFileSync(join(directory, pathname)));
    return;
  }
  if (pathname === '/hang') return void hung(() => response.end());
  response.setHeader('content-type', 'text/html; charset=utf-8');
  if (pathname === '/shell') {
    response.end(`<!doctype html><link rel="stylesheet" href="/pane.css">
      <style>html,body,#root{margin:0;height:100vh}</style><div id="root"></div><script src="/pane.js"></script>`);
    return;
  }
  loads[pathname] = (loads[pathname] ?? 0) + 1;
  const colour = pathname === '/moves' ? 'rgb(10,125,60)' : 'rgb(20,60,200)';
  response.end(`<!doctype html><title>${pathname.slice(1)}</title>
    <body style="margin:0;height:4000px;background:${colour}"><input id="field" style="position:fixed;left:20px;top:20px;width:200px;height:40px">
    <script>let ticks = 0; setInterval(() => { ticks += 1; }, 20);</script>`);
});

async function until<T>(what: string, read: () => Promise<T> | T): Promise<T> {
  const deadline = Date.now() + 15_000;
  let failure: unknown;
  for (;;) {
    const value = await Promise.resolve(read()).catch((error) => {
      failure = error;
      return null as T;
    });
    if (value) return value;
    if (Date.now() > deadline) throw new Error(`never: ${what}`, { cause: failure });
    await pause(30);
  }
}

/** Keeps the page's thread busy until the returned call lets it go. */
async function hang(page: WebContents): Promise<() => void> {
  const taken = new Promise<() => void>((resolve) => (hung = resolve));
  await page.executeJavaScript(
    `setTimeout(() => { const ask = new XMLHttpRequest(); ask.open('GET', '/hang', false); ask.send(); }); void 0`
  );
  return taken;
}

async function run(): Promise<unknown> {
  await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve));
  const origin = `http://127.0.0.1:${(server.address() as AddressInfo).port}`;
  const shell = (width: number, height: number): BrowserWindow => {
    const window = new BrowserWindow({
      ...{ show: false, focusable: false, skipTaskbar: true, x: -20_000, y: -20_000, width, height },
      // As the app's windows are framed; one filling a display for a page's fullscreen is not to be seen here.
      ...{ frame: true, titleBarStyle: 'hidden', titleBarOverlay: true, opacity: 0 },
      webPreferences: { preload: join(directory, 'preload.cjs'), backgroundThrottling: false },
    });
    window.webContents.on('console-message', ({ level, message }) => {
      if (level === 'error') console.error(message);
    });
    window.webContents.setWindowOpenHandler((details) => overPageWindow(window, details) ?? { action: 'deny' });
    window.showInactive();
    return window;
  };
  const main = shell(700, 600);
  const logged: Array<[string, Record<string, unknown>]> = [];
  let watcher: Parameters<BrowserPartWindows['watch']>[0] = () => undefined;
  const host = createBrowserHost(main, {
    ...{ hostId: 'part-windows', remoteSession: false, requestApproval: async () => true },
    onDiagnostic: (event, data) => logged.push([event, data]),
    separateWindows: {
      list: () => [],
      holder: () => null,
      watch: (listener) => {
        watcher = listener;
        return () => undefined;
      },
    },
  });
  const serve = (window: BrowserWindow, part?: BrowserViewPart) =>
    registerBrowserIpc({
      browserHost: part ? separateBrowserHost(host, part) : host,
      handle: (channel, listener) => window.webContents.ipc.handle(channel, listener),
    });
  serve(main);
  const inPage = (contents: WebContents, script: string) => contents.executeJavaScript(script);
  const strip = (window: BrowserWindow): Promise<Array<[string, boolean]>> =>
    inPage(
      window.webContents,
      `[...document.querySelectorAll('.browser-tab-select')].map((tab) => [tab.textContent, tab.getAttribute('aria-selected') === 'true'])`
    );
  /** The strip with the tab `title` selected: the pane reads it apart from the page's picture, which can come first. */
  const stripOf = async (window: BrowserWindow, title: string): Promise<Array<[string, boolean]>> =>
    (await until(`${title} selected in the strip`, async () => {
      const tabs = await strip(window);
      return tabs.some(([name, selected]) => selected && name === title) && tabs;
    })) || [];
  /** The page in the middle of the pane, as the window draws it: null while it draws none. */
  const drawn = async (window: BrowserWindow, page: WebContents): Promise<string | null> => {
    if (native)
      return window.contentView.children.some((view) => view === browserPageView(page)) ? page.getTitle() : null;
    return pictured(window);
  };
  const pictured = (window: BrowserWindow): Promise<string | null> =>
    inPage(
      window.webContents,
      `(() => {
        const face = document.querySelector('.browser-isolated-pixels > canvas, .browser-isolated-pixels > img');
        const box = face?.getBoundingClientRect();
        if (!box?.width || face.hidden) return null;
        if (face.dataset.stale !== undefined) return 'stale';
        // The picture of another size than the pane's would be a stretched one.
        const stretch = (face.width || face.naturalWidth) / (face.height || face.naturalHeight) / (box.width / box.height);
        if (Math.abs(stretch - 1) > 0.01) return 'stretched';
        const canvas = new OffscreenCanvas(1, 1);
        const context = canvas.getContext('2d');
        context.drawImage(face, -(face.width || face.naturalWidth) / 2, -(face.height || face.naturalHeight) / 2);
        const [red, green, blue] = context.getImageData(0, 0, 1, 1).data;
        return green > 100 && blue < 100 ? 'moves' : blue > 150 ? 'stays' : 'other ' + [red, green, blue];
      })()`
    );
  const paneSize = (window: BrowserWindow): Promise<string> =>
    inPage(
      window.webContents,
      `(() => { const box = document.querySelector('.browser-isolated-surface').getBoundingClientRect(); return Math.round(box.width) + 'x' + Math.round(box.height); })()`
    );
  const pageSize = (page: WebContents): Promise<string> => inPage(page, `innerWidth + 'x' + innerHeight`);
  const fits = async (window: BrowserWindow, page: WebContents): Promise<boolean> => {
    const [wantedWidth, wantedHeight] = (await paneSize(window)).split('x').map(Number);
    const [width, height] = (await pageSize(page)).split('x').map(Number);
    return Math.abs(wantedWidth - width) <= 1 && Math.abs(wantedHeight - height) <= 1;
  };
  const guest = async (): Promise<WebContents> =>
    webContents.fromId((await host.browserPageMetadata('s')).webContentsId) as WebContents;
  const control = async (action: Record<string, unknown>) =>
    host.browserPageControl('s', {
      ...action,
      documentId: (await host.browserPageMetadata('s')).documentId,
    } as Parameters<typeof host.browserPageControl>[1]);

  const open = async (path: string): Promise<WebContents> => {
    await until(`a page for ${path}`, async () => {
      await control({ type: 'navigate', url: `${origin}/${path}` });
      return true;
    });
    const opened = await guest();
    await until(`${path} loaded`, () => opened.getTitle() === path && !opened.isLoading());
    return opened;
  };

  /** A tab nothing was opened in yet, taken out: what the panes show of it for longer than one that stalls is allowed. */
  async function blankPage(): Promise<unknown> {
    const page = await guest();
    const watch = async (window: BrowserWindow) => {
      const seen = new Set<string>();
      for (const end = Date.now() + 6_500; Date.now() < end; await pause(50))
        seen.add(
          await inPage(
            window.webContents,
            `document.querySelector('.browser-remote-status')?.innerText ?? (document.querySelector('.browser-isolated-pixels > *') ? 'picture' : 'none')`
          )
        );
      return [...seen];
    };
    const panel = await watch(main);
    const tabId = (await host.browserPageMetadata('s')).tabs?.[0]?.id as string;
    const part: BrowserPart = { kind: 'browser', sessionId: 's', tabIds: [tabId] };
    const apart = shell(980, 760);
    serve(apart, part);
    watcher({ type: 'opened', part, contentsId: apart.webContents.id });
    // The panel folds as its last tab goes: for a moment no window shows the page.
    await main.loadURL('about:blank');
    await pause(500);
    await apart.loadURL(`${origin}/shell#${encodeURIComponent(JSON.stringify(part))}`);
    const window = await watch(apart);
    const result = { url: page.getURL(), panel, window, fits: await fits(apart, page) };
    await host.dispose();
    main.destroy();
    apart.destroy();
    return result;
  }

  await main.loadURL(`${origin}/shell`);
  await until('the panel with its first page', async () => (await strip(main)).length === 1);
  if (process.env.PART_WINDOWS_CASE === 'blank') return blankPage();
  const stays = await open('stays');
  await control({ type: 'new-tab' });
  const page = await open('moves');
  await inPage(
    page,
    `document.getElementById('field').value = 'half'; scrollTo(0, 700); history.pushState({}, '', '#later'); void 0`
  );
  await until('the page drawn in the panel', async () => (await drawn(main, page)) === 'moves');
  let mainSize = await until('its size', async () => (await fits(main, page)) && pageSize(page));
  const tabId = (await host.browserPageMetadata('s')).tabs?.find((tab) => tab.active)?.id as string;
  const facts = () => inPage(page, `[document.getElementById('field').value, scrollY, history.length, location.hash]`);
  /** It goes on running: its own count is never started over. */
  const counted: number[] = [];
  const count = async () => {
    const last = counted.at(-1) ?? 0;
    counted.push(
      (await until('the page running', async () => {
        const now = Number(await inPage(page, 'ticks'));
        return now > last && now;
      })) as number
    );
  };
  await count();
  const before = await facts();

  /** Whether the page itself is in its pane as something is dragged. */
  async function dragsOver(): Promise<Record<string, unknown>> {
    const shown = () => drawn(main, page);
    const gone = () => until('the page out of the way', async () => (await shown()) === null).then(() => null);
    const back = (after: string) => until(`the page back after ${after}`, shown);
    if (!main.webContents.debugger.isAttached()) main.webContents.debugger.attach('1.3');
    if (!page.debugger.isAttached()) page.debugger.attach('1.3');
    const data = { items: [{ mimeType: 'text/plain', data: 'x' }], dragOperationsMask: 1 };
    const drag = ({ debugger: devtools }: WebContents, type: string, x = 200, y = 200) =>
      devtools.sendCommand('Input.dispatchDragEvent', { type, x, y, data });
    const fire = (type: string) =>
      inPage(
        main.webContents,
        `void document.querySelector('.browser-tab').dispatchEvent(new DragEvent('${type}', { bubbles: true }))`
      );
    await fire('dragstart');
    const fromApp: Array<string | null> = [await gone()];
    await fire('dragend');
    fromApp.push(await back('a tab dragged'));

    // Gone again before the window has any event of it: let go over a page that does not take it, which it leaves.
    await drag(page, 'dragEnter');
    await drag(page, 'drop');
    await pause(400);
    const givenUp = await back('a drag given up over the page');

    await drag(page, 'dragEnter');
    const fromElsewhere: Array<string | null> = [await gone()];
    await drag(main.webContents, 'dragEnter');
    await drag(main.webContents, 'dragOver');
    await pause(300);
    fromElsewhere.push(await shown());
    await inPage(main.webContents, "addEventListener('dragover', (event) => event.preventDefault(), { once: true })");
    await drag(main.webContents, 'dragOver');
    await drag(main.webContents, 'drop');
    fromElsewhere.push(await back('a drag from elsewhere'));

    await inPage(
      page,
      `document.body.insertAdjacentHTML('beforeend', '<div id="own" draggable="true" style="position:fixed;left:20px;top:80px;width:60px;height:40px">own</div>')`
    );
    await page.debugger.sendCommand('Input.setInterceptDrags', { enabled: true });
    const mouse = (type: string, x: number, buttons: number) =>
      page.debugger.sendCommand('Input.dispatchMouseEvent', {
        ...{ type, x, y: 100, buttons, button: buttons || type === 'mouseReleased' ? 'left' : 'none', clickCount: 1 },
      });
    await inPage(page, `addEventListener('dragstart', () => { globalThis.dragging = true; }); void 0`);
    await mouse('mousePressed', 40, 1);
    await mouse('mouseMoved', 55, 1);
    await mouse('mouseMoved', 75, 1);
    await until('a drag of its own', () => inPage(page, 'globalThis.dragging'));
    await pause(300);
    const own = [await shown()];
    await drag(main.webContents, 'dragEnter');
    await pause(400);
    own.push(await shown());
    await drag(main.webContents, 'dragCancel');
    await drag(page, 'dragEnter');
    await drag(page, 'dragCancel');
    await mouse('mouseReleased', 75, 0);
    await page.debugger.sendCommand('Input.setInterceptDrags', { enabled: false });
    await inPage(page, `document.getElementById('own').remove()`);
    return { fromApp, givenUp, fromElsewhere, own };
  }

  const agent = async (command: Record<string, unknown>) =>
    (await host.commandRunner.execute(
      { session_id: 's', turn_id: 1, tab: tabId, ...command } as never,
      new AbortController().signal
    )) as { text?: string };

  /** What the page's own view must not lose: the app's keys and approvals, a syllable, and the way back to a picture. */
  async function keeps(): Promise<Record<string, unknown>> {
    const shell = main.webContents;
    const clear = async () => {
      await inPage(shell, `document.getElementById('asks')?.remove()`);
      await until('the page back', async () => (await drawn(main, page)) === 'moves' && fits(main, page));
    };

    // An approval over a page that hangs, and so gives no picture.
    await inPage(page, `globalThis.pressed = 0; addEventListener('mousedown', () => { pressed += 1; }, true); void 0`);
    const release = await hang(page);
    const place = await inPage(
      shell,
      `(() => {
        const face = document.querySelector('.browser-isolated-surface').getBoundingClientRect();
        globalThis.allowed = 0;
        document.body.insertAdjacentHTML('beforeend', '<section id="asks" class="approval-prompt" role="alertdialog" style="position:fixed;z-index:99;width:200px;height:80px;background:#fff"><button style="width:100%;height:100%" onclick="allowed += 1">Allow</button></section>');
        const asks = document.getElementById('asks');
        asks.style.left = face.x + 40 + 'px';
        asks.style.top = face.y + 40 + 'px';
        return new Promise((painted) => requestAnimationFrame(() => painted({ x: Math.round(face.x + 140), y: Math.round(face.y + 80) })));
      })()`
    );
    await until('the page away for the approval', async () => (await drawn(main, page)) === null);
    const approval = { allowed: 0, pressed: 0 };
    for (const type of ['mouseDown', 'mouseUp'] as const)
      shell.sendInputEvent({ type, ...place, button: 'left', clickCount: 1 });
    approval.allowed = await until('the approval clicked', () => inPage(shell, 'allowed'));
    release();
    approval.pressed = await inPage(page, 'pressed');
    await clear();

    // The app's keys with the keyboard in the page.
    await inPage(
      shell,
      `globalThis.keys = []; addEventListener('keydown', (event) => {
        keys.push(event.key);
        if (event.key !== 'j') return;
        event.preventDefault();
        event.stopImmediatePropagation();
      }, true); void 0`
    );
    await inPage(
      page,
      `globalThis.keys = []; addEventListener('keydown', (event) => keys.push(event.key), true); void 0`
    );
    const press = (keyCode: string, modifiers: Array<'control'>) => {
      for (const type of ['keyDown', 'keyUp'] as const) page.sendInputEvent({ type, keyCode, modifiers });
    };
    const zoom = page.getZoomFactor();
    press('J', ['control']);
    press('B', ['control']);
    press('A', ['control']);
    press('=', ['control']);
    await until('the page zoomed', () => page.getZoomFactor() > zoom);
    press('0', ['control']);
    await until('its zoom reset', () => page.getZoomFactor() === zoom);
    const keys = { app: await inPage(shell, 'keys'), page: await inPage(page, 'keys') };

    // A syllable begun, and something opens over the page.
    if (!page.debugger.isAttached()) page.debugger.attach('1.3');
    await inPage(
      page,
      `(() => {
        const field = document.getElementById('field');
        field.value = '';
        field.focus();
        globalThis.composed = [];
        for (const type of ['compositionstart', 'compositionend']) field.addEventListener(type, (event) => composed.push([type, event.data]));
      })()`
    );
    const syllable = async () => {
      await page.debugger.sendCommand('Input.imeSetComposition', { text: '하', selectionStart: 1, selectionEnd: 1 });
      await until('the syllable begun', () => inPage(page, `document.getElementById('field').value.endsWith('하')`));
    };
    await syllable();
    await inPage(
      shell,
      `document.body.insertAdjacentHTML('beforeend', '<div id="asks" role="dialog" aria-modal="true" style="position:fixed;inset:0;background:#fff">?</div>')`
    );
    await until('the page away for a dialog', async () => (await drawn(main, page)) === null);
    // The agent goes on with a page out of sight.
    await inPage(
      page,
      `document.body.insertAdjacentHTML('beforeend', '<button style="position:fixed;left:20px;top:200px">Go</button>')`
    );
    await agent({ action: 'snapshot' });
    await agent({ action: 'click', target: { role: 'button', name: 'Go', exact: true } });
    const driven = await agent({ action: 'evaluate', script: 'document.title + pressed' });
    const hidden = (await drawn(main, page)) === null;
    await clear();
    const composed = {
      events: await inPage(page, 'composed'),
      text: await inPage(page, `document.getElementById('field').value`),
    };
    await inPage(page, `document.getElementById('field').value = ''; void 0`);

    // The GPU process dies: pictures from then on.
    const gpu = app.getAppMetrics().find(({ type }) => type === 'GPU');
    if (!gpu) throw new Error('no GPU process');
    process.kill(gpu.pid);
    const off = () => logged.filter(([event]) => event === 'browser-native-view-off').map(([, data]) => data);
    await until('the line about it', () => off().length > 0);
    await until(
      'the page a picture',
      async () => (await drawn(main, page)) === null && (await pictured(main)) === 'moves'
    );
    await pause(600);
    const after = { lines: off(), native: await drawn(main, page) };
    return { approval, keys, composed, agent: [driven.text, hidden], after };
  }
  if (process.env.PART_WINDOWS_CASE === 'keeps') {
    const seen = await keeps();
    await host.dispose();
    main.destroy();
    return seen;
  }

  // Its fullscreen fills the window that shows it, never the hidden one it draws in.
  const fill = async () => {
    await page.executeJavaScript('document.documentElement.requestFullscreen()', true);
    return (
      !native ||
      until('its fullscreen', async () => {
        const { width } = screen.getDisplayMatching(main.getBounds()).bounds;
        return main.isFullScreen() && Number((await pageSize(page)).split('x')[0]) === width;
      })
    );
  };
  const filled = await fill();
  // A page that takes no part in it gives the window back all the same.
  if (native) {
    await inPage(page, 'document.exitFullscreen = () => new Promise(() => {}); void 0');
    await inPage(
      main.webContents,
      `document.body.insertAdjacentHTML('beforeend', '<div id="asks" role="dialog" aria-modal="true" style="position:fixed;inset:0;background:#fff">?</div>')`
    );
    await until('the window back for a dialog', async () => !main.isFullScreen() && (await drawn(main, page)) === null);
    await inPage(main.webContents, `document.getElementById('asks').remove()`);
    await until('the page back in its pane', async () => (await drawn(main, page)) === 'moves' && fits(main, page));
    await inPage(page, 'delete document.exitFullscreen; document.exitFullscreen()');
    await until('its own fullscreen over', () => inPage(page, '!document.fullscreenElement'));
    await fill();
    // Escape in a page that hangs.
    const release = await hang(page);
    for (const type of ['keyDown', 'keyUp'] as const) page.sendInputEvent({ type, keyCode: 'Escape' });
    await until('the window back after Escape', () => !main.isFullScreen());
    release();
  } else await inPage(page, 'document.exitFullscreen()');
  await pause(300);
  const ownShown = !native && browserPageWindow(page)?.isVisible() === true;
  await until('the size of the panel after it', async () => !main.isFullScreen() && (await fits(main, page)));
  // Electron gives a window back from fullscreen with its frame added to its size.
  mainSize = await pageSize(page);

  const drags = native ? await dragsOver() : null;

  // The agent works on it all the way out.
  await agent({ action: 'snapshot' });
  let moving = true;
  const work = (async () => {
    const answers: string[] = [];
    while (moving) answers.push((await agent({ action: 'evaluate', script: 'document.title' })).text ?? '');
    return answers;
  })();

  // Taken out.
  const part: BrowserPart = { kind: 'browser', sessionId: 's', tabIds: [tabId] };
  const apart = shell(980, 760);
  serve(apart, part);
  watcher({ type: 'opened', part, contentsId: apart.webContents.id });
  await apart.loadURL(`${origin}/shell#${encodeURIComponent(JSON.stringify(part))}`);
  await until('the page drawn in its window', async () => (await drawn(apart, page)) === 'moves');
  await until('the other page drawn in the panel', async () => (await drawn(main, stays)) === 'stays');
  await until('the size of its window', () => fits(apart, page));
  moving = false;
  const answers = await work;
  await count();
  const out = {
    facts: await facts(),
    strip: await stripOf(apart, 'moves'),
    selected: (await stripOf(main, 'stays')).filter(([, selected]) => selected).map(([title]) => title),
    mainKept: await fits(main, stays),
  };

  // Resized, and the main window starting over.
  let blanks = 0;
  const redrawn = async () => {
    const picture = await drawn(apart, page);
    if (picture === null) blanks += 1;
    return picture === 'moves';
  };
  apart.setSize(620, 520);
  await until(
    'the new size of its window',
    async () => (await fits(apart, page)) && (await pageSize(page)) !== mainSize
  );
  await until('the page drawn at that size', redrawn);
  await main.loadURL('about:blank');
  await main.loadURL(`${origin}/shell`);
  await until('the panel drawn again', async () => (await drawn(main, stays)) === 'stays');
  const reloaded = { drawn: await drawn(apart, page), fits: await fits(apart, page) };

  // The person types in it there; the agent works on it, wherever it stands.
  if (native) {
    page.sendInputEvent({ type: 'mouseDown', x: 100, y: 40, button: 'left', clickCount: 1 });
    page.sendInputEvent({ type: 'mouseUp', x: 100, y: 40, button: 'left', clickCount: 1 });
  } else {
    // The window takes no input events of the system: the pane gets the ones of its document.
    await inPage(
      apart.webContents,
      `(() => {
        Element.prototype.setPointerCapture = () => undefined;
        const face = document.querySelector('.browser-isolated-pixels > :first-child');
        const box = document.querySelector('.browser-isolated-surface').getBoundingClientRect();
        for (const [type, buttons] of [['pointerdown', 1], ['pointerup', 0]])
          face.dispatchEvent(new PointerEvent(type, { bubbles: true, cancelable: true, pointerId: 1, button: 0, buttons, detail: 1, clientX: box.x + 100, clientY: box.y + 40 }));
      })()`
    );
  }
  await until('the field focused', () => inPage(page, `document.activeElement.id === 'field'`));
  if (native) for (const type of ['keyDown', 'char', 'keyUp'] as const) page.sendInputEvent({ type, keyCode: 'Z' });
  else
    await inPage(
      apart.webContents,
      `(() => {
        const line = document.querySelector('.browser-isolated-input');
        line.value = 'Z';
        line.dispatchEvent(new InputEvent('input', { bubbles: true, data: 'Z', inputType: 'insertText' }));
      })()`
    );
  await until('the letter typed', () => inPage(page, `document.getElementById('field').value.includes('Z')`));
  await inPage(page, `document.getElementById('field').value = 'half'; void 0`);
  await agent({ action: 'snapshot' });
  const answered = await agent({ action: 'evaluate', script: `document.title + ' ' + scrollY` });

  // A pop-up belongs to it, and closes to it.
  await page.executeJavaScript(`window.open(${JSON.stringify(`${origin}/popup`)}, '_blank'); void 0`, true);
  const withPopup = await until('the pop-up in its strip', async () => {
    const tabs = await strip(apart);
    return tabs.length === 2 && tabs.some(([title]) => title.includes('popup')) && tabs;
  });
  const mainTabs = (await host.browserPageMetadata('s')).tabs?.map((tab) => tab.title);
  await inPage(
    apart.webContents,
    `[...document.querySelectorAll('.browser-tab')].find((tab) => tab.textContent.includes('popup')).querySelector('.browser-tab-close').click()`
  );
  await until('the pop-up closed', async () => (await strip(apart)).length === 1);
  await until('the page drawn after it', async () => (await drawn(apart, page)) === 'moves');

  // Back.
  watcher({ type: 'closed', part, contentsId: apart.webContents.id });
  apart.destroy();
  await until('the page drawn in the panel again', async () => (await drawn(main, page)) === 'moves');
  await until('the size of the panel again', async () => (await pageSize(page)) === mainSize);
  await count();
  const back = {
    facts: await facts(),
    strip: await stripOf(main, 'moves'),
    same: (await guest()) === page,
  };

  // Its last tab closed there ends the part.
  const again = shell(800, 600);
  serve(again, part);
  watcher({ type: 'opened', part, contentsId: again.webContents.id });
  await again.loadURL(`${origin}/shell#${encodeURIComponent(JSON.stringify(part))}`);
  await until('the page drawn there again', async () => (await drawn(again, page)) === 'moves');
  await inPage(again.webContents, `document.querySelector('.browser-tab-close').click()`);
  const closed = await until('the part ended', () => inPage(again.webContents, 'window.partEnded'));
  watcher({ type: 'closed', part, contentsId: again.webContents.id });
  again.destroy();
  const left = await until('the panel with its one tab', async () => {
    const tabs = await strip(main);
    return tabs.length === 1 && tabs;
  });

  const loaded = { ...loads };
  // The conversation in a window of its own has the panel beside it, and what the agent opens for it.
  const conversation: BrowserViewPart = { kind: 'conversation', sessionId: 's' };
  const beside = shell(720, 640);
  serve(beside, conversation);
  watcher({ type: 'opened', part: conversation, contentsId: beside.webContents.id });
  watcher({ type: 'live', part: conversation, contentsId: beside.webContents.id });
  await main.loadURL('about:blank');
  await beside.loadURL(`${origin}/shell#${encodeURIComponent(JSON.stringify(conversation))}`);
  await until('the panel drawn beside its conversation', async () => (await drawn(beside, stays)) === 'stays');
  await agent({ action: 'navigate', tab: 'agent', background: true, url: `${origin}/moves` });
  await agent({ action: 'open', tab: 'agent' });
  const agents = await guest();
  await until('the page of the agent there', async () => (await drawn(beside, agents)) === 'moves');
  const besideFits = await until('its size there', () => fits(beside, agents));
  const sizeBefore = await pageSize(agents);
  beside.setSize(900, 520);
  await until(
    'the new size beside it',
    async () => (await fits(beside, agents)) && (await pageSize(agents)) !== sizeBefore
  );
  await until('the page drawn at that size there', async () => (await drawn(beside, agents)) === 'moves');
  await inPage(
    beside.webContents,
    `(async () => {
      const { documentId } = await window.mixdogDesktop.browserPageMetadata('s');
      await window.mixdogDesktop.browserPageControl('s', { type: 'zoom', factor: 1.5, documentId });
    })()`
  );
  const conversationShows = { fits: besideFits, tabs: await stripOf(beside, 'moves'), zoom: agents.getZoomFactor() };
  watcher({ type: 'closed', part: conversation, contentsId: beside.webContents.id });
  beside.destroy();
  await main.loadURL(`${origin}/shell`);
  await until('the page of the agent in the panel', async () => (await drawn(main, agents)) === 'moves');

  await host.dispose();
  main.destroy();
  return {
    ...{ before, out, blanks, reloaded, withPopup, mainTabs, back, left, loads: loaded, counted, conversationShows },
    ownShown,
    filled,
    drags,
    worked: answers.length > 1 && answers.every((answer) => answer.includes('moves')),
    answered: answered.text,
    closed: closed > 0,
  };
}

void app
  .whenReady()
  .then(run)
  .then(
    (results) => {
      console.log(`PART_WINDOWS_RESULT ${JSON.stringify(results)}`);
      app.exit(0);
    },
    (error) => {
      console.error(error);
      app.exit(1);
    }
  );
