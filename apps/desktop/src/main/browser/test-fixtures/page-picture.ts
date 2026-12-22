/**
 * Fixture for page-picture.electron.test.mjs: the desktop's own browser host
 * running agent commands on pages nothing ever shows, served from this
 * process. No window is shown. Prints `PAGE_PICTURE_RESULT <json>`.
 */
import { writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import type { AddressInfo } from 'node:net';
import { join } from 'node:path';
import { setTimeout as pause } from 'node:timers/promises';
import { pathToFileURL } from 'node:url';

import { app, BrowserWindow, nativeImage, webContents, type WebContents } from 'electron';

import { createBrowserHost } from '../host';
import { readBrowserPageThumbnailUrl } from '../page-thumbnail-disk';
import { icoFile, iconBitmap } from './ico';

const directory = process.env.PAGE_PICTURE_DIRECTORY as string;
process.env.MIXDOG_DATA_DIR = join(directory, 'data');
app.setPath('userData', join(directory, 'profile'));
app.commandLine.appendSwitch('no-proxy-server');
process.env.MIXDOG_BROWSER_NATIVE_VIEW = process.env.PAGE_PICTURE_NATIVE;
if (process.env.PAGE_PICTURE_SOFTWARE === '1') app.disableHardwareAcceleration();
if (process.platform === 'win32') app.commandLine.appendSwitch('disable-features', 'CalculateNativeWinOcclusion');
app.on('window-all-closed', () => undefined);

/** Past the delay a picture is taken after, and the taking of it. */
const TAKEN_MS = 1_800;

const PAGES: Record<string, (port: number) => string> = {
  '/hanging': () => '<iframe src="/never"></iframe>',
  '/password': (port) => `<iframe src="http://localhost:${port}/filled"></iframe><script src="/after-field"></script>`,
  '/filled': () => '<input type="password" value="secret"><img src="/field-there">',
  '/sandboxed': () => `<iframe sandbox srcdoc='<input type="password" value="secret">'></iframe>`,
  '/typed': () => '<input id="user">',
  '/untyped': () => '<input id="user">',
};
/** The icons a page's head declares. */
const DECLARED: Record<string, string[]> = {
  '/bitmap-icon': ['/big.svg', '/missing.png', '/bitmaps.ico'],
  '/png-icon': ['/png.ico'],
  '/moved-icon': ['/to-file.ico', '/moved.ico'],
};

const png = () => nativeImage.createFromBitmap(Buffer.alloc(64 * 64 * 4, 255), { width: 64, height: 64 }).toPNG();
const ICONS: Record<string, () => Buffer> = {
  '/big.svg': () => Buffer.from(`<svg xmlns="http://www.w3.org/2000/svg"><!--${'x'.repeat(20_000)}--></svg>`),
  '/bitmaps.ico': () =>
    icoFile([16, 32, 48].map((size) => ({ size, bytes: iconBitmap(size, size === 32 ? [200, 30, 40] : [0, 0, 0]) }))),
  '/png.ico': () => icoFile([{ size: 64, bytes: png() }]),
};
const ON_DISK = join(directory, 'on-disk.ico');
const MOVED: Record<string, string> = {
  '/to-file.ico': pathToFileURL(ON_DISK).href,
  '/moved.ico': '/bitmaps.ico',
};

/** `/password` is still loading until its frame has the field: a picture taken before that shows none, and is kept. */
let fieldThere = (): void => undefined;
const field = new Promise<void>((resolve) => {
  fieldThere = resolve;
});

const server = createServer((request, response) => {
  const path = new URL(request.url ?? '/', 'http://localhost').pathname;
  if (path === '/never') return;
  if (path === '/field-there') {
    fieldThere();
    response.writeHead(404).end();
    return;
  }
  if (path === '/after-field') {
    void field.then(() => response.setHeader('content-type', 'text/javascript').end());
    return;
  }
  if (path === '/missing.png') {
    response.writeHead(404).end();
    return;
  }
  if (MOVED[path]) {
    response.writeHead(302, { location: MOVED[path] }).end();
    return;
  }
  const icon = ICONS[path]?.();
  if (icon) {
    response.setHeader('content-type', path.endsWith('.svg') ? 'image/svg+xml' : 'image/x-icon');
    response.end(icon);
    return;
  }
  response.setHeader('content-type', 'text/html; charset=utf-8');
  const icons = (DECLARED[path] ?? []).map((href) => `<link rel="icon" href="${href}">`).join('');
  const body = PAGES[path]?.((server.address() as AddressInfo).port) ?? '';
  response.end(`<!doctype html><title>${path}</title>${icons}<body style="background:#0a7d3c">${body}`);
});

async function until<T>(read: () => T | undefined | false | null): Promise<T | null> {
  const deadline = Date.now() + 6_000;
  for (;;) {
    const value = read();
    if (value) return value;
    if (Date.now() > deadline) return null;
    await pause(20);
  }
}

/** The middle pixel of a stored picture. */
async function pixel(address: string | null): Promise<number[] | null> {
  const stored = address ? await readBrowserPageThumbnailUrl(address) : null;
  if (!stored) return null;
  const image = nativeImage.createFromBuffer(stored.bytes);
  const { width, height } = image.getSize();
  const at = (Math.floor(height / 2) * width + Math.floor(width / 2)) * 4;
  const [blue, green, red] = image.toBitmap().subarray(at, at + 3);
  return [red, green, blue];
}

async function run(): Promise<unknown> {
  await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve));
  const origin = `http://127.0.0.1:${(server.address() as AddressInfo).port}`;
  const shell = new BrowserWindow({ show: false });
  /** What to do with a guest's first capture, by the path it shows then. */
  const firstCapture = new Map<string, () => void>();
  const host = createBrowserHost(shell, {
    hostId: 'page-picture',
    remoteSession: false,
    requestApproval: async () => true,
    onGuest: (guest: WebContents) => {
      const capturePage = guest.capturePage.bind(guest);
      guest.capturePage = async (...args) => {
        const { pathname } = new URL(guest.getURL());
        const first = firstCapture.get(pathname);
        firstCapture.delete(pathname);
        first?.();
        return capturePage(...args);
      };
    },
  });
  const signal = new AbortController().signal;
  const sessionOf = (path: string) => path.slice(1);
  const agent = (path: string, command: Record<string, unknown>) =>
    host.commandRunner.execute({ session_id: sessionOf(path), ...command } as never, signal);
  const guestOf = (path: string): WebContents => {
    const pages = webContents.getAllWebContents();
    const found = pages.find((guest) => guest.getURL() === `${origin}${path}`);
    if (!found) throw new Error(`no page shows ${path}: ${pages.map((guest) => guest.getURL()).join(' ')}`);
    return found;
  };
  const open = (path: string) => agent(path, { action: 'navigate', url: `${origin}${path}` });
  const stored = (path: string) => host.browserPageIdentity(`${origin}${path}`)?.thumbnail;
  const picture = async (path: string) => pixel(await until(() => stored(path)));
  const handOver = (path: string) =>
    host.captureTakeoverPage(sessionOf(path), { id: 'takeover', tab: '', url: `${origin}${path}`, login: true });
  const type = (path: string) =>
    guestOf(path).executeJavaScript(`document.getElementById('user').value = 'me@example.test'`);
  /** The site icon filed for `path`, as an `<img>` there draws it: its width and middle pixel. */
  const drawnIcon = async (path: string, type: string) => {
    await open(path);
    const icon = await until(() => {
      const favicon = host.browserPageIdentity(`${origin}${path}`)?.favicon;
      return favicon?.startsWith(`data:image/${type};base64,`) && favicon;
    });
    if (!icon) return null;
    return guestOf(path).executeJavaScript(`(async () => {
      const image = new Image();
      image.src = ${JSON.stringify(icon)};
      await image.decode();
      const canvas = new OffscreenCanvas(image.naturalWidth, image.naturalHeight);
      const context = canvas.getContext('2d');
      context.drawImage(image, 0, 0);
      const middle = image.naturalWidth / 2;
      return [image.naturalWidth, ...context.getImageData(middle, middle, 1, 1).data];
    })()`);
  };

  const cases: Record<string, () => Promise<unknown>> = {
    async plain() {
      await agent('/plain', { action: 'navigate', url: `${origin}/plain`, background: true });
      const taken = await picture('/plain');
      return { taken, painting: guestOf('/plain').isPainting() };
    },
    // Its load never ends, so nothing waits for the command either.
    async hanging() {
      void open('/hanging').catch(() => undefined);
      return picture('/hanging');
    },
    async password() {
      await open('/password');
      await pause(TAKEN_MS);
      return stored('/password') ?? null;
    },
    async sandboxed() {
      await open('/sandboxed');
      await pause(TAKEN_MS);
      return stored('/sandboxed') ?? null;
    },
    async icons() {
      writeFileSync(ON_DISK, icoFile([{ size: 32, bytes: iconBitmap(32, [0, 0, 255]) }]));
      return [
        await drawnIcon('/bitmap-icon', 'x-icon'),
        await drawnIcon('/png-icon', 'png'),
        await drawnIcon('/moved-icon', 'x-icon'),
      ];
    },
    async handedOver() {
      const begun = new Promise<void>((resolve) => {
        firstCapture.set('/handed', () => {
          handOver('/handed');
          resolve();
        });
      });
      await open('/handed');
      await begun;
      await guestOf('/handed').executeJavaScript(`void window.open('/popup')`, true);
      await pause(TAKEN_MS);
      const during = [stored('/handed') ?? null, stored('/popup') ?? null];
      const guest = guestOf('/handed');
      await guest.loadURL(`${origin}/signed-in`);
      await pause(TAKEN_MS);
      host.endTakeoverPage(sessionOf('/handed'), 'takeover', true);
      await pause(TAKEN_MS);
      const ended = [stored('/handed') ?? null, stored('/signed-in') ?? null];
      await guest.loadURL(`${origin}/later`);
      return { during, ended, later: await picture('/later') };
    },
    async typed() {
      await open('/typed');
      const address = await until(() => stored('/typed'));
      const before = await pixel(address);
      await type('/typed');
      handOver('/typed');
      await until(() => !stored('/typed'));
      await pause(200);
      return { before, after: stored('/typed') ?? null, file: await pixel(address) };
    },
    async untyped() {
      await open('/untyped');
      const address = await until(() => stored('/untyped'));
      handOver('/untyped');
      await pause(TAKEN_MS);
      return address !== null && stored('/untyped') === address;
    },
    async unpaintable() {
      const failed = new Promise<void>((resolve) => {
        firstCapture.set('/unpaintable', () => {
          resolve();
          throw new Error('UnknownVizError');
        });
      });
      await open('/unpaintable');
      await failed;
      await pause(TAKEN_MS);
      const before = stored('/unpaintable') ?? null;
      await agent('/unpaintable', { action: 'snapshot' });
      return { before, after: await picture('/unpaintable') };
    },
  };
  const results = Object.fromEntries(
    await Promise.all(Object.entries(cases).map(async ([name, act]) => [name, await act()]))
  );
  await host.dispose();
  shell.destroy();
  return results;
}

void app
  .whenReady()
  .then(run)
  .then(
    (results) => {
      console.log(`PAGE_PICTURE_RESULT ${JSON.stringify(results)}`);
      app.exit(0);
    },
    (error) => {
      console.error(error);
      app.exit(1);
    }
  );
