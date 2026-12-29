/**
 * Fixture for page-rest.electron.test.mjs: the desktop's browser host over pages that rest while nobody uses them. No window
 * comes on a screen and nothing sounds. Prints `PAGE_REST_RESULT <json>`.
 */
import { once } from 'node:events';
import { createServer } from 'node:http';
import type { AddressInfo } from 'node:net';
import { join } from 'node:path';
import { setTimeout as pause } from 'node:timers/promises';

import { app, BrowserWindow, nativeImage, webContents, type WebContents } from 'electron';

import {
  defaultBrowserPermissionPolicy,
  withBrowserPermissionDefault,
} from '../../../shared/browser-permission-policy';
import { createBrowserHost } from '../host';
import { browserPageDrawn, pageHosts } from '../page-hosts';
import { PAGE_REST_DELAY_MS } from '../page-power';
import { browserPageView, browserPageWindow } from '../page-window';

const directory = process.env.PAGE_REST_DIRECTORY as string;
const native = process.env.PAGE_REST_NATIVE === '1';
process.env.MIXDOG_DATA_DIR = join(directory, 'data');
process.env.MIXDOG_BROWSER_NATIVE_VIEW = native ? '1' : '0';
app.setPath('userData', join(directory, 'profile'));
app.commandLine.appendSwitch('no-proxy-server');
app.commandLine.appendSwitch('mute-audio');
// Chromium's own test picture for a camera.
app.commandLine.appendSwitch('use-fake-device-for-media-stream');
app.commandLine.appendSwitch('js-flags', '--expose-gc');
app.commandLine.appendSwitch('autoplay-policy', 'no-user-gesture-required');
if (process.platform === 'win32') app.commandLine.appendSwitch('disable-features', 'CalculateNativeWinOcclusion');
app.on('window-all-closed', () => undefined);

const RATE = 8_000;
const tone = (): Buffer => {
  const wav = Buffer.alloc(44 + RATE * 4);
  wav.write('RIFF', 0);
  wav.writeUInt32LE(36 + RATE * 4, 4);
  wav.write('WAVEfmt ', 8);
  wav.writeUInt32LE(16, 16);
  wav.writeUInt16LE(1, 20);
  wav.writeUInt16LE(1, 22);
  wav.writeUInt32LE(RATE, 24);
  wav.writeUInt32LE(RATE * 2, 28);
  wav.writeUInt16LE(2, 32);
  wav.writeUInt16LE(16, 34);
  wav.write('data', 36);
  wav.writeUInt32LE(RATE * 4, 40);
  for (let at = 0; at < RATE * 2; at += 1) wav.writeInt16LE(Math.sin((at * 440 * 6.283) / RATE) * 12_000, 44 + at * 2);
  return wav;
};
/** Writes down what a document is told, and could read, of being left. */
const TOLD = `<script>
  globalThis.told = [];
  for (const type of ['visibilitychange', 'webkitvisibilitychange', 'blur', 'focusout', 'focus', 'focusin'])
    addEventListener(type, ({ target }) => { told.push(type + ':' + (target.id || (target === window ? 'window' : 'page'))); }, true);
  globalThis.watch = () => setInterval(() => {
    if (document.hidden || document.visibilityState !== 'visible') told.push('hidden');
    if (!document.hasFocus()) told.push('unfocused');
  }, 5);
</script>`;

const server = createServer((request, response) => {
  const { pathname } = new URL(request.url ?? '/', 'http://localhost');
  if (pathname === '/tone.wav') {
    response.setHeader('content-type', 'audio/wav');
    response.end(tone());
    return;
  }
  response.setHeader('content-type', 'text/html; charset=utf-8');
  const { port } = server.address() as AddressInfo;
  const body: Record<string, string> = {
    '/menu': `${TOLD}<button id="open">Open</button><div id="menu" hidden style="position:fixed;top:200px">Rename</div><input id="other" aria-label="Other">
      <script>const menu = document.getElementById('menu'), open = document.getElementById('open');
        open.onclick = () => { menu.hidden = false; };
        open.onblur = window.onblur = () => { menu.hidden = true; };</script>`,
    '/framed': `${TOLD}<input id="outer" aria-label="Outer"><br><iframe src="http://localhost:${port}/frame"></iframe>`,
    '/frame': `${TOLD}<input id="inner" aria-label="Inner">`,
    '/paint': `<style>body{margin:0;height:100vh;background:rgb(200,30,60)}</style><script>
      let last = 0; globalThis.woke = 0;
      requestAnimationFrame(function frame() { const now = Date.now(); if (now - last > 500) woke = now; last = now; requestAnimationFrame(frame); });</script>`,
    '/draft': `${TOLD}<textarea id="text"></textarea>`,
    '/call': `<script>globalThis.frames = 0;
      requestAnimationFrame(function frame() { frames += 1; requestAnimationFrame(frame); });
      navigator.mediaDevices.getUserMedia({ video: true }).then((stream) => { globalThis.camera = stream; });</script>`,
    '/dropped': `<script>
      navigator.mediaDevices.getUserMedia({ video: true }).then((stream) => { globalThis.camera = stream; });</script>`,
    '/listening': `<script>(async () => {
      const [far, near] = globalThis.calls = [new RTCPeerConnection(), new RTCPeerConnection()];
      const told = async (one, description) => {
        await one.setLocalDescription(description);
        while (one.iceGatheringState !== 'complete') await new Promise((done) => setTimeout(done, 20));
        return one.localDescription;
      };
      near.addTransceiver('audio', { direction: 'recvonly' });
      const offer = await told(near, await near.createOffer());
      globalThis.unanswered = new RTCPeerConnection();
      await unanswered.setRemoteDescription(offer);
      await far.setRemoteDescription(offer);
      await near.setRemoteDescription(await told(far, await far.createAnswer()));
    })();</script>`,
    '/meeting': `<iframe src="/call"></iframe>`,
    '/song': `<audio src="/tone.wav" autoplay loop></audio>`,
  };
  response.end(`<!doctype html><title>${pathname.slice(1)}</title>${body[pathname] ?? ''}`);
});

async function until<T>(what: string, read: () => Promise<T> | T): Promise<NonNullable<T>> {
  for (const deadline = Date.now() + 10_000; Date.now() < deadline; await pause(5)) {
    const value = await read();
    if (value) return value;
  }
  throw new Error(`never: ${what}`);
}

const restful = () => pause(PAGE_REST_DELAY_MS + 400);
const inPage = (page: WebContents, script: string) => page.mainFrame.executeJavaScript(script);
/** What Chromium itself says, which the page's own world is not told. */
const really = (page: WebContents, script: string) =>
  page.executeJavaScriptInIsolatedWorld(990, [{ code: script }]) as Promise<unknown>;
const colourOf = (data: string): number[] => {
  const image = nativeImage.createFromBuffer(Buffer.from(data, 'base64'));
  const { width, height } = image.getSize();
  const [blue, green, red] = image.crop({ x: width >> 1, y: height >> 1, width: 1, height: 1 }).toBitmap();
  return [red, green, blue];
};

async function run(): Promise<unknown> {
  await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve));
  const origin = `http://127.0.0.1:${(server.address() as AddressInfo).port}`;
  const main = new BrowserWindow({
    ...{
      show: false,
      focusable: false,
      skipTaskbar: true,
      x: -20_000,
      y: -20_000,
      width: 800,
      height: 600,
      opacity: 0,
    },
    webPreferences: { backgroundThrottling: false },
  });
  main.showInactive();
  await main.loadURL('about:blank');
  const pages: WebContents[] = [];
  const host = createBrowserHost(main, {
    ...{ hostId: 'page-rest', remoteSession: false, requestApproval: async () => true },
    onGuest: (guest) => pages.push(guest),
    permissionPolicy: {
      policy: () => withBrowserPermissionDefault(defaultBrowserPermissionPolicy(), 'media:video', 'allow'),
      save: () => undefined,
    },
  });
  const agent = async (command: Record<string, unknown>) =>
    (await host.commandRunner.execute(
      { session_id: 's', turn_id: 1, ...command } as never,
      new AbortController().signal
    )) as { text: string; image?: { data: string } };
  const at = (path: string) => until(path, () => pages.find((page) => !page.isDestroyed() && page.getTitle() === path));
  const refOf = (text: string, name: string): string => {
    const line = text.split('\n').find((entry) => entry.includes(JSON.stringify(name)));
    const ref = line?.match(/\[(p\d+-s\d+-e\d+)\]/)?.[1];
    if (!ref) throw new Error(`no ${name} in ${text}`);
    return ref;
  };
  const inWindow = (page: WebContents) => {
    const view = browserPageView(page);
    return Boolean(view && browserPageWindow(page)?.contentView.children.includes(view));
  };

  /** The page at rest, however late this PC gets to it; an offscreen one is never hidden. */
  const rested = async (page: WebContents) => {
    await restful();
    if (native) await until('its rest', async () => (await really(page, 'document.visibilityState')) === 'hidden');
  };

  async function menu(): Promise<unknown> {
    const tab = 'menu';
    await agent({ action: 'navigate', url: `${origin}/menu`, background: true, tab });
    const { text } = await agent({ action: 'snapshot', tab });
    await agent({ action: 'click', ref: refOf(text, 'Open'), tab });
    const page = await at('menu');
    await inPage(page, 'told.length = 0; watch(); void 0');
    const rests: unknown[] = [];
    let after = '';
    for (let round = 0; round < 2; round += 1) {
      await rested(page);
      rests.push([inWindow(page), await really(page, 'document.visibilityState')]);
      after = (await agent({ action: 'snapshot', tab })).text;
    }
    const told = await inPage(page, 'told.splice(0)');
    const open = await inPage(page, '!menu.hidden');
    await agent({ action: 'click', ref: refOf(after, 'Other'), tab });
    return { rests, told, open, left: await inPage(page, `told.filter((entry) => entry.startsWith('blur'))`) };
  }

  async function framed(): Promise<unknown> {
    const tab = 'framed';
    await agent({ action: 'navigate', url: `${origin}/framed`, background: true, tab });
    const page = await at('framed');
    const { text } = await agent({ action: 'snapshot', tab });
    await agent({ action: 'click', ref: refOf(text, 'Inner'), tab });
    const [frame] = page.mainFrame.frames;
    await frame.executeJavaScript('told.length = 0; watch(); void 0');
    await rested(page);
    const { text: after } = await agent({ action: 'snapshot', tab });
    const told = await frame.executeJavaScript('told.splice(0)');
    await agent({ action: 'type', ref: refOf(after, 'Inner'), text: 'x', tab });
    const typed = await frame.executeJavaScript(`[document.getElementById('inner').value, told.splice(0)]`);
    await agent({ action: 'click', ref: refOf((await agent({ action: 'snapshot', tab })).text, 'Outer'), tab });
    const left = await frame.executeJavaScript(`told.filter((entry) => entry !== 'unfocused')`);
    return { told, typed, left };
  }

  /** Pictures of a page changed while it rested, each by another way to them; then of one the agent itself changed. */
  async function pictures(): Promise<unknown> {
    const tab = 'paint';
    await agent({ action: 'navigate', url: `${origin}/paint`, background: true, tab });
    const page = await at('paint');
    const seen: Record<string, number[][]> = { rested: [], fullPage: [], awake: [] };
    let step = 0;
    const paint = async (byAgent: boolean) => {
      step += 1;
      const colour = [step * 25, 240 - step * 20, 90];
      const script = `document.body.style.background = 'rgb(${colour})'; void 0`;
      if (byAgent) await agent({ action: 'evaluate', script, tab });
      else await inPage(page, script);
      return colour;
    };
    for (const [name, rests, options] of [
      ['rested', true, {}],
      ['rested', true, {}],
      ['fullPage', true, { fullPage: true }],
      ['awake', false, {}],
      ['awake', false, {}],
      ['awake', false, {}],
    ] as const) {
      if (rests) await rested(page);
      const wanted = await paint(!rests);
      const { image } = await agent({ action: 'snapshot', mode: 'visual', tab, ...options });
      const got = image ? colourOf(image.data) : [-999, 0, 0];
      seen[name].push(got.map((value, index) => value - wanted[index]));
    }
    return seen;
  }

  /** The person's panel over a page of its own: in a minimised window, and shown again. */
  async function panel(): Promise<unknown> {
    await host.browserPageMetadata('s');
    await agent({ action: 'navigate', url: `${origin}/paint` });
    const { webContentsId } = await host.browserPageMetadata('s');
    const page = webContents.fromId(webContentsId) as WebContents;
    const view = browserPageView(page);
    const shown = () => main.contentView.children.some((child) => child === view);
    const rect = { x: 0, y: 0, width: 700, height: 500 };
    host.setGuestActive('s', page.id, true);
    host.browserPresentNative('s', rect);
    await until('the page in its panel', shown);
    // Whether the page had drawn again as it came into the window; before that it is white there.
    const drawnFirst: boolean[] = [];
    const add = main.contentView.addChildView.bind(main.contentView);
    main.contentView.addChildView = (child, index) => {
      if (child === view) drawnFirst.push(pageHosts.get(page)?.rested !== true && browserPageDrawn(page) === null);
      add(child, index);
    };
    main.minimize();
    await rested(page);
    const minimised = [shown(), inWindow(page), await really(page, 'document.visibilityState')];
    await inPage(page, `document.body.style.background = 'rgb(10,120,230)'; void 0`);
    main.restore();
    await until('the page back', shown);
    const back = Date.now();
    const restored = [await really(page, 'document.visibilityState'), Number(await inPage(page, 'woke')) <= back];

    host.browserPresentNative('s', null);
    host.setGuestActive('s', page.id, false);
    await rested(page);
    host.browserPresentNative('s', rect);
    await until('the page in its panel again', shown);
    host.browserPresentNative('s', null);
    await rested(page);
    await inPage(page, `document.body.style.background = 'rgb(30,200,80)'; void 0`);
    host.setGuestActive('s', page.id, true);
    const picture = await until('its picture', async () => {
      const frame = await host.browserPageFrame('s');
      return 'image' in frame ? frame.image : undefined;
    });
    host.setGuestActive('s', page.id, false);
    return { minimised, restored, drawnFirst, picture: colourOf(picture.data) };
  }

  /** A page the person opened in the panel of its session, and sees. */
  async function personOpens(session: string): Promise<WebContents> {
    const { webContentsId } = await host.browserPageMetadata(session);
    const page = webContents.fromId(webContentsId) as WebContents;
    host.setGuestActive(session, page.id, true);
    // A page still on its way to its first document refuses the first of them.
    await until(session, async () => {
      const { documentId } = await host.browserPageMetadata(session);
      return host.browserPageControl(session, { type: 'navigate', url: `${origin}/${session}`, documentId }).then(
        () => true,
        () => false
      );
    });
    await until(`${session} loaded`, () => page.getTitle() === session && !page.isLoading());
    return page;
  }

  /** A page only the person uses, left and come back to; then one an agent works in. */
  async function draft(): Promise<unknown> {
    const page = await personOpens('draft');
    const read = () =>
      inPage(page, `[document.hidden, told.splice(0).filter((entry) => /^vis|window/.test(entry)).sort()]`);
    await inPage(page, `document.getElementById('text').focus(); told.length = 0; void 0`);
    const rest = async () => {
      host.setGuestActive('draft', page.id, false);
      await rested(page);
      const left = await read();
      host.setGuestActive('draft', page.id, true);
      await until('its focus', () => really(page, 'document.hasFocus()'));
      return [left, await read()];
    };
    const persons = await rest();
    host.setGuestActive('draft', page.id, false);
    await rested(page);
    await read();
    const release = host.hostRole().engine.drivePage(page);
    // In its window it is seen; the emulated focus shows it only once its debugger answers.
    const firstStep = [inWindow(page), await inPage(page, `[document.hidden, told.includes('visibilitychange:page')]`)];
    release();
    host.setGuestActive('draft', page.id, true);
    await read();
    return { persons, firstStep, agents: await rest() };
  }

  /** A call, out of sight, and hung up. */
  async function call(): Promise<unknown> {
    const page = await personOpens('call');
    await until('the camera', () => inPage(page, 'Boolean(globalThis.camera)'));
    host.setGuestActive('call', page.id, false);
    await restful();
    const before = Number(await inPage(page, 'frames'));
    await pause(300);
    const draws = Number(await inPage(page, 'frames')) > before + 3;
    let left = false;
    const watch = setInterval(() => {
      left ||= !inWindow(page);
    }, 20);
    await inPage(page, 'for (const from = Date.now(); Date.now() - from < 5_000; ); camera.getTracks()[0].readyState');
    await restful();
    clearInterval(watch);
    // The copy has a track of a canvas too, which goes on.
    await inPage(
      page,
      `const drawn = document.createElement('canvas').captureStream(), [track] = camera.getTracks();
      globalThis.copy = new MediaStream([...drawn.getTracks(), track]).clone(); track.stop()`
    );
    await restful();
    const copyKeeps = inWindow(page);
    await inPage(page, 'copy.getTracks()[1].stop()');
    await until('its rest', () => !inWindow(page));
    return { draws, busyKeeps: !left, copyKeeps };
  }

  /** A call in a frame that the page takes out. */
  async function meeting(): Promise<unknown> {
    const page = await personOpens('meeting');
    await until('the frame’s camera', () =>
      page.mainFrame.frames[0]?.executeJavaScript('Boolean(globalThis.camera)').catch(() => false)
    );
    host.setGuestActive('meeting', page.id, false);
    await restful();
    const keeps = inWindow(page);
    await inPage(page, `document.querySelector('iframe').remove()`);
    await until('its rest', () => !inWindow(page));
    return keeps;
  }

  /** A call in which the page only listens and nobody speaks; one end hangs up, then the other. An offer it never answered holds nothing. */
  async function listening(): Promise<unknown> {
    const page = await personOpens('listening');
    await until('the call', () => inPage(page, `calls.every((call) => call.connectionState === 'connected')`));
    host.setGuestActive('listening', page.id, false);
    await restful();
    const keeps = inWindow(page);
    await inPage(page, 'calls.shift().close()');
    await restful();
    const otherKeeps = inWindow(page);
    await inPage(page, 'calls[0].close()');
    await until('its rest', () => !inWindow(page));
    return [keeps, otherKeeps];
  }

  /** A camera the page lets go of without stopping it. */
  async function dropped(): Promise<unknown> {
    const page = await personOpens('dropped');
    await until('the camera', () => inPage(page, 'Boolean(globalThis.camera)'));
    host.setGuestActive('dropped', page.id, false);
    await inPage(page, 'gc()');
    await restful();
    const keeps = inWindow(page);
    await inPage(page, 'camera = undefined');
    await until('its rest', async () => {
      await inPage(page, `gc({ type: 'major', execution: 'async' }).then(() => 0)`);
      return !inWindow(page);
    });
    return keeps;
  }

  /** The agent's picture of a page whose process is gone. */
  async function crashed(): Promise<unknown> {
    const tab = 'crashed';
    await agent({ action: 'navigate', url: `${origin}/paint?crashed`, background: true, tab });
    const page = await until('the page', () => pages.find((each) => each.getURL().endsWith('?crashed')));
    const gone = once(page, 'render-process-gone');
    page.forcefullyCrashRenderer();
    await gone;
    const from = Date.now();
    const answer = await agent({ action: 'snapshot', mode: 'visual', tab }).then(
      ({ text, image }) => `${text}${image ? ' pictured' : ''}`,
      (error: Error) => error.message
    );
    return { answer, ms: Date.now() - from };
  }

  /** A page the person played something in, taken on from the phone. */
  async function sound(): Promise<unknown> {
    const page = await personOpens('song');
    const plays = (contents: WebContents, name: string) =>
      until(name, async () => {
        if (!contents.getURL().endsWith(name)) return false;
        return inPage(contents, `document.querySelector('audio')?.currentTime > 0`).catch(() => false);
      });
    await plays(page, '/song');
    // Chromium hears nothing of what is played under `mute-audio`.
    page.isCurrentlyAudible = () => true;
    host.setGuestActive('song', page.id, false);
    const own = page.isAudioMuted();
    await host.remoteBrowserControl('song', { type: 'navigate', url: `${origin}/song?next` });
    await plays(page, '?next');
    const fromPhone = page.isAudioMuted();
    const phones = await until('the phone’s page', async () => {
      const opened = pages.find((each) => !each.isDestroyed() && each.getURL().endsWith('?phone'));
      if (opened) return opened;
      await host
        .remoteBrowserControl('phone', { type: 'navigate', url: `${origin}/song?phone` })
        .catch(() => undefined);
      await pause(300);
    });
    await plays(phones, '?phone');
    return { own, fromPhone, phoneAlone: phones.isAudioMuted() };
  }

  /** A popup is a window of its own where pages are pictures. */
  async function popup(): Promise<unknown> {
    await agent({ action: 'navigate', url: `${origin}/menu` });
    const opener = await at('menu');
    await opener.mainFrame.executeJavaScript(`window.open('/paint', 'popup', 'width=400,height=300'); void 0`, true);
    const page = await until('the popup', () =>
      pages.find((each) => each.getTitle() === 'paint' && !each.isOffscreen())
    );
    await restful();
    const rests = await really(page, 'document.hasFocus()');
    const release = host.hostRole().engine.drivePage(page);
    const driven = await until('its focus', () => really(page, 'document.hasFocus()'));
    release();
    await restful();
    const told = await inPage(page, '[document.hasFocus(), document.hidden]');
    return { rests, told, driven };
  }

  const scenes: Record<string, () => Promise<unknown>> = {
    menu,
    framed,
    pictures,
    panel,
    sound,
    draft,
    call,
    meeting,
    listening,
    dropped,
    crashed,
    popup,
  };
  const result: Record<string, unknown> = {};
  for (const name of (process.env.PAGE_REST_SCENES as string).split(' ')) {
    const from = Date.now();
    result[name] = await scenes[name]();
    // In the evidence of a run that ends at its time limit.
    console.error(`${name}: ${Date.now() - from} ms`);
  }
  return result;
}

void app
  .whenReady()
  .then(run)
  .then(
    (result) => {
      process.stdout.write(`PAGE_REST_RESULT ${JSON.stringify(result)}\n`, () => app.exit(0));
    },
    (error) => {
      console.error(error);
      app.exit(1);
    }
  );
