import assert from 'node:assert/strict';
import test from 'node:test';
import { JSDOM } from 'jsdom';

import { BrowserGuestStateStore } from './host-state.ts';
import {
  navigationCommitted,
  navigationRequested,
  readSignInPage,
  signInAddress,
  signInStarts,
} from './imported-sign-in.ts';

const GOOGLE = 'https://accounts.google.com';
const PASSWORD_STEP = '<form><input type="password" name="password"><button>Sign in</button></form>';

/** An open page whose reading script runs in a real DOM; fields sized 0 are unseen. */
function openPage(t, html, url = 'https://site.test/login') {
  const dom = new JSDOM(`<body>${html}</body>`, { url, runScripts: 'outside-only' });
  t.after(() => dom.window.close());
  dom.window.Element.prototype.getBoundingClientRect = () => ({ width: 100, height: 20 });
  const guest = { url, loading: false, isDestroyed: () => false, getURL: () => guest.url };
  guest.isLoadingMainFrame = () => guest.loading;
  const record = new BrowserGuestStateStore().for(guest);
  const page = { guest, record, driven: false, during: () => {} };
  /** usy: what the reading answers with null for. */
  page.field = (selector) => dom.window.document.querySelector(selector);
  page.read = async () => {
    const read = await readSignInPage(guest, record, {
      collect: async (_guest, script) => {
        const form = dom.window.eval(script);
        await page.during();
        return [form];
      },
      occupied: () => page.driven,
      uses: () => 0,
    });
    return read ? { asks: read.asks, busy: !read.idle() } : { asks: false, busy: true };
  };
  return page;
}

test('a password or username step asks for a sign-in, and so do only these of Google’s pages', async (t) => {
  const read = (html, url) => openPage(t, html, url).read();
  assert.deepEqual(await read(PASSWORD_STEP), { asks: true, busy: false });
  assert.deepEqual(await read('<input type="email" autocomplete="username">'), { asks: true, busy: false });
  assert.deepEqual(await read('<h1>News</h1><input type="search">'), { asks: false, busy: false });
  const google = (path, html = PASSWORD_STEP) => read(html, GOOGLE + path);
  for (const path of ['/v3/signin/identifier?hl=en', '/v3/signin/challenge/pwd', '/v3/signin/rejected']) {
    assert.deepEqual(await google(path), { asks: true, busy: false }, path);
  }
  for (const path of ['/v3/signin/challenge/totp', '/v3/signin/challenge/pk', '/signin/oauth/consent']) {
    assert.equal((await google(path)).asks, false, path);
  }
});

test('text a person typed, a filled password and a code step keep the page; the agent’s own text and unseen fields do not', async (t) => {
  const step =
    '<form><input type="email" autocomplete="username"><input type="checkbox"><button>Sign in</button></form>';
  const page = openPage(t, step);
  page.field('input').value = 'user@site.test';
  assert.equal((await page.read()).busy, true, 'nobody claims it');
  page.record.agentEdits = true;
  assert.equal((await page.read()).busy, false);
  page.record.userEdits = true;
  assert.equal((await page.read()).busy, true);
  page.field('input').disabled = true;
  assert.equal((await page.read()).busy, true, 'disabled while it is sent');
  page.field('input').value = '';
  assert.equal((await page.read()).busy, false, 'typed and erased again');
  page.field('[type=checkbox]').checked = true;
  assert.equal((await page.read()).busy, true);

  const password = openPage(t, PASSWORD_STEP);
  password.field('input').value = 'made-up';
  password.record.agentEdits = true;
  assert.equal((await password.read()).busy, true);

  const later = openPage(t, `<input type="email" aria-hidden="true" name="identifier">${PASSWORD_STEP}`);
  later.field('[type=email]').value = 'user@site.test';
  later.record.userEdits = true;
  assert.deepEqual(await later.read(), { asks: true, busy: false }, 'the address of the step before');

  const languages = openPage(t, `<select><option>English<option>Korean</select>${PASSWORD_STEP}`);
  assert.equal((await languages.read()).busy, false);
  const code = openPage(t, `<input autocomplete="one-time-code">${PASSWORD_STEP}`);
  assert.equal((await code.read()).busy, true);
});

test('a page that loads, submits, waits for an answer, is driven or changes while it is read is busy', async (t) => {
  const post = { requestId: '1', type: 'XHR', request: { url: 'https://site.test/session', method: 'POST' } };
  for (const [name, start] of [
    ['loading', (page) => (page.guest.loading = true)],
    ['submitting under the core', (page) => page.record.requestTypes.follow('Network.requestWillBeSent', post)],
    ['submitting', (page) => page.record.network.requestWillBeSent(post)],
    ['dialog', (page) => (page.record.pendingDialog = { type: 'confirm', message: '' })],
    ['driven', (page) => (page.driven = true)],
    ['crashed', (page) => (page.record.crashed = true)],
    ['next document', (page) => (page.during = () => (page.record.documentCommits += 1))],
    ['next step', (page) => (page.during = () => (page.guest.url = 'https://site.test/code'))],
    ['unreadable', (page) => (page.during = () => Promise.reject(new Error('gone')))],
  ]) {
    const page = openPage(t, PASSWORD_STEP);
    assert.equal((await page.read()).busy, false);
    start(page);
    assert.equal((await page.read()).busy, true, name);
  }
});

test('a sign-in started at the address first asked for, through redirects, posted forms and Google’s own steps', () => {
  const record = new BrowserGuestStateStore().for({});
  const go = (requested, committed = requested, method = 'GET') => {
    const request = { url: requested, method };
    record.requestTypes.follow('Network.requestWillBeSent', { requestId: '1', type: 'Document', request });
    navigationRequested(record, requested);
    navigationCommitted(record, committed);
    return signInStarts(record, committed)[0];
  };
  assert.equal(go('https://site.test/inbox', 'https://site.test/login'), 'https://site.test/inbox');
  assert.equal(go('https://site.test/session', 'https://site.test/login?failed', 'POST'), 'https://site.test/inbox');
  const oauth = `${GOOGLE}/o/oauth2/auth?client_id=1&state=2`;
  assert.equal(go(oauth, `${GOOGLE}/v3/signin/identifier`), oauth);
  assert.equal(go(`${GOOGLE}/v3/signin/rejected`), oauth);
  assert.equal(go('https://news.test/'), 'https://news.test/');
});

test('a Google step with nothing before it goes on to where its sign-in was for', () => {
  const target = 'https://mail.google.com/mail/u/0/';
  const step = `${GOOGLE}/v3/signin/identifier?continue=${encodeURIComponent(target)}&service=mail&flowEntry=AddSession`;
  const login = new URL(signInAddress(step));
  assert.equal(login.origin + login.pathname, `${GOOGLE}/ServiceLogin`);
  assert.deepEqual(Object.fromEntries(login.searchParams), { continue: target, service: 'mail' });
  assert.equal(signInAddress(`${GOOGLE}/v3/signin/identifier`), `${GOOGLE}/v3/signin/identifier`);
  assert.equal(signInAddress('https://site.test/login'), 'https://site.test/login');
});
