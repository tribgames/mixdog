// A page its PC refuses as another version: it says so and moves to the PC's release when its button is pressed. A page that
// could not start moves there by itself.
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

const stored = { type: 'mixdog:shell-updated', version: 'b', appVersion: '1.5.9' };

test('the release a refused page asks for opens once it is stored', async (t) => {
  const page = await loadPage(t);
  const opened = page.openServedRelease('1.5.9');
  assert.ok(page.posted.includes('mixdog:shell-refresh'));
  assert.deepEqual(page.reloads, [], 'nothing happens before the files are here');
  page.tell(stored);
  assert.equal(await opened, true);
  assert.equal(page.reloads.length, 1);
});

test('a release already on the device opens at once; another one than the PC runs does not', async (t) => {
  const page = await loadPage(t);
  page.installShellUpdateState();
  page.tell(stored);
  assert.deepEqual(page.reloads, [], 'storing it opens nothing');
  assert.equal(await page.openServedRelease('1.5.9'), true);
  assert.equal(page.posted.includes('mixdog:shell-refresh'), false);
  assert.equal(page.reloads.length, 1);

  const behind = await loadPage(t);
  behind.installShellUpdateState();
  behind.tell(stored);
  const opened = behind.openServedRelease('1.6.0');
  assert.ok(behind.posted.includes('mixdog:shell-refresh'));
  assert.deepEqual(behind.reloads, []);
  behind.tell({ ...stored, version: 'c', appVersion: '1.6.0' });
  assert.equal(await opened, true);
});

test('a refused page stays when nothing newer can be stored, and when no answer comes', async (t) => {
  for (const answer of [{ type: 'mixdog:shell-unavailable' }, { type: 'mixdog:shell-updated', version: 'a' }]) {
    const page = await loadPage(t);
    const opened = page.openServedRelease('1.5.9');
    page.tell(answer);
    assert.equal(await opened, false);
    assert.deepEqual(page.reloads, []);
  }
  const page = await loadPage(t);
  const opened = page.openServedRelease('1.5.9');
  assert.equal(page.timers.length, 1);
  page.timers[0].callback();
  assert.equal(await opened, false);
});

test('a page no worker controls loads anew, which asks the relay', async (t) => {
  const page = await loadPage(t, { controlled: false });
  assert.equal(await page.openServedRelease('1.5.9'), true);
  assert.equal(page.reloads.length, 1);
  assert.deepEqual(page.timers, []);
});

test('a page that could not start moves to the stored release by itself, once, and never over unsent input', async (t) => {
  const release = holdsUnsentInput(() => true);
  t.after(release);
  const first = await loadPage(t);
  first.recoverShellBootstrap();
  first.tell(stored);
  assert.deepEqual(first.reloads, []);
  release();
  first.tell(stored);
  assert.equal(first.reloads.length, 1, 'the wait did not count as the one try');

  const again = await loadPage(t, { storage: first.storage() });
  again.recoverShellBootstrap();
  again.tell(stored);
  assert.deepEqual(again.reloads, [], 'it came back as the same page');
  again.tell({ ...stored, version: 'c' });
  assert.equal(again.reloads.length, 1, 'the next release is another try');
});

/** The page's own answer to a refusal, on the real screen; `asked` are the versions it asked for. */
async function refusedPage(t) {
  const { document } = installTestDom(t, {
    jsdom: { url: 'https://relay.test/d/device/' },
    expose: ['navigator', 'localStorage', 'location'],
    globals: { WebSocket: class {} },
    actEnvironment: false,
  });
  localStorage.setItem('mixdog.directBrowser', '1');
  const asked = [];
  let env;
  let answer;
  const { createRemotePairingScreen } = await import('./remote-pairing-screen.ts');
  const context = {
    // A paired page in the background: it is installed, and dials nothing.
    token: 'token',
    e2eePairing: {},
    pairingKeys: { claim: 'claim' },
    backgroundSuspended: true,
    showPairingScreen: createRemotePairingScreen({ deviceId: 'device', claimStorageKey: 'claim' }),
  };
  t.mock.module('./remote-shim-state.ts', {
    namedExports: { REMOTE_CONNECTION_READY_EVENT: 'ready', createRemoteShimContext: () => context },
  });
  t.mock.module('./remote-stored-view.ts', { namedExports: { installStoredView() {} } });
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
    namedExports: {
      openServedRelease: (version) => {
        asked.push(version);
        return new Promise((resolve) => (answer = resolve));
      },
    },
  });
  pages += 1;
  const { installPhoneShim } = await import(`./remote-shim-boot.ts?refused=${pages}`);
  installPhoneShim([]);
  const layer = () => document.getElementById('mixdog-remote-pairing');
  return {
    asked,
    refuse: (...refusal) => env.updateRequired(...refusal),
    answer: async (opening) => {
      answer(opening);
      await new Promise((resolve) => setImmediate(resolve));
    },
    button: () => layer().querySelector('button'),
    roles: () => [...layer().querySelectorAll('button')].map((button) => button.dataset.role),
    text: (part) => layer().querySelector(`.mxp-${part}`)?.textContent,
  };
}

test('a newer PC is named by its version over one button, which alone fetches and opens it', async (t) => {
  const page = await refusedPage(t);
  page.refuse('clientOutdated', '1.5.9');
  assert.equal(page.text('title'), 'New version v1.5.9');
  assert.equal(page.text('sub'), undefined, 'no other text');
  assert.equal(page.text('extra'), '');
  assert.deepEqual(page.roles(), ['update']);
  assert.equal(page.button().textContent, 'Update');
  assert.deepEqual(page.asked, [], 'nothing before the press');

  page.button().click();
  assert.deepEqual(page.asked, ['1.5.9']);
  assert.equal(page.button().getAttribute('aria-busy'), 'true');
  assert.equal(page.button().getAttribute('aria-label'), 'Update');
  assert.equal(page.button().disabled, true);
  assert.ok(page.button().querySelector('.mxp-spinner'));
  await page.answer(true);
  assert.equal(page.button().disabled, true, 'busy until the page is gone');
});

test('a release that cannot be had is told as before, with the reload', async (t) => {
  const page = await refusedPage(t);
  page.refuse('clientOutdated', '1.5.9');
  page.button().click();
  await page.answer(false);
  assert.equal(page.text('title'), 'Version mismatch');
  assert.match(page.text('sub'), /newer version of Mixdog/);
  assert.deepEqual(page.roles(), ['reload']);
});

test('an older PC keeps its notice', async (t) => {
  const page = await refusedPage(t);
  page.refuse('serverOutdated', '1.5.7');
  assert.equal(page.text('title'), 'Version mismatch');
  assert.match(page.text('sub'), /older version of Mixdog/);
  assert.deepEqual(page.roles(), ['reload']);
  assert.deepEqual(page.asked, []);
});
