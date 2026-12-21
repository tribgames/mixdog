// A page its PC refuses as another version: it moves to the release the worker stored, or says so as it always did.
import assert from 'node:assert/strict';
import test from 'node:test';
import { VirtualConsole } from 'jsdom';
import { installTestDom } from './test-support/test-dom.mjs';
import { holdsUnsentInput } from './unsent-input.ts';

let pages = 0;

/** One page load of release `version` with `worker` in control; `reloads` are the navigations it tried. */
async function loadPage(t, { version = 'a', controlled = true, storage = {} } = {}) {
  const reloads = [];
  const virtualConsole = new VirtualConsole();
  virtualConsole.on('jsdomError', (error) => reloads.push(error.message));
  const timers = [];
  const { window } = installTestDom(t, {
    html: `<!doctype html><head><meta name="mixdog-shell-version" content="${version}"></head><body><textarea></textarea></body>`,
    jsdom: { url: 'https://relay.test/d/device/', virtualConsole },
    expose: ['navigator', 'HTMLElement', 'HTMLInputElement', 'HTMLTextAreaElement'],
    actEnvironment: false,
  });
  for (const [key, value] of Object.entries(storage)) window.sessionStorage.setItem(key, value);
  window.setTimeout = (callback, ms) => timers.push({ callback, ms });
  window.clearTimeout = () => undefined;
  const posted = [];
  if (controlled) {
    const container = new window.EventTarget();
    container.controller = { postMessage: (message) => posted.push(message.type) };
    Object.defineProperty(window.navigator, 'serviceWorker', { value: container });
  }
  pages += 1;
  const state = await import(`./shell-update-state.ts?page=${pages}`);
  return {
    ...state,
    window,
    posted,
    reloads,
    timers,
    storage: () => ({ ...window.sessionStorage }),
    tell: (data) =>
      window.navigator.serviceWorker.dispatchEvent(new window.MessageEvent('message', { data: { ...data } })),
  };
}

test('a refused page asks for its PC’s release and reloads once it is stored', async (t) => {
  const page = await loadPage(t);
  const adopted = page.adoptServedRelease();
  assert.ok(page.posted.includes('mixdog:shell-refresh'));
  assert.deepEqual(page.reloads, [], 'nothing happens before the files are here');
  page.tell({ type: 'mixdog:shell-updated', version: 'b' });
  assert.equal(await adopted, true);
  assert.equal(page.reloads.length, 1);
});

test('a refused page stays when nothing newer can be stored, and when no answer comes', async (t) => {
  for (const answer of [{ type: 'mixdog:shell-unavailable' }, { type: 'mixdog:shell-updated', version: 'a' }]) {
    const page = await loadPage(t);
    const adopted = page.adoptServedRelease();
    page.tell(answer);
    assert.equal(await adopted, false);
    assert.deepEqual(page.reloads, []);
  }
  const page = await loadPage(t);
  const adopted = page.adoptServedRelease();
  assert.equal(page.timers.length, 1);
  page.timers[0].callback();
  assert.equal(await adopted, false);
});

test('a page no worker controls is answered at once', async (t) => {
  const page = await loadPage(t, { controlled: false });
  assert.equal(await page.adoptServedRelease(), false);
  assert.deepEqual(page.timers, []);
});

test('typed text is never cut off by the reload', async (t) => {
  const page = await loadPage(t);
  const field = page.window.document.querySelector('textarea');
  const adopted = page.adoptServedRelease();
  field.value = 'half a sentence';
  field.focus();
  page.tell({ type: 'mixdog:shell-updated', version: 'b' });
  assert.equal(await adopted, false);
  assert.equal(await page.adoptServedRelease(), false, 'and a page already typed in does not wait');
  assert.deepEqual(page.reloads, []);
});

test('input that is no focused text holds the reload too, and it runs once that input is gone', async (t) => {
  const page = await loadPage(t);
  const adopted = page.adoptServedRelease();
  const release = holdsUnsentInput(() => true);
  t.after(release);
  page.tell({ type: 'mixdog:shell-updated', version: 'b' });
  assert.equal(await adopted, false);
  assert.equal(await page.adoptServedRelease(), false);
  assert.equal(page.reloadForShellUpdate(), false);
  assert.deepEqual(page.reloads, []);
  release();
  assert.equal(page.reloadForShellUpdate(), true, 'the wait did not count as the one try');
  assert.equal(page.reloads.length, 1);
});

test('a reload that comes back as the same page is not tried again; the next release is', async (t) => {
  const first = await loadPage(t);
  const adopted = first.adoptServedRelease();
  first.tell({ type: 'mixdog:shell-updated', version: 'b' });
  assert.equal(await adopted, true);

  const again = await loadPage(t, { storage: first.storage() });
  const refused = again.adoptServedRelease();
  again.tell({ type: 'mixdog:shell-updated', version: 'b' });
  assert.equal(await refused, false);
  assert.deepEqual(again.reloads, []);
  const later = again.adoptServedRelease();
  again.tell({ type: 'mixdog:shell-updated', version: 'c' });
  assert.equal(await later, true);
  assert.equal(again.reloads.length, 1);
});

test('the version screen comes up only when the page is not moving to the new release', async (t) => {
  installTestDom(t, {
    jsdom: { url: 'https://relay.test/d/device/' },
    expose: ['navigator', 'localStorage', 'location'],
    globals: { WebSocket: class {} },
    actEnvironment: false,
  });
  const screens = [];
  let env;
  let answer;
  const context = {
    pairingKeys: { claim: 'claim' },
    showPairingScreen: (_message, _ask, title, recovery) => screens.push([title, recovery]),
  };
  t.mock.module('./remote-shim-state.ts', {
    namedExports: { REMOTE_CONNECTION_READY_EVENT: 'ready', createRemoteShimContext: () => context },
  });
  t.mock.module('./remote-shim-pairing.ts', { namedExports: { installRemotePairing() {} } });
  t.mock.module('./push-notification-bridge.ts', { namedExports: { installPushSubscriptionSync() {} } });
  t.mock.module('./native-push-bridge.ts', {
    namedExports: { REMOTE_NATIVE_PUSH_GLOBAL: 'push', createNativePushHost: () => ({}), installNativePushBridge() {} },
  });
  t.mock.module('./remote-shim-phone.ts', {
    namedExports: {
      createPhoneApi: (_context, _adapters, phoneEnv) => {
        env = phoneEnv;
        return {};
      },
    },
  });
  t.mock.module('./shell-update-state.ts', {
    namedExports: { adoptServedRelease: () => new Promise((resolve) => (answer = resolve)) },
  });
  const { installPhoneShim } = await import('./remote-shim-boot.ts?refused');
  installPhoneShim([]);
  screens.length = 0;

  env.updateRequired('clientOutdated');
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(screens, [], 'the release is on its way');
  answer(true);
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(screens, []);

  env.updateRequired('clientOutdated');
  answer(false);
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(screens, [['Version mismatch', 'reload']]);
});
