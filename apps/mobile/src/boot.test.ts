// Boots the real main.ts under jsdom with the Capacitor plugins stubbed, and
// watches #screen: reopening a saved PC must never flash the picker.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { registerHooks } from 'node:module';
import test from 'node:test';
import { runInNewContext } from 'node:vm';
import { JSDOM } from 'jsdom';

const ID = '0a1b2c3d-4e5f-6071-8293-a4b5c6d7e8f9';
const HOST = `https://relay.example.com/d/${ID}/`;
const SAVED = JSON.stringify({
  hosts: [{ url: HOST, deviceId: ID, name: 'Desk', lastOpenedAt: 1 }],
  last: HOST,
});
const ID2 = 'f9e8d7c6-b5a4-4938-8271-605f4e3d2c1b';
const OFFICE = `https://relay.example.com/d/${ID2}/`;
// Two PCs; Desk was opened last.
const SAVED_TWO = JSON.stringify({
  hosts: [
    { url: HOST, deviceId: ID, name: 'Desk', lastOpenedAt: 2 },
    { url: OFFICE, deviceId: ID2, name: 'Office', lastOpenedAt: 1 },
  ],
  last: HOST,
});

// Native HTTP answers the relay's presence lookup from `__mx.presence`; with
// none set the relay is unreachable.
const STUBS: Record<string, string> = {
  '@capacitor/app':
    'export const App = { addListener: async (_event, fn) => { globalThis.__mx.openUrl = fn; return { remove() {} }; },' +
    ' minimizeApp: async () => { globalThis.__mx.minimized += 1; } };',
  '@capacitor/browser': 'export const Browser = { open: async () => {} };',
  '@capacitor/core':
    'export const Capacitor = { getPlatform: () => globalThis.__mx.platform, isNativePlatform: () => true };' +
    'export const CapacitorCookies = { setCookie: async (cookie) => { globalThis.__mx.cookies.push(cookie); } };' +
    'export const CapacitorHttp = { request: async (o) => { globalThis.__mx.requests.push(o.url);' +
    ' if (!globalThis.__mx.presence) throw new Error("offline");' +
    ' return { status: 200, data: JSON.stringify({ online: globalThis.__mx.presence }) }; } };',
  '@capacitor/preferences':
    'export const Preferences = {' +
    ' get: async () => ({ value: globalThis.__mx.saved }),' +
    ' set: async ({ value }) => { if (globalThis.__mx.saveFails) throw new Error("disk"); globalThis.__mx.stored = value; } };',
  '@capacitor-mlkit/barcode-scanning':
    'export const BarcodeFormat = { QrCode: "QR_CODE" }; export const BarcodeScanner = {};',
};
registerHooks({
  resolve(specifier, context, next) {
    return specifier in STUBS
      ? { url: `mixdog-stub:${specifier}`, format: 'module', shortCircuit: true }
      : next(specifier, context);
  },
  load(url, context, next) {
    const stub = STUBS[url.replace('mixdog-stub:', '')];
    return url.startsWith('mixdog-stub:') ? { format: 'module', source: stub, shortCircuit: true } : next(url, context);
  },
});

interface Boot {
  actions: () => string[];
  everDrawn: () => boolean;
  navigations: string[];
  timers: { fn: () => void; ms: number }[];
  screen: HTMLElement;
  mx: {
    requests: string[];
    stored?: string;
    origins?: string[];
    hostIds?: string[];
    /** The saved PCs' links, which the native side gives stored-view keys by. */
    pcs?: string[];
    minimized: number;
    cookies: Record<'url' | 'key' | 'value' | 'expires', string>[];
    openUrl?: (event: { url: string }) => void;
    /** The PC a launch opened by itself that has not connected since, as the native side keeps it. */
    pending: string;
  };
}

let runs = 0;
async function boot(options: {
  saved?: string;
  search?: string;
  /** The test page's own address (default the bundled screen's): a host's address makes opening that host a fragment
   *  navigation jsdom carries out, so `location.hash` shows the fragment it was opened with. */
  url?: string;
  platform?: string;
  update?: unknown;
  saveFails?: boolean;
  presence?: Record<string, boolean>;
  pending?: string;
  settle: (b: Boot) => boolean;
}): Promise<Boot> {
  const navigations: string[] = [];
  const timers: Boot['timers'] = [];
  const { VirtualConsole } = (await import('jsdom')) as unknown as {
    VirtualConsole: new () => { on(e: string, f: (m: Error) => void): void };
  };
  const virtualConsole = new VirtualConsole();
  virtualConsole.on('jsdomError', (error) => {
    if (/navigation/iu.test(error.message)) navigations.push(error.message);
  });
  const dom = new JSDOM('<!doctype html><div id="screen"></div>', {
    url: options.url ?? `https://app.local/${options.search ?? ''}`,
    virtualConsole,
  } as Record<string, unknown>);
  const win = dom.window as unknown as Record<string, unknown>;
  win.setTimeout = (fn: () => void, ms: number) => timers.push({ fn, ms });
  win.mixdogNative = {
    platform: 'android',
    call: async (method: string, args?: { origins?: string[]; hostIds?: string[]; pcs?: string[]; hostId?: string }) => {
      if (method === 'setAllowedOrigins')
        Object.assign(mx, { origins: args?.origins, hostIds: args?.hostIds, pcs: args?.pcs });
      if (method === 'setPendingLaunch') mx.pending = args?.hostId ?? '';
      if (method === 'getPendingLaunch') return mx.pending;
      return method === 'getAppUpdate' ? (options.update ?? null) : null;
    },
  };
  const mx: Boot['mx'] & Record<string, unknown> = {
    platform: options.platform ?? 'web',
    saved: options.saved ?? null,
    saveFails: options.saveFails,
    presence: options.presence,
    requests: [] as string[],
    stored: undefined as string | undefined,
    minimized: 0,
    cookies: [],
    pending: options.pending ?? '',
  };
  Object.assign(globalThis, { window: dom.window, document: dom.window.document, __mx: mx });
  Object.defineProperty(globalThis, 'navigator', { value: { language: 'en-US', userAgent: '' }, configurable: true });

  const screen = dom.window.document.getElementById('screen') as HTMLElement;
  let drawn = false;
  const seen = (): boolean => screen.querySelector('button') !== null;
  const observer = new dom.window.MutationObserver(() => {
    drawn ||= seen();
  });
  observer.observe(screen, { childList: true, subtree: true });

  runs += 1;
  await import(`./main.ts?run=${runs}`);
  const result: Boot = {
    actions: () => [...screen.querySelectorAll('button')].map((b) => (b as HTMLElement).dataset.action ?? ''),
    everDrawn: () => drawn || seen(),
    navigations,
    timers,
    screen,
    mx,
  };
  for (let i = 0; i < 100 && !options.settle(result); i += 1) await new Promise((r) => setImmediate(r));
  return result;
}

test('reopening with a saved PC draws no picker and goes straight to the host', async () => {
  const b = await boot({ saved: SAVED, settle: (x) => x.navigations.length > 0 });
  assert.equal(b.navigations.length, 1);
  assert.equal(b.everDrawn(), false);
});

test('first run without a saved PC shows the picker and does not navigate', async () => {
  const b = await boot({ settle: (x) => x.actions().length > 0 });
  assert.deepEqual(b.actions(), ['scan', 'enter-code']);
  assert.equal(b.navigations.length, 0);
});

test('a manage request shows the picker with the saved PC to pick, even with a saved PC', async () => {
  const b = await boot({ saved: SAVED, search: '?manage', settle: (x) => x.actions().length > 0 });
  assert.deepEqual(b.actions(), ['open-pc', 'forget-pc', 'scan', 'enter-code']);
  assert.equal(b.navigations.length, 0);
});

test('a single saved PC opens without asking the relay anything', async () => {
  const b = await boot({ saved: SAVED, presence: { [ID]: false }, settle: (x) => x.navigations.length > 0 });
  assert.equal(b.navigations.length, 1);
  assert.deepEqual(b.mx.requests, []);
});

for (const [label, presence] of [
  ['online', { [ID]: true, [ID2]: false }],
  ['offline', { [ID]: false, [ID2]: true }],
  ['unknown to an unreachable relay', undefined],
] as const) {
  test(`with several saved PCs, the last PC (${label}) opens straight away, no relay asked first`, async () => {
    const b = await boot({ saved: SAVED_TWO, presence, settle: (x) => x.navigations.length > 0 });
    assert.equal(b.navigations.length, 1);
    assert.equal(b.everDrawn(), false);
    assert.deepEqual(b.mx.requests, []);
  });
}

test('the saved-PC list shows the offline last PC as offline, and a tap opens another', async () => {
  const b = await offlineList();
  assert.equal(b.navigations.length, 0, 'the offline PC is not opened');
  assert.deepEqual(b.actions(), LIST);
  const rows = [...b.screen.querySelectorAll<HTMLElement>('.mxp-pc')];
  assert.deepEqual(
    rows.map((row) => [row.querySelector('.mxp-pc-name')?.textContent, row.querySelector('.mxp-pc-meta')?.textContent]),
    [
      ['Desk', 'Last used · Offline'],
      ['Office', 'Online'],
    ]
  );
  rows[1].click();
  for (let i = 0; i < 100 && b.navigations.length === 0; i += 1) await new Promise((r) => setImmediate(r));
  assert.equal(b.navigations.length, 1);
  assert.equal(JSON.parse(b.mx.stored ?? '{}').last, OFFICE, 'the tapped PC becomes the last one');
});

const settleUntil = async (done: () => boolean) => {
  for (let i = 0; i < 100 && !done(); i += 1) await new Promise((r) => setImmediate(r));
};
/** jsdom runs a history traversal on window.setTimeout(…, 0), which the
 *  harness captures: drain those synchronously, so the traversal lands before
 *  any pending save/sync microtask. */
const drainTraversal = (b: Boot) => {
  for (let zero = b.timers.filter((t) => t.ms === 0); zero.length; zero = b.timers.filter((t) => t.ms === 0)) {
    for (const timer of zero) {
      b.timers.splice(b.timers.indexOf(timer), 1);
      timer.fn();
    }
  }
};
const win = () => (globalThis as unknown as { window: Window }).window;
const backState = () => (win().history.state as { mixdogBack?: boolean } | null)?.mixdogBack;
/** MainActivity's real BACK_SCRIPT, joined from its Java string literals. */
const BACK_SCRIPT = (() => {
  const java = readFileSync(
    new URL('../android/app/src/main/java/io/mixdog/app/MainActivity.java', import.meta.url),
    'utf8'
  );
  const decl = `${/BACK_SCRIPT =([\s\S]*?)";/u.exec(java)?.[1] ?? ''}"`;
  return [...decl.matchAll(/"((?:[^"\\]|\\.)*)"/gu)].map((m) => JSON.parse(`"${m[1]}"`) as string).join('');
})();
const runBack = (w: Window): string =>
  new Function('window', 'history', 'location', 'setTimeout', `return ${BACK_SCRIPT}`)(
    w,
    w.history,
    w.location,
    w.setTimeout
  ) as string;
/** One Android Back press: BACK_SCRIPT, then the page-side part of what
 *  MainActivity does with its answer ('disarmed': pop the entry, then the
 *  normal Back, which leaves this page and is out of reach here). */
const pressBack = (b: Boot): string => {
  const w = win();
  const result = runBack(w);
  if (result === 'disarmed') w.history.back();
  drainTraversal(b);
  return result;
};
const click = (b: Boot, action: string) =>
  (b.screen.querySelector(`[data-action="${action}"]`) as HTMLButtonElement).click();
const LIST = ['open-pc', 'forget-pc', 'open-pc', 'forget-pc', 'scan', 'enter-code'];
/** The list a launch comes back to when its PC is offline. */
const offlineList = () =>
  boot({
    saved: SAVED_TWO,
    search: '?manage=1',
    presence: { [ID]: false, [ID2]: true },
    settle: (x) => pcRows(x)[0]?.[1] === 'Last used · Offline',
  });

test('Back on the service worker’s offline frame asks for the PC list, never leaves the app on it', async () => {
  // sw-shell.js's answer to a navigation with no network and no saved shell.
  const source = readFileSync(new URL('../../desktop/src/renderer/public/sw-shell.js', import.meta.url), 'utf8');
  const response = runInNewContext(`${source}\n;offlineFrame()`, {
    self: { addEventListener() {} },
    Response,
  }) as Response;
  const frame = new JSDOM(await response.text(), { url: HOST });
  try {
    assert.equal(runBack(frame.window as unknown as Window), 'offline');
  } finally {
    frame.window.close();
  }
});

test('a PC page opened in the app requests its first screen before its bundle runs, and shows no launch cover', () => {
  const read = (path: string): string => readFileSync(new URL(path, import.meta.url), 'utf8');
  const { appendUserAgent } = JSON.parse(read('../capacitor.config.json')) as { appendUserAgent: string };
  const dom = new JSDOM(
    '<!doctype html><head><meta name="viewport" content="width=device-width"><template id="mixdog-first-screen">' +
      '<link rel="stylesheet" href="./app.css"><link rel="modulepreload" crossorigin href="./bootstrap.js">' +
      '</template></head><div id="root"></div>',
    { url: HOST, runScripts: 'outside-only' }
  );
  // Closing the window changes the document its own observer still watches.
  const observers: MutationObserver[] = [];
  const Observer = dom.window.MutationObserver;
  dom.window.MutationObserver = class extends Observer {
    constructor(callback: MutationCallback) {
      super(callback);
      observers.push(this);
    }
  };
  try {
    Object.defineProperty(dom.window.navigator, 'userAgent', {
      value: `Mozilla/5.0 (Linux; Android 15; Pixel 8; wv) Chrome/131 Mobile ${appendUserAgent}`,
    });
    (dom.window as unknown as { eval(source: string): void }).eval(read('../../desktop/src/renderer/public/boot.js'));
    const { document } = dom.window;
    assert.deepEqual(
      [...document.head.querySelectorAll('link')].map((link) => [link.rel, link.href]),
      [
        ['preload', `${HOST}app.css`],
        ['modulepreload', `${HOST}bootstrap.js`],
      ]
    );
    assert.equal(document.documentElement.hasAttribute('data-mixdog-booting'), false);
  } finally {
    for (const observer of observers) observer.disconnect();
    dom.window.close();
  }
});

test('a rapid double tap on the saved-PC list opens only the first-tapped PC', async () => {
  const b = await offlineList();
  const [desk, office] = [...b.screen.querySelectorAll<HTMLButtonElement>('.mxp-pc')];
  office.click();
  // The rows now wait, and the tapped one says so; the stale node still reaches the hook.
  const busy = b.screen.querySelector('.mxp-pc.busy');
  assert.equal(busy?.querySelector('.mxp-pc-meta')?.textContent, 'Connecting…');
  assert.ok([...b.screen.querySelectorAll<HTMLButtonElement>('.mxp-pc-row button')].every((button) => button.disabled));
  assert.deepEqual(
    b.actions().filter((a) => !a.endsWith('-pc')),
    ['cancel']
  );
  desk.click();
  await settleUntil(() => b.navigations.length > 0);
  for (let i = 0; i < 20; i += 1) await new Promise((r) => setImmediate(r));
  assert.equal(b.navigations.length, 1);
  assert.equal(JSON.parse(b.mx.stored ?? '{}').last, OFFICE);
});

test('a saved-PC tap then Cancel never navigates and keeps the previous last PC', async () => {
  const b = await offlineList();
  b.screen.querySelectorAll<HTMLButtonElement>('.mxp-pc')[1].click();
  (b.screen.querySelector('[data-action="cancel"]') as HTMLButtonElement).click();
  for (let i = 0; i < 40; i += 1) await new Promise((r) => setImmediate(r));
  assert.equal(b.navigations.length, 0);
  assert.equal(JSON.parse(b.mx.stored ?? '{}').last, HOST, 'the cancelled choice is rolled back');
  assert.deepEqual(b.actions(), LIST, 'the list takes taps again');
});

test('Back from the code step returns to the saved-PC list, and works again next time', async () => {
  const b = await offlineList();
  const base = win().history.length;
  // The test page is not the bundled origin, so the plain answer is 'none' (leave).
  assert.equal(pressBack(b), 'none', 'the plain list leaves Back to the app');
  click(b, 'enter-code');
  assert.deepEqual(b.actions(), ['connect', 'cancel']);
  assert.equal(backState(), true);
  assert.equal(pressBack(b), 'web');
  assert.deepEqual(b.actions(), LIST);
  click(b, 'enter-code');
  assert.equal(pressBack(b), 'web', 'the entry is armed again for the next Back');
  assert.deepEqual(b.actions(), LIST);
  assert.equal(win().history.length, base + 1, 'one entry of its own at most');
});

test('Back on the list with a disarmed entry drops it silently and leaves in the same press', async () => {
  const b = await offlineList();
  click(b, 'enter-code');
  click(b, 'cancel');
  assert.equal(backState(), false);
  assert.equal(pressBack(b), 'disarmed', 'native pops the entry and does the normal Back at once');
  assert.equal(win().history.state, null, 'the entry is gone');
  assert.deepEqual(b.actions(), LIST, 'nothing on screen changed');
  assert.equal(pressBack(b), 'none', 'the busy guard cleared; no entry is left to spend a press on');
  click(b, 'enter-code');
  assert.equal(pressBack(b), 'web', 'the next step arms a fresh entry');
  assert.deepEqual(b.actions(), LIST);
});

test('Back during a saved-PC open cancels it', async () => {
  const b = await offlineList();
  b.screen.querySelectorAll<HTMLButtonElement>('.mxp-pc')[1].click();
  assert.equal(backState(), true, 'an open in flight arms Back');
  assert.equal(pressBack(b), 'web');
  for (let i = 0; i < 40; i += 1) await new Promise((r) => setImmediate(r));
  assert.equal(b.navigations.length, 0);
  assert.equal(JSON.parse(b.mx.stored ?? '{}').last, HOST, 'the cancelled choice is rolled back');
  assert.deepEqual(b.actions(), LIST);
});

test('Cancel then an immediate return to the code step is not undone by a late event', async () => {
  const b = await offlineList();
  click(b, 'enter-code');
  click(b, 'cancel');
  assert.equal(backState(), false, 'the plain list disarms the entry, no traversal');
  click(b, 'enter-code');
  drainTraversal(b);
  for (let i = 0; i < 20; i += 1) await new Promise((r) => setImmediate(r));
  assert.deepEqual(b.actions(), ['connect', 'cancel']);
  assert.equal(backState(), true);
});

test('repeated steps and opens never stack history entries', async () => {
  const b = await offlineList();
  const base = win().history.length;
  for (let i = 0; i < 3; i += 1) {
    click(b, 'enter-code');
    click(b, 'cancel');
    b.screen.querySelectorAll<HTMLButtonElement>('.mxp-pc')[1].click();
    click(b, 'cancel');
  }
  assert.equal(win().history.length, base + 1);
  assert.equal(backState(), false);
});

test('an update offer shows instead of opening the saved PC', async () => {
  const b = await boot({
    saved: SAVED,
    platform: 'android',
    update: { status: 'available', version: '9.9.9' },
    settle: (x) => x.actions().length > 0,
  });
  assert.ok(b.actions().includes('update-get'));
  assert.equal(b.navigations.length, 0);
});

test('an automatic download in progress still opens the saved PC', async () => {
  const b = await boot({
    saved: SAVED,
    platform: 'android',
    update: { status: 'downloading', installed: '0.1.16', version: '9.9.9', auto: true },
    settle: (x) => x.navigations.length > 0,
  });
  assert.equal(b.navigations.length, 1);
});

test('a saved PC that fails to open falls back to the picker', async () => {
  const b = await boot({ saved: SAVED, saveFails: true, settle: (x) => x.actions().length > 0 });
  assert.deepEqual(b.actions(), ['open-pc', 'forget-pc', 'scan', 'enter-code']);
  assert.equal(b.navigations.length, 0);
});

test('a refused navigation ends in the retry screen after the 20 s watchdog', async () => {
  const b = await boot({ saved: SAVED, settle: (x) => x.timers.length > 0 });
  assert.equal(b.everDrawn(), false);
  assert.equal(b.timers.at(-1)?.ms, 20_000);
  b.timers.at(-1)?.fn();
  assert.deepEqual(b.actions(), ['retry', 'cancel']);
});

// Opening a host from the host's own address is a fragment navigation (see `boot`'s `url`): the open shows in the
// navigation watchdog it arms, and the fragment it carried in `location.hash`.
const OFFLINE_LIST_MARK = '#mxOfflineList';
const opened = (b: Boot) => b.timers.some((timer) => timer.ms === 20_000);
const pcRows = (b: Boot) =>
  [...b.screen.querySelectorAll<HTMLElement>('.mxp-pc')].map((row) => [
    row.querySelector('.mxp-pc-name')?.textContent,
    row.querySelector('.mxp-pc-meta')?.textContent,
  ]);

test('with several saved PCs, the last PC opened at launch carries the mark that brings the list back', async () => {
  const b = await boot({ saved: SAVED_TWO, url: HOST, presence: { [ID]: false, [ID2]: true }, settle: opened });
  assert.ok(opened(b));
  assert.equal(win().location.hash, OFFLINE_LIST_MARK);
  assert.equal(b.everDrawn(), false);
});

test('a single saved PC opens at launch without the mark', async () => {
  const b = await boot({ saved: SAVED, url: HOST, settle: opened });
  assert.ok(opened(b));
  assert.equal(win().location.hash, '');
});

test('a PC picked from the list opens without the mark, the offline last PC included', async () => {
  const b = await boot({
    saved: SAVED_TWO,
    url: `${HOST}?manage=1`,
    presence: { [ID]: false, [ID2]: true },
    settle: (x) => pcRows(x)[0]?.[1] === 'Last used · Offline',
  });
  b.screen.querySelectorAll<HTMLButtonElement>('.mxp-pc')[0].click();
  await settleUntil(() => opened(b));
  assert.ok(opened(b));
  assert.equal(win().location.hash, '');
  assert.equal(JSON.parse(b.mx.stored ?? '{}').last, HOST);
});

test('the list a launch is sent back to keeps the last PC, shown offline, and opens it on a tap', async () => {
  const b = await boot({
    saved: SAVED_TWO,
    search: '?manage=1',
    presence: { [ID]: false, [ID2]: true },
    settle: (x) => pcRows(x)[0]?.[1] === 'Last used · Offline',
  });
  assert.deepEqual(pcRows(b), [
    ['Desk', 'Last used · Offline'],
    ['Office', 'Online'],
  ]);
  assert.equal(b.navigations.length, 0, 'the list opens nothing by itself');
  assert.equal(opened(b), false);
  b.screen.querySelectorAll<HTMLButtonElement>('.mxp-pc')[0].click();
  await settleUntil(() => b.navigations.length > 0);
  assert.equal(b.navigations.length, 1);
  assert.equal(JSON.parse(b.mx.stored ?? '{}').last, HOST);
});

test('a last PC that never connected since a launch opened it gives the list at the next launch', async () => {
  const first = await boot({ saved: SAVED_TWO, settle: (x) => x.navigations.length > 0 });
  assert.equal(first.mx.pending, ID, 'kept before its page takes over');
  const next = await boot({
    saved: first.mx.stored,
    pending: first.mx.pending,
    presence: { [ID]: false, [ID2]: true },
    settle: (x) => pcRows(x)[0]?.[1] === 'Last used · Offline' || x.navigations.length > 0,
  });
  assert.equal(next.navigations.length, 0);
  assert.deepEqual(next.actions(), LIST);
  next.screen.querySelectorAll<HTMLButtonElement>('.mxp-pc')[0].click();
  await settleUntil(() => next.navigations.length > 0);
  assert.equal(next.navigations.length, 1);
  assert.equal(next.mx.pending, '', 'the user’s own choice opens at the next launch');
});

test('postponing an update does not open a last PC that never connected', async () => {
  const b = await boot({
    saved: SAVED_TWO,
    pending: ID,
    platform: 'android',
    update: { status: 'available', version: '9.9.9' },
    settle: (x) => x.actions().includes('update-later'),
  });
  click(b, 'update-later');
  for (let i = 0; i < 40; i += 1) await new Promise((r) => setImmediate(r));
  assert.equal(b.navigations.length, 0);
  assert.deepEqual(b.actions(), LIST);
});

test('a launch that did not connect another PC, or the only one, holds nothing back', async () => {
  for (const [saved, pending] of [
    [SAVED_TWO, ID2],
    [SAVED, ID],
  ]) {
    const b = await boot({ saved, pending, settle: (x) => x.navigations.length > 0 });
    assert.equal(b.navigations.length, 1);
    assert.equal(b.everDrawn(), false);
    assert.deepEqual(b.mx.requests, []);
  }
});

test('a launch whose PC brought the list back opens it again next time', async () => {
  const b = await boot({ saved: SAVED_TWO, pending: ID, search: '?manage=1', settle: (x) => x.mx.pending === '' });
  assert.equal(b.mx.pending, '');
});

const trash = (b: Boot, name: string) =>
  b.screen.querySelector<HTMLButtonElement>(`[data-action="forget-pc"][aria-label="Forget ${name}"]`);
const question = () => win().document.querySelector<HTMLElement>('[role="alertdialog"]');
const answer = (action: 'cancel' | 'forget') =>
  question()?.querySelector<HTMLButtonElement>(`[data-action="${action}"]`)?.click();
const storedBook = (b: Boot) => JSON.parse(b.mx.stored ?? 'null') as { hosts: { name: string }[]; last: string } | null;
const names = (b: Boot) => pcRows(b).map(([name]) => name);
/** Asks and confirms; done once the native side has the origins that remain. */
const forget = async (b: Boot, name: string) => {
  trash(b, name)?.click();
  b.mx.origins = undefined;
  answer('forget');
  await settleUntil(() => b.mx.origins !== undefined);
};

test('a tap on the trash button asks about that PC and connects to nothing', async () => {
  const b = await offlineList();
  trash(b, 'Office')?.click();
  const dialog = question();
  assert.equal(
    win().document.getElementById(dialog?.getAttribute('aria-labelledby') ?? '')?.textContent,
    'Forget Office'
  );
  assert.deepEqual(
    [...(dialog?.querySelectorAll('button') ?? [])].map((button) => button.textContent),
    ['Cancel', 'Forget']
  );
  assert.equal(dialog?.textContent, 'Forget OfficeCancelForget', 'the name and the two answers, nothing else');
  assert.equal(win().document.activeElement?.textContent, 'Cancel');
  assert.equal(b.screen.hasAttribute('inert'), true);
  await settleUntil(() => b.navigations.length > 0);
  assert.equal(b.navigations.length, 0);
  assert.equal(b.mx.stored, undefined);
});

for (const [way, dismiss] of [
  ['Cancel', () => answer('cancel')],
  [
    'Escape',
    () => {
      const { KeyboardEvent } = win() as unknown as typeof globalThis;
      question()?.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
    },
  ],
  ['a press beside the dialog', () => question()?.parentElement?.click()],
  ['Android Back', (b: Boot) => assert.equal(pressBack(b), 'web')],
] as [string, (b: Boot) => void][]) {
  test(`${way} on the forget question leaves the saved PCs as they were`, async () => {
    const b = await boot({
      saved: SAVED_TWO,
      search: '?manage=1',
      presence: { [ID]: false, [ID2]: true },
      settle: (x) => x.actions().length > 0,
    });
    trash(b, 'Office')?.click();
    // The online states arrive under the open question.
    await settleUntil(() => pcRows(b)[1][1] === 'Online');
    assert.equal(win().document.activeElement?.textContent, 'Cancel', 'the repaint leaves the focus alone');
    dismiss(b);
    assert.equal(question(), null);
    assert.equal(b.screen.hasAttribute('inert'), false);
    assert.equal(win().document.activeElement, trash(b, 'Office'));
    assert.deepEqual(pcRows(b), [
      ['Desk', 'Last used · Offline'],
      ['Office', 'Online'],
    ]);
    assert.equal(b.mx.stored, undefined);
    assert.equal(b.navigations.length, 0);
    assert.notEqual(backState(), true, 'Back is the list’s own again');
  });
}

/** The picker as MainActivity `openHostPicker` opens it over the page `from`. */
const pickerOver = (from: string, saved = SAVED_TWO) =>
  boot({
    saved,
    search: `?manage=1&from=${encodeURIComponent(from)}`,
    presence: { [ID]: false, [ID2]: true },
    settle: (x) => pcRows(x).some(([, meta]) => /Online|Offline/u.test(meta ?? '')),
  });

test('forgetting one of several PCs keeps the others and the last-opened one, and asks no server', async () => {
  const b = await offlineList();
  const asked = b.mx.requests.length;
  assert.deepEqual(b.mx.hostIds, [ID, ID2]);
  await forget(b, 'Office');
  assert.deepEqual(b.mx.hostIds, [ID], 'its notifications are no longer shown');
  assert.deepEqual(b.mx.pcs, [HOST], 'its stored view goes, and Desk keeps its own, on Desk’s relay');
  assert.equal(question(), null);
  assert.deepEqual(names(b), ['Desk']);
  assert.deepEqual(storedBook(b), { ...JSON.parse(SAVED_TWO), hosts: JSON.parse(SAVED_TWO).hosts.slice(0, 1) });
  assert.equal(b.mx.requests.length, asked);
  assert.equal(b.navigations.length, 0);
});

test('forgetting a PC tells its relay’s page to clear it, with a cookie on that origin alone', async () => {
  const b = await offlineList();
  const before = Date.now();
  await forget(b, 'Office');
  assert.equal(b.mx.cookies.length, 1);
  const [{ url, key, value, expires }] = b.mx.cookies;
  assert.deepEqual([url, key], ['https://relay.example.com', `mixdog_forgotten_${ID2}`]);
  assert.ok(Number(value) >= before && Number(value) <= Date.now());
  assert.ok(Date.parse(expires) > Date.now(), 'it outlives this run of the app');
});

test('forgetting the last-opened PC: it is not opened again by the next launch or by Back', async () => {
  const b = await pickerOver(HOST);
  await forget(b, 'Desk');
  assert.deepEqual(pcRows(b), [['Office', 'Online']]);
  assert.deepEqual([storedBook(b)?.hosts.map((host) => host.name), storedBook(b)?.last], [['Office'], '']);
  // Back would reopen the page behind the list: it leaves the app instead.
  for (const presses of [1, 2]) {
    assert.equal(pressBack(b), 'web');
    assert.equal(b.mx.minimized, presses);
  }
  click(b, 'enter-code');
  assert.equal(pressBack(b), 'web');
  assert.deepEqual([b.actions()[0], b.mx.minimized], ['open-pc', 2], 'a step on top is still what Back cancels');

  const next = await boot({ saved: b.mx.stored, settle: (x) => x.actions().length > 0 });
  assert.deepEqual(names(next), ['Office']);
  assert.equal(next.navigations.length, 0);
});

test('Back never returns to a forgotten PC the app itself switched to; to one still saved it does', async () => {
  // The app opened Desk (the last PC it knows); its PC card then switched to Office, whose page the picker covers.
  const switched = await pickerOver(`${OFFICE}index.html?session=s1`);
  await forget(switched, 'Office');
  assert.equal(pressBack(switched), 'web');
  assert.equal(switched.mx.minimized, 1);

  const kept = await pickerOver(OFFICE);
  await forget(kept, 'Desk');
  assert.equal(pressBack(kept), 'disarmed', 'native goes back to Office');
  assert.equal(kept.mx.minimized, 0);

  const forgotten = JSON.stringify({ ...JSON.parse(SAVED_TWO), hosts: JSON.parse(SAVED_TWO).hosts.slice(0, 1) });
  const again = await pickerOver(OFFICE, forgotten);
  assert.equal(pressBack(again), 'web', 'a picker reached later over that page holds Back from the start');
  assert.equal(again.mx.minimized, 1);

  const java = readFileSync(
    new URL('../android/app/src/main/java/io/mixdog/app/MainActivity.java', import.meta.url),
    'utf8'
  );
  assert.match(
    java,
    /copyBackForwardList\(\)\.getCurrentItem\(\);[^}]*"&from=" \+ Uri\.encode\(behind\.getUrl\(\)\);[^}]*\?manage=1" \+ from/u
  );
});

test('forgetting the only PC leaves the screen of a phone that never paired, and pairing it again is a first pairing', async () => {
  const fresh = await boot({ settle: (x) => x.actions().length > 0 });
  const never = fresh.screen.innerHTML;
  const b = await boot({ saved: SAVED, search: '?manage=1', settle: (x) => x.actions().length > 0 });
  await forget(b, 'Desk');
  assert.equal(b.screen.innerHTML, never);
  assert.deepEqual(storedBook(b), { hosts: [], last: '' });
  assert.deepEqual(b.mx.origins, [], 'its relay may no longer load');
  assert.deepEqual(b.mx.hostIds, []);

  b.mx.openUrl?.({ url: HOST });
  await settleUntil(() => b.navigations.length > 0);
  assert.equal(b.navigations.length, 1);
  assert.deepEqual(b.mx.hostIds, [ID], 'its notifications show again');
  assert.deepEqual([names(b), storedBook(b)?.last], [[], HOST]);
  assert.equal(storedBook(b)?.hosts[0].name, 'relay.example.com · 0a1b2c3d', 'nothing of the old entry is left');
});

test('forgetting a PC that a pairing link is just opening stops that open', async () => {
  const b = await offlineList();
  trash(b, 'Office')?.click();
  b.mx.openUrl?.({ url: OFFICE });
  b.mx.origins = undefined;
  answer('forget');
  await settleUntil(() => b.mx.origins !== undefined);
  await settleUntil(() => b.navigations.length > 0);
  assert.equal(b.navigations.length, 0);
  assert.deepEqual(
    storedBook(b)?.hosts.map((host) => host.name),
    ['Desk']
  );
});

test('the second tap of a double tap on the trash button is not taken for the answer', async () => {
  const b = await offlineList();
  trash(b, 'Office')?.click();
  const { MouseEvent } = win() as unknown as typeof globalThis;
  question()
    ?.querySelector('[data-action="forget"]')
    ?.dispatchEvent(new MouseEvent('click', { detail: 2, bubbles: true }));
  assert.ok(question(), 'the question still stands');
  assert.deepEqual(names(b), ['Desk', 'Office']);
});

test('a PC that could not be taken out of storage stays in the list', async () => {
  const b = await boot({
    saved: SAVED_TWO,
    saveFails: true,
    presence: { [ID]: false, [ID2]: true },
    settle: (x) => x.actions().includes('open-pc'),
  });
  trash(b, 'Office')?.click();
  answer('forget');
  assert.deepEqual(names(b), ['Desk']);
  await settleUntil(() => names(b).length === 2);
  assert.deepEqual(names(b), ['Desk', 'Office']);
});
