import assert from 'node:assert/strict';
import test from 'node:test';
import { JSDOM } from 'jsdom';

import { DESKTOP_IPC } from '../../shared/contract.ts';
import { loginSiteLabel } from '../../shared/login-site.ts';
import { registerBrowserIpc } from '../ipc-browser.ts';
import {
  loginNavigationUrl,
  loginRefusal,
  loginTakeoverOf,
  reloadPageAfterSignIn,
  safeToReloadAfterSignIn,
} from './login-takeover.ts';

const login = {
  id: 't1',
  kind: 'takeover',
  takeover: {
    surface: 'browser',
    instructions: 'Sign in',
    purpose: 'login',
    url: 'https://a.example/login',
    tab: 'p1',
  },
};

test('only a takeover with the login purpose is a sign-in', () => {
  assert.deepEqual(loginTakeoverOf({ toolApproval: login }), { id: 't1', url: 'https://a.example/login', tab: 'p1' });
  const plain = { ...login, id: 't2', takeover: { surface: 'browser', instructions: 'Solve the CAPTCHA' } };
  assert.equal(loginTakeoverOf({ toolApproval: plain }), null);
  assert.equal(loginTakeoverOf({ toolApproval: { ...login, kind: 'approval' } }), null);
  assert.equal(loginTakeoverOf({ toolApproval: null }), null);
});

test('a sign-in opens HTTPS pages only (loopback excepted) under the Browser Use URL policy', () => {
  assert.equal(loginNavigationUrl('https://accounts.example.com/x', {}), 'https://accounts.example.com/x');
  assert.equal(loginNavigationUrl('http://127.0.0.1:5000/login', {}), 'http://127.0.0.1:5000/login');
  assert.equal(loginNavigationUrl('http://localhost:5000/', {}), 'http://localhost:5000/');
});

test('the card names a sign-in site by its registrable domain (public suffix list)', () => {
  for (const [url, site] of [
    ['https://accounts.example.com/login', 'example.com'],
    ['https://www.example.com/', 'example.com'],
    ['https://nid.naver.co.kr/login', 'naver.co.kr'],
    ['https://a.b.example.co.kr/', 'example.co.kr'],
    ['https://user.github.io/app', 'user.github.io'],
    ['https://login.user.github.io/', 'user.github.io'],
    ['https://accounts.google.co.uk/', 'google.co.uk'],
    ['http://127.0.0.1:5077/login', '127.0.0.1'],
    ['http://[::1]:5077/', '[::1]'],
    ['http://localhost:5000/', 'localhost'],
  ]) {
    assert.equal(loginSiteLabel(url), site, url);
  }
  assert.throws(() => loginNavigationUrl('http://example.com/login', {}), /HTTPS/);
  assert.throws(() => loginNavigationUrl('file:///etc/passwd', {}), /http\(s\)/);
  assert.throws(() => loginNavigationUrl('https://169.254.169.254/', {}), /metadata/);
  assert.throws(() => loginNavigationUrl('https://u:p@example.com/', {}), /credentials/);
  assert.throws(() => loginNavigationUrl('https://other.test/', { allowedDomains: ['example.com'] }), /domain policy/);
});

test("Google's refusal of an embedded sign-in is read from the page it sends the sign-in to", () => {
  assert.equal(loginRefusal('https://accounts.google.com/v3/signin/rejected?hl=ko'), 'Google');
  assert.equal(loginRefusal('https://accounts.google.com/signin/rejected'), 'Google');
  assert.equal(loginRefusal('https://accounts.google.com/v3/signin/identifier'), '');
});

test("the agent's page reloads after a sign-in unless a person's input, a challenge or a POST would be lost", () => {
  const page = { userEdits: false, agentEdits: false, editedFields: false, challenge: false, documentMethod: 'GET' };
  assert.equal(safeToReloadAfterSignIn(page), true);
  assert.equal(safeToReloadAfterSignIn({ ...page, userEdits: true }), false);
  assert.equal(safeToReloadAfterSignIn({ ...page, editedFields: true }), false, 'edits nobody claims');
  assert.equal(safeToReloadAfterSignIn({ ...page, editedFields: true, agentEdits: true }), true, 'the agent’s own');
  assert.equal(safeToReloadAfterSignIn({ ...page, agentEdits: true, challenge: true }), false);
  assert.equal(safeToReloadAfterSignIn({ ...page, agentEdits: true, userEdits: true }), false);
  assert.equal(safeToReloadAfterSignIn({ ...page, documentMethod: 'POST' }), false);
  assert.equal(safeToReloadAfterSignIn({ ...page, documentMethod: '' }), false, 'unknown is not safe');
});

/** An open sign-in page fetched by GET, its script run in a real DOM. */
function signInPage(t, html) {
  const url = 'https://a.example/login';
  const dom = new JSDOM(`<body>${html}</body>`, { url, runScripts: 'outside-only' });
  t.after(() => dom.window.close());
  dom.window.Element.prototype.getBoundingClientRect = () => ({ width: 100, height: 20 });
  const page = { reloads: 0, field: (selector) => dom.window.document.querySelector(selector) };
  const guest = {
    isDestroyed: () => false,
    getURL: () => url,
    executeJavaScriptInIsolatedWorld: async (_world, [{ code }]) => dom.window.eval(code),
    reload: () => {
      page.reloads += 1;
    },
  };
  const network = { list: () => ({ requests: [{ url, method: 'GET' }] }) };
  page.finishSignIn = (record) =>
    reloadPageAfterSignIn(guest, { userInput: false, userEdits: false, agentEdits: false, network, ...record });
  return page;
}
const USERNAME_STEP = '<form><input type="email" name="email"><button>Sign in</button></form>';

test('a username the agent typed does not keep the signed-out page; text the user typed does', async (t) => {
  const page = signInPage(t, USERNAME_STEP);
  page.field('input').value = 'me@example.com';
  assert.equal(await page.finishSignIn({ userEdits: true, agentEdits: true }), false);
  assert.equal(await page.finishSignIn({}), false, 'edits nobody claims stay the user’s');
  assert.equal(page.reloads, 0);
  assert.equal(await page.finishSignIn({ agentEdits: true }), true);
  assert.equal(page.reloads, 1);
});

test('the click that opened the sign-in does not keep the signed-out page', async (t) => {
  const page = signInPage(t, USERNAME_STEP);
  assert.equal(await page.finishSignIn({ userInput: true }), true);
  assert.equal(page.reloads, 1);
});

test("the page's own record gives the document's method when the ledger, the core's meanwhile, has none", async (t) => {
  const page = signInPage(t, USERNAME_STEP);
  const network = { list: () => ({ requests: [] }) };
  const loadedBy = (method) => ({ network, requestTypes: { documentMethod: () => method } });
  assert.equal(await page.finishSignIn(loadedBy(undefined)), false, 'unknown is not safe');
  assert.equal(await page.finishSignIn(loadedBy('POST')), false);
  assert.equal(await page.finishSignIn(loadedBy('GET')), true);
});

test('a challenge step the agent’s typing led to in the same document is not reset', async (t) => {
  for (const html of [
    '<input autocomplete="one-time-code">',
    '<iframe src="https://www.google.com/recaptcha/api2/bframe?k=1"></iframe>',
  ]) {
    const page = signInPage(t, html);
    assert.equal(await page.finishSignIn({ agentEdits: true }), false, html);
    assert.equal(page.reloads, 0);
  }
});

test('IPC: a hand-over opens by its session and id alone; a window without a browser of its own refuses it', async () => {
  const handlers = new Map();
  const calls = [];
  registerBrowserIpc({
    handle: (channel, fn) => handlers.set(channel, fn),
    browserTakeovers: {
      open: async (...args) => {
        calls.push(args);
        return { status: 'shown', tabId: 'p1' };
      },
    },
  });
  const open = async (...args) => handlers.get(DESKTOP_IPC.browserTakeoverOpen)({}, ...args);
  assert.deepEqual(await open('sess_1', 't1', 'https://evil.test/'), { status: 'shown', tabId: 'p1' });
  assert.deepEqual(calls, [['sess_1', 't1']], 'an address from the caller goes nowhere');
  await assert.rejects(open('sess_1', { url: 'https://evil.test/' }), /invalid/i);
  await assert.rejects(open('', 't1'));
  const bare = new Map();
  registerBrowserIpc({ handle: (channel, fn) => bare.set(channel, fn) });
  await assert.rejects(async () => bare.get(DESKTOP_IPC.browserTakeoverOpen)({}, 'sess_1', 't1'), /unavailable/);
});
