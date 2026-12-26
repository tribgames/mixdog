// A snapshot render clears its request filter and its abort listener when it ends.
import assert from 'node:assert/strict';
import { registerHooks } from 'node:module';
import test from 'node:test';

let beforeRequestListener = null;
let loadedUrl = '';
/** While set, what the loaded page has drawn and looks like. */
let page = null;
const sessionFake = {
  protocol: { handle() {} },
  async clearData() {},
  setPermissionRequestHandler() {},
  setPermissionCheckHandler() {},
  webRequest: {
    onBeforeRequest: (_filter, listener) => {
      beforeRequestListener = listener;
    },
  },
};

class FakeWindow {
  constructor() {
    this.id = 1;
    this.webContents = {
      id: 7,
      session: sessionFake,
      on() {},
      setWindowOpenHandler() {},
      executeJavaScript: async () => page?.drawn(),
      capturePage: async () => {
        const bitmap = page?.bitmap() ?? Buffer.from('png');
        return {
          getSize: () => ({ width: 10 }),
          isEmpty: () => false,
          toBitmap: () => bitmap,
          toPNG: () => bitmap,
        };
      },
    };
  }
  async loadURL(url) {
    loadedUrl = url;
  }
  isDestroyed() {
    return false;
  }
  destroy() {
    this.webContents.session = undefined;
  }
}

globalThis.__snapshotElectron = {
  BrowserWindow: FakeWindow,
  net: { fetch: async () => new Response('x') },
  session: { fromPartition: () => sessionFake },
};
registerHooks({
  resolve(specifier, context, next) {
    return specifier === 'electron'
      ? {
          url:
            'data:text/javascript,export const BrowserWindow=globalThis.__snapshotElectron.BrowserWindow;' +
            'export const net=globalThis.__snapshotElectron.net;' +
            'export const session=globalThis.__snapshotElectron.session;',
          shortCircuit: true,
        }
      : next(specifier, context);
  },
});

const { renderFileSnapshot } = await import('./file-snapshot.ts');
const { pathToFileURL } = await import('node:url');
const { tmpdir } = await import('node:os');
const { join } = await import('node:path');

test('a finished snapshot render leaves no request filter and no abort listener behind', async () => {
  const listeners = new Set();
  const signal = {
    aborted: false,
    throwIfAborted() {},
    addEventListener: (_type, listener) => listeners.add(listener),
    removeEventListener: (_type, listener) => listeners.delete(listener),
  };
  const file = join(tmpdir(), 'page.html');
  await renderFileSnapshot({ fileUrl: pathToFileURL(file).href, root: tmpdir(), signal });
  assert.equal(listeners.size, 0);
  let cancelled = false;
  beforeRequestListener({ id: 1, webContentsId: 7, url: loadedUrl }, (answer) => {
    cancelled = answer.cancel;
  });
  assert.equal(cancelled, true, 'the finished snapshot window is unregistered from the shared filter');
});

test('a page that draws after its load is pictured once it has; an empty one is not', async (t) => {
  const root = tmpdir();
  const take = (name) =>
    renderFileSnapshot({
      fileUrl: pathToFileURL(join(root, name)).href,
      root,
      signal: new AbortController().signal,
    });
  t.after(() => (page = null));
  let looked = 0;
  let drawsAt = 3;
  page = {
    drawn: async () => looked >= drawsAt,
    bitmap: () => (++looked >= drawsAt ? Buffer.from('content') : Buffer.alloc(16, 255)),
  };
  assert.equal(await take('late.html'), `data:image/png;base64,${Buffer.from('content').toString('base64')}`);
  drawsAt = Number.POSITIVE_INFINITY;
  assert.ok(await take('white.png'), 'a flat image file is its own content');
  await assert.rejects(take('empty.html'), /rendered nothing/);
});
