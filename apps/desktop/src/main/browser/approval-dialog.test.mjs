import assert from 'node:assert/strict';
import test, { beforeEach } from 'node:test';

import { EventEmitter } from 'node:events';
import { mkdtempSync, realpathSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

import {
  roomMemberSessionId,
  roomSessionId,
} from '../../shared/core-src/runtime/agent/orchestrator/session/agent-room.mjs';
import {
  decideBrowserApproval,
  endBrowserApprovalSession,
  requestBrowserApproval,
  setBrowserApprovalHooks,
  showBrowserApprovals,
} from './approval-dialog.ts';

function fakeWindow(focused) {
  const sent = [];
  const window = new EventEmitter();
  const contents = new EventEmitter();
  Object.assign(contents, {
    isDestroyed: () => false,
    send: (channel, payload) => sent.push({ channel, payload }),
  });
  Object.assign(window, { sent, contents, isDestroyed: () => false, isFocused: () => focused, webContents: contents });
  return window;
}
const settle = () => new Promise((resolve) => setImmediate(resolve));
const listenerCount = (window) =>
  ['did-start-navigation', 'render-process-gone', 'destroyed'].reduce(
    (n, e) => n + window.contents.listenerCount(e),
    0
  ) + window.listenerCount('closed');
const request = () => ({
  action: 'click',
  url: 'https://example.test/path?token=secret',
  sessionId: 'sess_home_bot',
  target: 'Send',
  paths: [],
  kinds: ['submit'],
});

// Only a bot's own session asks: unless a test says otherwise, the asker is one.
beforeEach(() => setBrowserApprovalHooks({ resolveRequester: async () => ({ name: 'bot' }) }));

test('an approval is an in-app card answered over IPC, never an OS dialog', async () => {
  const window = fakeWindow(true);
  const pending = requestBrowserApproval(window, request());
  await settle();
  const [card] = window.sent;
  assert.equal(card.channel, 'mixdog:browser-approval');
  assert.equal(card.payload.sessionId, 'sess_home_bot');
  assert.ok(!card.payload.url.includes('secret'));
  decideBrowserApproval(window.contents, card.payload.id, 'once');
  assert.equal(await pending, true);
  assert.deepEqual(window.sent[1].payload, { id: card.payload.id, closed: true });
  decideBrowserApproval(window.contents, card.payload.id, 'once'); // settled ids are ignored
  assert.equal(listenerCount(window), 0, 'listeners are removed once answered');
});

test('a card has no expiry: it sends none and stays open past 30 s until the person answers', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 5_000_000 });
  const window = fakeWindow(true);
  const pending = requestBrowserApproval(window, request());
  await settle();
  const [card] = window.sent;
  assert.equal('expiresAt' in card.payload, false, 'no countdown for the renderer to show');
  let answered = false;
  void pending.then(() => (answered = true));
  t.mock.timers.tick(31_000);
  t.mock.timers.tick(6 * 60 * 60_000);
  await settle();
  assert.equal(answered, false, 'not denied by a timer');
  assert.equal(window.sent.length, 1, 'the card was not closed');
  decideBrowserApproval(window.contents, card.payload.id, 'once');
  assert.equal(await pending, true);
  assert.equal(listenerCount(window), 0);
});

test('a long-open card is still denied by Deny, by Stop (abort) and by the window going away', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 5_000_000 });
  for (const [how, end] of [
    ['deny', (window) => decideBrowserApproval(window.contents, window.sent[0].payload.id, 'deny')],
    ['closed', (window) => window.emit('closed')],
  ]) {
    const window = fakeWindow(true);
    const pending = requestBrowserApproval(window, request());
    await settle();
    t.mock.timers.tick(10 * 60_000);
    end(window);
    assert.equal(await pending, false, how);
    assert.equal(listenerCount(window), 0, how);
  }
  const window = fakeWindow(true);
  const controller = new AbortController();
  const pending = requestBrowserApproval(window, request(), controller.signal);
  await settle();
  t.mock.timers.tick(10 * 60_000);
  controller.abort();
  assert.equal(await pending, false, 'abort');
  assert.equal(window.sent.at(-1).payload.closed, true);
  assert.equal(listenerCount(window), 0);
});

test('an approval queued behind an open card leaves the queue when its command is stopped', async () => {
  const first = fakeWindow(true);
  const open = requestBrowserApproval(first, request());
  await settle();
  const second = fakeWindow(true);
  const controller = new AbortController();
  const queued = requestBrowserApproval(second, request(), controller.signal);
  await settle();
  assert.equal(second.sent.length, 0, 'waits for the open card');
  controller.abort();
  const outcome = await Promise.race([queued, new Promise((resolve) => setTimeout(() => resolve('hung'), 500))]);
  assert.equal(outcome, false, 'a stopped command does not wait for someone else to answer');
  assert.equal(second.sent.length, 0, 'its card never opened');
  // The open card is untouched, and the queue behind it still works.
  assert.equal(first.sent.length, 1);
  const third = fakeWindow(true);
  const next = requestBrowserApproval(third, request());
  decideBrowserApproval(first.contents, first.sent[0].payload.id, 'once');
  assert.equal(await open, true);
  await settle();
  decideBrowserApproval(third.contents, third.sent[0].payload.id, 'once');
  assert.equal(await next, true);
});

test('cancel denies; a background approval names the bot and notifies without focusing', async () => {
  const window = fakeWindow(false);
  const notified = [];
  setBrowserApprovalHooks({
    resolveRequester: async (sessionId) => ({ name: `bot for ${sessionId}` }),
    notify: (_window, requester) => notified.push(requester),
  });
  const pending = requestBrowserApproval(window, request());
  await settle();
  assert.equal(window.sent[0].payload.requester, 'bot for sess_home_bot');
  assert.deepEqual(notified, [{ sessionId: 'sess_home_bot', name: 'bot for sess_home_bot' }]);
  decideBrowserApproval(window.contents, window.sent[0].payload.id, 'deny');
  assert.equal(await pending, false);
  setBrowserApprovalHooks({});
});

test('the card names the chat it docks in and the bot; a denial note reaches the agent as the error', async () => {
  const window = fakeWindow(true);
  setBrowserApprovalHooks({
    resolveRequester: async () => ({ name: '사무관 › Worker' }),
    surfaceSessionId: (sessionId) => `home-of-${sessionId}`,
  });
  const pending = requestBrowserApproval(window, request());
  await settle();
  const { payload } = window.sent[0];
  assert.equal(payload.surfaceSessionId, 'home-of-sess_home_bot');
  assert.equal(payload.agentId, 'bot');
  decideBrowserApproval(window.contents, payload.id, 'deny', '  Use the staging account  ');
  // The same wording as every tool denial that a person said no to.
  await assert.rejects(
    pending,
    (error) =>
      error.message ===
      'tool "browser" was not approved: Use the staging account. Do not retry it or reach the same result another way unless the user asks for it again after this refusal; report it.'
  );
  assert.deepEqual(window.sent[1].payload, { id: payload.id, closed: true });
  assert.equal(listenerCount(window), 0);
  setBrowserApprovalHooks({});
});

test('a focused window shows the card without a notification', async () => {
  const window = fakeWindow(true);
  let notified = 0;
  setBrowserApprovalHooks({
    resolveRequester: async () => ({ name: 'bot' }),
    notify: () => {
      notified += 1;
    },
  });
  const pending = requestBrowserApproval(window, request());
  await settle();
  assert.equal(window.sent[0].payload.requester, 'bot');
  assert.equal(notified, 0);
  decideBrowserApproval(window.contents, window.sent[0].payload.id, 'once');
  assert.equal(await pending, true);
  setBrowserApprovalHooks({});
});

test('the card is in every window that shows the session, and the first answer closes it in all', async () => {
  const main = fakeWindow(false);
  const apart = fakeWindow(true);
  const later = fakeWindow(false);
  let notified = 0;
  const asked = [];
  setBrowserApprovalHooks({
    resolveRequester: async () => ({ name: 'bot' }),
    surfaceSessionId: () => 'home',
    cardWindows: (sessionIds) => {
      asked.push(sessionIds);
      return [apart];
    },
    notify: () => {
      notified += 1;
    },
  });
  const pending = requestBrowserApproval(main, request());
  await settle();
  const { id } = apart.sent[0].payload;
  assert.deepEqual(asked, [['home', 'sess_home_bot']]);
  assert.deepEqual(main.sent, apart.sent);
  assert.equal(notified, 0, 'one of them is in front');
  showBrowserApprovals(later, 'another');
  assert.deepEqual(later.sent, []);
  // The conversation moves to a window made since, and its old one ends: the card goes on waiting.
  showBrowserApprovals(later, 'home');
  assert.equal(later.sent[0].payload.id, id);
  apart.emit('closed');
  main.contents.emit('did-start-navigation', { isMainFrame: true, isSameDocument: false });
  decideBrowserApproval(apart.contents, id, 'deny');
  decideBrowserApproval(later.contents, id, 'once');
  assert.equal(await pending, true);
  assert.deepEqual(later.sent.at(-1).payload, { id, closed: true });
  for (const window of [main, apart, later]) assert.equal(listenerCount(window), 0);
  setBrowserApprovalHooks({});
});

const failingResolvers = {
  rejects: async () => {
    throw new Error('catalog unavailable');
  },
  'times out': () => new Promise(() => {}),
  'catalog empty': async () => ({ name: '' }),
  'no resolver': undefined,
};

test('a bot own session (home or room seat) keeps its card for submit and confirm when the requester lookup fails', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const seat = roomMemberSessionId('abc123', 'marketer');
  for (const [how, resolveRequester] of Object.entries(failingResolvers)) {
    for (const sessionId of ['sess_home_marketer', seat]) {
      for (const kinds of [['submit'], ['confirm'], ['submit', 'confirm']]) {
        const window = fakeWindow(true);
        setBrowserApprovalHooks({ resolveRequester });
        const pending = requestBrowserApproval(window, { ...request(), sessionId, kinds });
        for (let i = 0; i < 20 && window.sent.length === 0; i += 1) {
          t.mock.timers.tick(2_000);
          await settle();
        }
        const label = `${how} ${sessionId} ${kinds}`;
        assert.equal(window.sent.length, 1, `${label} still asks`);
        const { payload } = window.sent[0];
        assert.equal(payload.agentId, 'marketer', label);
        assert.equal(payload.requester, 'marketer', `${label}: named by its id`);
        assert.equal(Boolean(payload.remember), !kinds.includes('confirm'), label);
        decideBrowserApproval(window.contents, payload.id, 'deny');
        assert.equal(await pending, false, label);
      }
    }
  }
});

test('a session that is no bot runs without a card, even when the requester lookup fails', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  for (const resolveRequester of Object.values(failingResolvers)) {
    for (const sessionId of ['sess_coding', 'sess_w1', 'sess_task', 'sess_unknown', roomSessionId('abc123')]) {
      const window = fakeWindow(true);
      setBrowserApprovalHooks({ resolveRequester });
      assert.equal(await requestBrowserApproval(window, { ...request(), sessionId, kinds: ['confirm'] }), true);
      assert.equal(window.sent.length, 0, sessionId);
    }
  }
  const stopped = new AbortController();
  stopped.abort();
  assert.equal(
    await requestBrowserApproval(fakeWindow(true), { ...request(), sessionId: 'sess_coding' }, stopped.signal),
    false
  );
});

test('only the renderer the card was sent to can answer it', async () => {
  const window = fakeWindow(true);
  const pending = requestBrowserApproval(window, request());
  await settle();
  const { id } = window.sent[0].payload;
  decideBrowserApproval(new EventEmitter(), id, 'once'); // another webContents
  decideBrowserApproval(undefined, id, 'once');
  await settle();
  assert.equal(window.sent.length, 1, 'still open');
  decideBrowserApproval(window.contents, id, 'once');
  assert.equal(await pending, true);
});

for (const [name, leave] of [
  [
    'a main-frame navigation or reload',
    (w) => w.contents.emit('did-start-navigation', { isMainFrame: true, isSameDocument: false }),
  ],
  ['the renderer process dying', (w) => w.contents.emit('render-process-gone', {}, { reason: 'crashed' })],
  ['the webContents being destroyed', (w) => w.contents.emit('destroyed')],
  ['the window closing', (w) => w.emit('closed')],
]) {
  test(`${name} denies the outstanding approval and frees the lock`, async () => {
    const window = fakeWindow(true);
    const pending = requestBrowserApproval(window, request());
    await settle();
    leave(window);
    assert.equal(await pending, false);
    assert.equal(listenerCount(window), 0, 'listeners are removed');
    // The human-only lock is free again: the next approval opens at once.
    const other = fakeWindow(true);
    const next = requestBrowserApproval(other, request());
    await settle();
    assert.equal(other.sent.length, 1);
    decideBrowserApproval(other.contents, other.sent[0].payload.id, 'once');
    assert.equal(await next, true);
  });
}

test('subframe and same-document navigation leave the approval open', async () => {
  const window = fakeWindow(true);
  const pending = requestBrowserApproval(window, request());
  await settle();
  window.contents.emit('did-start-navigation', { isMainFrame: false, isSameDocument: false });
  window.contents.emit('did-start-navigation', { isMainFrame: true, isSameDocument: true });
  await settle();
  assert.equal(window.sent.length, 1);
  decideBrowserApproval(window.contents, window.sent[0].payload.id, 'once');
  assert.equal(await pending, true);
});

/** The host's per-bot store, in memory: `bot\naction` is a standing allow. */
function memoryGrants() {
  const allowed = new Set();
  return {
    allowed,
    resolveRequester: async (sessionId) => ({ name: sessionId.replace('sess_home_', '') }),
    isAllowed: async (agentId, actions) => actions.every((action) => allowed.has(`${agentId}\n${action}`)),
    remember: async (agentId, actions) => {
      for (const action of actions) allowed.add(`${agentId}\n${action}`);
    },
  };
}
/** Resolves with the first card the window is sent, or null once the request settled without one. */
async function cardOrSettled(window, pending) {
  let settled = false;
  void pending.then(
    () => (settled = true),
    () => (settled = true)
  );
  for (let i = 0; i < 200 && window.sent.length === 0 && !settled; i += 1) await new Promise((r) => setTimeout(r, 5));
  return window.sent[0]?.payload ?? null;
}
const asRequest = (sessionId, kinds, extra = {}) => ({ ...request(), sessionId, kinds, ...extra });
async function ask(grants, sessionId, kinds, decision, extra = {}) {
  const window = fakeWindow(true);
  setBrowserApprovalHooks(grants);
  const pending = requestBrowserApproval(window, asRequest(sessionId, kinds, extra));
  const card = await cardOrSettled(window, pending);
  if (!card) return { shown: false, outcome: await pending, window };
  decideBrowserApproval(window.contents, card.id, decision);
  const outcome = await pending;
  await settle();
  return { shown: true, card, outcome, window };
}

test('always allow is kept per bot and kind across sites, and honours both old kind rows and saved site rows', async () => {
  const grants = memoryGrants();
  const first = await ask(grants, 'sess_home_marketer', ['submit'], 'always', {
    url: 'https://app.hackernoon.com/mobile/draft',
    details: '1. fill ref=p1-s1-e1 value="hello"',
  });
  assert.deepEqual(first.card.remember, { kinds: ['submit'] });
  assert.equal(first.card.requester, 'marketer');
  assert.equal(first.card.details, '1. fill ref=p1-s1-e1 value="hello"');
  assert.equal(first.outcome, true);
  assert.deepEqual([...grants.allowed], ['marketer\nbrowser_submit']);
  // Same kind on another site runs unasked.
  const second = await ask(grants, 'sess_home_marketer', ['submit'], 'deny', {
    url: 'https://brand-new.example/form',
  });
  assert.deepEqual({ shown: second.shown, outcome: second.outcome }, { shown: false, outcome: true });
  assert.equal(second.window.sent.length, 0, 'no card, no window noise');
  // Another kind still asks.
  const otherKind = await ask(grants, 'sess_home_marketer', ['post'], 'deny', {
    url: 'https://app.hackernoon.com/publish',
  });
  assert.equal(otherKind.shown, true, 'a different kind still asks');
  // Pre-existing saved site-key row keeps working for its site.
  const siteGrants = memoryGrants();
  siteGrants.allowed.add('marketer\nbrowser_site:https://hackernoon.com');
  const savedSite = await ask(siteGrants, 'sess_home_marketer', ['post'], 'deny', {
    url: 'https://sub.hackernoon.com/publish',
  });
  assert.deepEqual({ shown: savedSite.shown, outcome: savedSite.outcome }, { shown: false, outcome: true });
  const offSite = await ask(siteGrants, 'sess_home_marketer', ['post'], 'deny', {
    url: 'https://other.example/publish',
  });
  assert.equal(offSite.shown, true, 'saved site row stays scoped to its site');
  setBrowserApprovalHooks({});
});

test('another bot, another kind, a mixed command, and a revoked kind allow ask again', async () => {
  const grants = memoryGrants();
  await ask(grants, 'sess_home_marketer', ['submit'], 'always', { url: 'https://app.hackernoon.com/draft' });
  const otherBot = await ask(grants, 'sess_home_clerk', ['submit'], 'deny', {
    url: 'https://app.hackernoon.com/draft',
  });
  assert.deepEqual({ shown: otherBot.shown, outcome: otherBot.outcome }, { shown: true, outcome: false });
  const otherKind = await ask(grants, 'sess_home_marketer', ['post'], 'deny', {
    url: 'https://app.hackernoon.com/draft',
  });
  assert.equal(otherKind.shown, true, 'a submit grant does not cover post');
  const mixed = await ask(grants, 'sess_home_marketer', ['submit', 'post'], 'once', {
    url: 'https://app.hackernoon.com/draft',
  });
  assert.equal(mixed.shown, true, 'every kind of the command must be allowed');
  assert.equal(grants.allowed.size, 1, 'once stores nothing');
  grants.allowed.clear(); // turned back to ask in the profile
  const revoked = await ask(grants, 'sess_home_marketer', ['submit'], 'deny', {
    url: 'https://app.hackernoon.com/draft',
  });
  assert.equal(revoked.shown, true);
  // Pre-existing per-kind rows work without migration across every site.
  grants.allowed.add('marketer\nbrowser_submit');
  const oldKind = await ask(grants, 'sess_home_marketer', ['submit'], 'deny', {
    url: 'https://brand-new.example/form',
  });
  assert.deepEqual({ shown: oldKind.shown, outcome: oldKind.outcome }, { shown: false, outcome: true });
  setBrowserApprovalHooks({});
});

test('always allow is offered regardless of receiver while existing saved site rows stay same-site', async () => {
  const grants = memoryGrants();
  grants.allowed.add('marketer\nbrowser_site:https://top-site.example');
  grants.allowed.add('marketer\nbrowser_site:https://receiver.example');

  // Same-site subdomain receiver honours an existing saved site row.
  const sameSiteAgain = await ask(grants, 'sess_home_marketer', ['post'], 'deny', {
    url: 'https://sub.top-site.example/other',
    receiverOrigin: 'https://forms.top-site.example',
  });
  assert.deepEqual({ shown: sameSiteAgain.shown, outcome: sameSiteAgain.outcome }, { shown: false, outcome: true });

  // Cross-site receiver NEVER borrows either site's saved site row, AND offers Always allow (storing the kind).
  const cross = await ask(grants, 'sess_home_marketer', ['submit'], 'always', {
    url: 'https://app.top-site.example/page',
    receiverOrigin: 'https://api.receiver.example',
  });
  assert.equal(cross.shown, true);
  assert.deepEqual(cross.card.remember, { kinds: ['submit'] });
  assert.ok(grants.allowed.has('marketer\nbrowser_submit'), 'always allow stores the kind');
  setBrowserApprovalHooks({});
});

test('a saved block on submit or post applies only to its own kind', async () => {
  const blocked = new Set();
  const grants = {
    ...memoryGrants(),
    allowAllActions: async () => true,
    isBlocked: async (agentId, actions) => actions.some((action) => blocked.has(`${agentId}\n${action}`)),
  };
  // Blocking submit blocks submit, not post.
  blocked.add('marketer\nbrowser_submit');
  setBrowserApprovalHooks(grants);
  await assert.rejects(
    requestBrowserApproval(fakeWindow(true), asRequest('sess_home_marketer', ['submit'])),
    /blocked by this bot's permission/
  );
  assert.equal(
    await requestBrowserApproval(fakeWindow(true), asRequest('sess_home_marketer', ['post'])),
    true,
    'blocking submit must not block post'
  );
  // Blocking post blocks post, not submit (including unattended runs).
  blocked.clear();
  blocked.add('marketer\nbrowser_post');
  await assert.rejects(
    requestBrowserApproval(fakeWindow(true), asRequest('sess_home_marketer', ['post'])),
    /blocked by this bot's permission/
  );
  assert.equal(
    await requestBrowserApproval(fakeWindow(true), {
      ...asRequest('sess_home_marketer', ['submit']),
      unattended: true,
      unattendedAgent: 'marketer',
    }),
    true,
    'blocking post must not block unattended submit'
  );
  // Upload stays independent of submit/post block.
  assert.equal(await requestBrowserApproval(fakeWindow(true), asRequest('sess_home_marketer', ['upload'])), true);
  setBrowserApprovalHooks({});
});

test('plain risk-free submits run unasked on Node while risky or uncertain submits ask and honour grants', async () => {
  const blocked = new Set();
  const audits = [];
  const grants = {
    ...memoryGrants(),
    isBlocked: async (agentId, actions) => actions.some((action) => blocked.has(`${agentId}\n${action}`)),
    audit: (entry) => audits.push(entry),
  };
  const session = 'sess_home_submitrisk';
  // Structurally risk-free submit runs without a card and writes no grant audit.
  const clear = await ask(grants, session, ['submit'], 'deny', { ...LIFE, submitRisk: 'clear' });
  assert.deepEqual({ shown: clear.shown, outcome: clear.outcome }, { shown: false, outcome: true });
  assert.deepEqual(audits, []);

  // A blocked bot still sees a card on a clear submit (attended block falls through to a card).
  blocked.add('submitrisk\nbrowser_submit');
  const blockedClear = await ask(grants, session, ['submit'], 'deny', { ...LIFE, submitRisk: 'clear' });
  assert.equal(blockedClear.shown, true);
  blocked.clear();

  // Structurally uncertain submit asks and Always allow stores kind.
  const riskySubmit = await ask(grants, session, ['submit'], 'always', {
    ...LIFE,
    submitRisk: 'uncertain',
  });
  assert.equal(riskySubmit.shown, true);
  assert.deepEqual(riskySubmit.card.remember, { kinds: ['submit'], session: true });
  assert.ok(grants.allowed.has('submitrisk\nbrowser_submit'));

  // Standing allow covers risky submits (credential/delete/uncertain).
  for (const submitRisk of ['credential', 'delete', 'uncertain']) {
    const allowed = await ask(grants, session, ['submit'], 'deny', { ...LIFE, submitRisk });
    assert.deepEqual({ shown: allowed.shown, outcome: allowed.outcome }, { shown: false, outcome: true }, submitRisk);
  }
  grants.allowed.clear();
  for (const submitRisk of ['credential', 'delete', 'uncertain']) {
    const risky = await ask(grants, session, ['submit'], 'deny', { ...LIFE, submitRisk });
    assert.equal(risky.shown, true, `${submitRisk} submit must ask without a grant`);
  }
});

test('operator-confirmed actions ask once for a bot; a non-bot session runs every kind with no card', async () => {
  const grants = memoryGrants();
  grants.allowed.add('marketer\nbrowser_submit');
  const confirm = await ask(grants, 'sess_home_marketer', ['confirm'], 'always');
  assert.equal(confirm.card.remember, null);
  assert.equal(confirm.outcome, true, 'always where none was offered is a single allow');
  const mixed = await ask(grants, 'sess_home_marketer', ['submit', 'confirm'], 'deny');
  assert.equal(mixed.shown, true, 'one kind that always asks keeps the whole command asking');
  for (const kinds of [['submit'], ['post'], ['upload'], ['confirm'], ['submit', 'confirm']]) {
    const coding = await ask(grants, 'sess_coding', kinds, 'deny');
    assert.deepEqual({ shown: coding.shown, outcome: coding.outcome }, { shown: false, outcome: true }, `${kinds}`);
    assert.equal(coding.window.sent.length, 0);
  }
  assert.deepEqual([...grants.allowed], ['marketer\nbrowser_submit'], 'nothing new was stored');
  setBrowserApprovalHooks({});
});

test('browser approvals of a bot are audited: card answers, a saved allow, and each unasked use', async () => {
  const audits = [];
  const grants = {
    ...memoryGrants(),
    audit: async (agent, actions, decision) => audits.push([agent, actions, decision]),
  };
  await ask(grants, 'sess_home_marketer', ['submit'], 'deny');
  await ask(grants, 'sess_home_marketer', ['submit'], 'once');
  await ask(grants, 'sess_home_marketer', ['submit'], 'always');
  await ask(grants, 'sess_home_marketer', ['submit'], 'deny'); // runs unasked now
  await ask(grants, 'sess_coding', ['submit'], 'once'); // no bot, nothing to attribute
  assert.deepEqual(audits, [
    ['marketer', ['browser_submit'], 'deny'],
    ['marketer', ['browser_submit'], 'approve'],
    ['marketer', ['browser_submit'], 'approve'],
    ['marketer', ['browser_submit'], 'granted'],
    ['marketer', ['browser_submit'], 'remembered'],
  ]);
  setBrowserApprovalHooks({});
});

test('a schedule/webhook run submits, posts and uploads without a card; the bot block and operator confirm still apply', async () => {
  const audits = [];
  const blocked = new Set();
  const grants = {
    ...memoryGrants(),
    isBlocked: async (agentId, actions) => actions.some((action) => blocked.has(`${agentId}\n${action}`)),
    audit: async (agent, actions, decision) => audits.push([agent, actions, decision]),
  };
  const askRun = async (sessionId, kinds, unattendedAgent = 'marketer') => {
    const window = fakeWindow(true);
    setBrowserApprovalHooks(grants);
    const pending = requestBrowserApproval(window, {
      ...asRequest(sessionId, kinds),
      unattended: true,
      unattendedAgent,
    });
    const card = await cardOrSettled(window, pending);
    return { card, window, pending };
  };
  for (const kinds of [['submit'], ['post'], ['upload'], ['submit', 'post']]) {
    const run = await askRun('sess_home_marketer', kinds);
    assert.equal(run.card, null, `${kinds} shows no card`);
    assert.equal(await run.pending, true);
    assert.equal(run.window.sent.length, 0);
  }
  assert.deepEqual(
    audits.map((row) => row[2]),
    ['run-allowed', 'run-allowed', 'run-allowed', 'run-allowed']
  );
  // The bot's own block stops the step in a run.
  blocked.add('marketer\nbrowser_upload');
  const stopped = await askRun('sess_home_marketer', ['upload']);
  await assert.rejects(stopped.pending, /blocked by this bot's permission/);
  assert.equal(audits.at(-1)[2], 'blocked');
  // An operator-confirmed action still asks, even in a run.
  const confirm = await askRun('sess_home_marketer', ['confirm']);
  assert.ok(confirm.card, 'confirm asks');
  decideBrowserApproval(confirm.window.contents, confirm.card.id, 'deny');
  assert.equal(await confirm.pending, false);
  // An attended request is unchanged: it asks.
  const attended = await ask(grants, 'sess_home_marketer', ['submit'], 'deny');
  assert.equal(attended.shown, true);
  setBrowserApprovalHooks({});
});

// The run's owning bot comes from the run record (`unattendedAgent`, runtime-set),
// never from the requester's display metadata, which can time out or be empty.
test('a run whose owning bot cannot be established, or whose permission cannot be read, is refused', async () => {
  const audits = [];
  const blocked = new Set(['marketer\nbrowser_submit']);
  const base = {
    ...memoryGrants(),
    isBlocked: async (agentId, actions) => actions.some((action) => blocked.has(`${agentId}\n${action}`)),
    audit: async (agent, actions, decision) => audits.push([agent, actions, decision]),
  };
  const askRun = (hooks, sessionId, unattendedAgent, kinds = ['submit']) => {
    const window = fakeWindow(true);
    setBrowserApprovalHooks(hooks);
    const pending = requestBrowserApproval(window, {
      ...asRequest(sessionId, kinds),
      unattended: true,
      unattendedAgent,
    });
    return { window, pending };
  };
  const refused = /blocked by this bot's permission|owning bot/;

  // The requester never answers (timeout) or throws: the bot's block still applies.
  for (const resolveRequester of [() => new Promise(() => {}), async () => Promise.reject(new Error('down'))]) {
    const run = askRun({ ...base, resolveRequester }, 'sess_home_marketer', 'marketer');
    await assert.rejects(run.pending, refused);
    assert.equal(run.window.sent.length, 0);
  }
  // A run-origin task session resolves to no agent id: the run's bot still blocks it.
  const taskSession = { ...base, resolveRequester: async () => ({ name: 'Task' }) };
  await assert.rejects(askRun(taskSession, 'sess_task_run', 'marketer').pending, refused);
  // Not blocked: allowed, audited under the run's bot, with no card.
  blocked.clear();
  const ok = askRun(taskSession, 'sess_task_run', 'marketer');
  assert.equal(await ok.pending, true);
  assert.equal(ok.window.sent.length, 0);
  assert.deepEqual(audits.at(-1), ['marketer', ['browser_submit'], 'run-allowed']);
  // A Lead/Mixy-owned run (routines with no bot owner are recorded as 'lead'):
  // a real owner whose own permission applies, allowed unless it blocks.
  blocked.add('lead\nbrowser_submit');
  await assert.rejects(askRun(taskSession, 'sess_home_lead', 'lead').pending, refused);
  blocked.clear();
  assert.equal(await askRun(taskSession, 'sess_home_lead', 'lead').pending, true);
  assert.deepEqual(audits.at(-1), ['lead', ['browser_submit'], 'run-allowed']);
  // No owning bot recorded: refused, never allowed on a guess.
  await assert.rejects(askRun(base, 'sess_home_marketer', '').pending, /owning bot/);
  // The permission store cannot answer, or there is no way to ask it: refused.
  const broken = { ...base, isBlocked: async () => Promise.reject(new Error('store down')) };
  await assert.rejects(askRun(broken, 'sess_home_marketer', 'marketer').pending, refused);
  const { isBlocked: _unused, ...unreadable } = base;
  await assert.rejects(askRun(unreadable, 'sess_home_marketer', 'marketer').pending, refused);
  setBrowserApprovalHooks({});
});

test('Allow all actions: a bot submits, posts and uploads without a card, audited; off it asks as before', async () => {
  const audits = [];
  let allowAll = false;
  const grants = {
    ...memoryGrants(),
    allowAllActions: async () => allowAll,
    audit: async (agent, actions, decision) => audits.push([agent, actions, decision]),
  };
  for (const kinds of [['submit'], ['post'], ['upload'], ['submit', 'post', 'upload']]) {
    const off = await ask(grants, 'sess_home_marketer', kinds, 'deny');
    assert.deepEqual({ shown: off.shown, outcome: off.outcome }, { shown: true, outcome: false }, `off ${kinds}`);
  }
  allowAll = true;
  audits.length = 0;
  for (const kinds of [['submit'], ['post'], ['upload'], ['submit', 'post', 'upload']]) {
    const on = await ask(grants, 'sess_home_marketer', kinds, 'deny');
    assert.deepEqual({ shown: on.shown, outcome: on.outcome }, { shown: false, outcome: true }, `on ${kinds}`);
    assert.equal(on.window.sent.length, 0);
  }
  assert.deepEqual(audits.at(-1), ['marketer', ['browser_submit', 'browser_post', 'browser_upload'], 'dev-allow-all']);
  assert.equal(audits.length, 4);
  assert.ok(audits.every((row) => row[2] === 'dev-allow-all'));
  // An aborted command is still not allowed, and a failing read of the option asks.
  const controller = new AbortController();
  controller.abort();
  setBrowserApprovalHooks(grants);
  assert.equal(await requestBrowserApproval(fakeWindow(true), request(), controller.signal), false);
  const unreadable = await ask(
    { ...grants, allowAllActions: async () => Promise.reject(new Error('down')) },
    'sess_home_marketer',
    ['submit'],
    'deny'
  );
  assert.equal(unreadable.shown, true);
  setBrowserApprovalHooks({});
});

test('Allow all actions: an operator confirm is not asked (nor remembered), the bot block still blocks, a schedule run is unchanged', async () => {
  const audits = [];
  const blocked = new Set();
  const grants = {
    ...memoryGrants(),
    allowAllActions: async () => true,
    isBlocked: async (agentId, actions) => actions.some((action) => blocked.has(`${agentId}\n${action}`)),
    audit: async (agent, actions, decision) => audits.push([agent, actions, decision]),
  };
  // An operator-confirmed action (alone or inside a submit) runs unasked in the
  // bot's chat; a schedule/webhook run keeps its rule and still asks.
  for (const kinds of [['confirm'], ['submit', 'confirm']]) {
    const confirm = await ask(grants, 'sess_home_marketer', kinds, 'deny');
    assert.deepEqual({ shown: confirm.shown, outcome: confirm.outcome }, { shown: false, outcome: true }, `${kinds}`);
    setBrowserApprovalHooks(grants);
    const run = fakeWindow(true);
    const pending = requestBrowserApproval(run, {
      ...asRequest('sess_home_marketer', kinds),
      unattended: true,
      unattendedAgent: 'marketer',
    });
    const card = await cardOrSettled(run, pending);
    assert.ok(card, `run ${kinds} asks`);
    decideBrowserApproval(run.contents, card.id, 'deny');
    assert.equal(await pending, false);
  }
  assert.deepEqual(audits, [['marketer', ['browser_submit'], 'dev-allow-all']]);
  assert.deepEqual([...grants.allowed], [], 'nothing was remembered');
  // The bot's block still stops a confirm that holds a blocked kind.
  blocked.add('marketer\nbrowser_submit');
  setBrowserApprovalHooks(grants);
  await assert.rejects(
    requestBrowserApproval(fakeWindow(true), asRequest('sess_home_marketer', ['submit', 'confirm'])),
    /blocked by this bot's permission/
  );
  blocked.clear();
  audits.length = 0;
  // The bot's own block refuses the step, with no card.
  blocked.add('marketer\nbrowser_upload');
  const window = fakeWindow(true);
  setBrowserApprovalHooks(grants);
  await assert.rejects(
    requestBrowserApproval(window, asRequest('sess_home_marketer', ['upload'])),
    /blocked by this bot's permission/
  );
  assert.equal(window.sent.length, 0);
  assert.equal(audits.at(-1)[2], 'blocked');
  // A block it cannot read refuses too.
  setBrowserApprovalHooks({ ...grants, isBlocked: async () => Promise.reject(new Error('store down')) });
  await assert.rejects(
    requestBrowserApproval(fakeWindow(true), asRequest('sess_home_marketer', ['submit'])),
    /blocked by this bot's permission/
  );
  // A schedule run keeps its own rule (run-allowed), and a coding session still never asks.
  blocked.clear();
  setBrowserApprovalHooks(grants);
  assert.equal(
    await requestBrowserApproval(fakeWindow(true), {
      ...asRequest('sess_home_marketer', ['submit']),
      unattended: true,
      unattendedAgent: 'marketer',
    }),
    true
  );
  assert.equal(audits.at(-1)[2], 'run-allowed');
  setBrowserApprovalHooks({});
});

test('each waiting card names its sessions to onPendingSessions, and its answer clears them', async () => {
  const published = [];
  const seat = roomMemberSessionId('abc123', 'marketer');
  setBrowserApprovalHooks({
    resolveRequester: async () => ({ name: 'bot' }),
    surfaceSessionId: (sessionId) => (sessionId === seat ? 'sess_room_chat' : sessionId),
    onPendingSessions: (ids) => published.push(ids),
  });
  const window = fakeWindow(true);
  const first = requestBrowserApproval(window, asRequest('sess_home_marketer', ['submit']));
  await settle();
  assert.deepEqual(published.at(-1), ['sess_home_marketer']);
  decideBrowserApproval(window.contents, window.sent[0].payload.id, 'deny');
  assert.equal(await first, false);
  assert.deepEqual(published.at(-1), []);
  // A card that docks elsewhere marks that chat and the asking session; the window going away clears both.
  const other = fakeWindow(true);
  const second = requestBrowserApproval(other, asRequest(seat, ['submit']));
  await settle();
  assert.deepEqual(published.at(-1), ['sess_room_chat', seat]);
  other.emit('closed');
  assert.equal(await second, false);
  assert.deepEqual(published.at(-1), []);
  setBrowserApprovalHooks({});
});

test('an allow that cannot be saved still runs this once, tells the person, and asks again next time', async () => {
  const grants = {
    ...memoryGrants(),
    remember: async () => {
      throw new Error('store down');
    },
  };
  const first = await ask(grants, 'sess_home_marketer', ['submit'], 'always');
  assert.equal(first.outcome, true);
  assert.deepEqual(
    first.window.sent.map((entry) => entry.payload).filter((payload) => payload.saveFailed),
    [{ id: first.card.id, saveFailed: true }]
  );
  const next = await ask(grants, 'sess_home_marketer', ['submit'], 'deny');
  assert.equal(next.shown, true);
  setBrowserApprovalHooks({});
});

const uploadRequest = (sessionId, kinds, files, receiverOrigin = '') => ({
  ...request(),
  action: 'upload',
  url: 'https://app.example/page?token=secret',
  sessionId,
  kinds,
  paths: files.map((file) => file.path),
  files,
  receiverOrigin,
});
async function askUpload(
  grants,
  sessionId,
  kinds,
  decision,
  files = [{ path: join(tmpdir(), 'a.txt'), size: 12 }],
  receiverOrigin = ''
) {
  const window = fakeWindow(true);
  setBrowserApprovalHooks(grants);
  const pending = requestBrowserApproval(window, uploadRequest(sessionId, kinds, files, receiverOrigin));
  const card = await cardOrSettled(window, pending);
  if (!card) return { shown: false, outcome: await pending, window };
  decideBrowserApproval(window.contents, card.id, decision);
  const outcome = await pending;
  await settle();
  return { shown: true, card, outcome, window };
}

test('an upload card carries the destination origin, each file, and marks files outside the project', async () => {
  const project = realpathSync(mkdtempSync(join(tmpdir(), 'upload-card-project-')));
  const downloads = realpathSync(mkdtempSync(join(tmpdir(), 'upload-card-downloads-')));
  const elsewhere = realpathSync(mkdtempSync(join(tmpdir(), 'upload-card-elsewhere-')));
  try {
    const grants = {
      ...memoryGrants(),
      resolveRequester: async () => ({ name: 'marketer', cwd: project }),
      downloadsDir: () => downloads,
    };
    const files = [
      { path: join(project, 'src', 'in.txt'), size: 5 },
      { path: join(downloads, 'dl.pdf'), size: 2048 },
      { path: join(elsewhere, 'secret.txt'), size: 7 },
    ];
    const { card } = await askUpload(
      grants,
      'sess_home_marketer',
      ['upload'],
      'deny',
      files,
      'https://pay.other.example'
    );
    assert.equal(card.origin, 'https://app.example');
    assert.equal(card.receiverOrigin, 'https://pay.other.example');
    assert.ok(!card.url.includes('secret'));
    assert.deepEqual(
      card.files.map((file) => [file.name, file.path, file.size, file.outside]),
      [
        ['in.txt', files[0].path, 5, false],
        ['dl.pdf', files[1].path, 2048, false],
        ['secret.txt', files[2].path, 7, true],
      ]
    );
    // Per-kind Always allow is offered on uploads regardless of receiver origin.
    assert.deepEqual(card.remember, { kinds: ['upload'] });
    const sameSite = await askUpload(
      grants,
      'sess_home_marketer',
      ['upload'],
      'deny',
      files,
      'https://files.app.example'
    );
    assert.deepEqual(sameSite.card.remember, { kinds: ['upload'] });
    // Without a known working directory nothing is marked.
    const unknown = await askUpload(memoryGrants(), 'sess_home_marketer', ['upload'], 'deny', files);
    assert.deepEqual(
      unknown.card.files.map((file) => file.outside),
      [false, false, false]
    );
  } finally {
    setBrowserApprovalHooks({});
    for (const dir of [project, downloads, elsewhere]) rmSync(dir, { recursive: true, force: true });
  }
});

test('always allow on an upload stores browser_upload per kind while existing site grants stay separated', async () => {
  const audits = [];
  const grants = {
    ...memoryGrants(),
    audit: async (agent, actions, decision) => audits.push([agent, actions, decision]),
  };
  const files = [{ path: join(tmpdir(), 'a.txt'), size: 12 }];
  // Always allow stores browser_upload and covers uploads across sites (even without receiverOrigin).
  const first = await askUpload(grants, 'sess_home_marketer', ['upload'], 'always', files, '');
  assert.deepEqual(first.card.remember, { kinds: ['upload'] });
  assert.equal(first.outcome, true);
  assert.deepEqual([...grants.allowed], ['marketer\nbrowser_upload']);
  const next = await askUpload(grants, 'sess_home_marketer', ['upload'], 'deny', files, 'https://files.other.example');
  assert.deepEqual({ shown: next.shown, outcome: next.outcome }, { shown: false, outcome: true });
  assert.deepEqual(audits.at(-1), ['marketer', ['browser_upload'], 'remembered']);
  // An upload kind grant NEVER covers a submit or post.
  const sameSitePost = await ask(grants, 'sess_home_marketer', ['post'], 'deny', {
    url: 'https://sub.app.example/send',
  });
  assert.equal(sameSitePost.shown, true, 'upload kind grant must never cover submit/post');
  // Existing saved site grants keep working for their own site and stay separated between submit/post and upload.
  const submitOnlyGrants = memoryGrants();
  submitOnlyGrants.allowed.add('marketer\nbrowser_site:https://app.example');
  const submitCovered = await ask(submitOnlyGrants, 'sess_home_marketer', ['submit'], 'deny', {
    url: 'https://sub.app.example/form',
  });
  assert.deepEqual(
    { shown: submitCovered.shown, outcome: submitCovered.outcome },
    { shown: false, outcome: true },
    'existing stored browser_site grant still covers submit/post'
  );
  const uploadBlockedBySeparation = await askUpload(
    submitOnlyGrants,
    'sess_home_marketer',
    ['upload'],
    'deny',
    files,
    'https://files.app.example'
  );
  assert.equal(
    uploadBlockedBySeparation.shown,
    true,
    'submit/post site grant must never cover an upload on the same site'
  );
  const uploadSiteGrants = memoryGrants();
  uploadSiteGrants.allowed.add('marketer\nbrowser_upload_site:https://app.example');
  const uploadSiteCovered = await askUpload(
    uploadSiteGrants,
    'sess_home_marketer',
    ['upload'],
    'deny',
    files,
    'https://files.app.example'
  );
  assert.deepEqual(
    { shown: uploadSiteCovered.shown, outcome: uploadSiteCovered.outcome },
    { shown: false, outcome: true },
    'existing stored browser_upload_site grant still covers uploads on its site'
  );
  // Mixed submit + upload offers Always allow for both kinds.
  const mixedGrants = memoryGrants();
  const mixed = await askUpload(
    mixedGrants,
    'sess_home_marketer',
    ['submit', 'upload'],
    'always',
    files,
    'https://files.app.example'
  );
  assert.deepEqual(mixed.card.remember, { kinds: ['submit', 'upload'] });
  assert.deepEqual([...mixedGrants.allowed], ['marketer\nbrowser_submit', 'marketer\nbrowser_upload']);
  const otherBot = await askUpload(grants, 'sess_home_clerk', ['upload'], 'deny', files, 'https://files.app.example');
  assert.deepEqual(
    { shown: otherBot.shown, outcome: otherBot.outcome },
    { shown: true, outcome: false },
    'another bot'
  );
  setBrowserApprovalHooks({});
});

test('an operator-listed upload (confirm) always asks and is never remembered', async () => {
  const grants = memoryGrants();
  grants.allowed.add('marketer\nbrowser_upload');
  const confirm = await askUpload(grants, 'sess_home_marketer', ['upload', 'confirm'], 'always');
  assert.equal(confirm.shown, true, 'a standing upload allow does not skip an operator confirm');
  assert.equal(confirm.card.remember, null);
  assert.deepEqual([...grants.allowed], ['marketer\nbrowser_upload'], 'nothing new was stored');
  const only = await askUpload(memoryGrants(), 'sess_home_marketer', ['confirm'], 'always');
  assert.equal(only.card.remember, null);
  setBrowserApprovalHooks({});
});

const LIFE = { sessionLife: '5:0' };

test('allow for this session: one card per kind across sites, not another kind, ended by reset/expiry', async (t) => {
  t.mock.timers.enable({ apis: ['Date'], now: 9_000_000 });
  const audits = [];
  const grants = { ...memoryGrants(), isBlocked: async () => false, audit: async (a, k, d) => audits.push([a, k, d]) };
  const session = 'sess_home_sessiontest';
  const first = await ask(grants, session, ['submit'], 'session', {
    ...LIFE,
    url: 'https://app.hackernoon.com/draft',
  });
  assert.equal(first.shown, true);
  assert.deepEqual(first.card.remember, { kinds: ['submit'], session: true });
  assert.equal(first.outcome, true);
  assert.equal(grants.allowed.size, 0, 'nothing is saved for always');
  // Same kind on another site: no card.
  setBrowserApprovalHooks(grants);
  const otherSiteSubmit = await requestBrowserApproval(fakeWindow(true), {
    ...asRequest(session, ['submit'], LIFE),
    url: 'https://elsewhere.example/other',
  });
  assert.equal(otherSiteSubmit, true);
  assert.deepEqual(
    audits.filter(([, , d]) => d.startsWith('session')).map(([, , d]) => d),
    ['session-granted', 'session-remembered']
  );
  // Another kind, another session, an operator confirm: still asked.
  assert.equal(
    (await ask(grants, session, ['post'], 'deny', { ...LIFE, url: 'https://app.hackernoon.com/draft' })).shown,
    true
  );
  assert.equal(
    (await ask(grants, 'sess_home_other', ['submit'], 'deny', { ...LIFE, url: 'https://app.hackernoon.com/draft' }))
      .shown,
    true
  );
  const confirm = await ask(grants, session, ['submit', 'confirm'], 'session', {
    ...LIFE,
    url: 'https://app.hackernoon.com/draft',
  });
  assert.equal(confirm.card.remember, null);
  assert.equal(
    (await ask(grants, session, ['submit', 'confirm'], 'deny', { ...LIFE, url: 'https://app.hackernoon.com/draft' }))
      .shown,
    true,
    'a confirm card grants nothing'
  );
  // A schedule/webhook run on the same session never uses it.
  setBrowserApprovalHooks({ ...grants, isBlocked: async () => false });
  const run = await requestBrowserApproval(fakeWindow(true), {
    ...asRequest(session, ['submit'], LIFE),
    url: 'https://app.hackernoon.com/draft',
    unattended: true,
    unattendedAgent: 'sessiontest',
  });
  assert.equal(run, true);
  assert.equal(audits.at(-1)[2], 'run-allowed');
  // Expires after 12 h.
  t.mock.timers.tick(12 * 60 * 60_000 + 1);
  assert.equal(
    (await ask(grants, session, ['submit'], 'deny', { ...LIFE, url: 'https://app.hackernoon.com/draft' })).shown,
    true,
    'expired'
  );
  // Granted again, then the session is reset (here and in the runtime).
  await ask(grants, session, ['submit'], 'session', { ...LIFE, url: 'https://app.hackernoon.com/draft' });
  endBrowserApprovalSession(session);
  assert.equal(
    (await ask(grants, session, ['submit'], 'deny', { ...LIFE, url: 'https://app.hackernoon.com/draft' })).shown,
    true,
    'reset'
  );
});

test('a browser session allowance is bound to the session life mark and needs one', async () => {
  const grants = { ...memoryGrants(), isBlocked: async () => false };
  const session = 'sess_home_lifemark';
  // No life mark: no session choice is offered and "session" stores nothing.
  const bare = await ask(grants, session, ['submit'], 'session');
  assert.deepEqual(bare.card.remember, { kinds: ['submit'] });
  assert.equal((await ask(grants, session, ['submit'], 'deny')).shown, true);
  // Granted under one life, a runtime clear (another mark) asks again; the new life can grant anew.
  await ask(grants, session, ['submit'], 'session', { sessionLife: '5:0' });
  assert.equal((await ask(grants, session, ['submit'], 'deny', { sessionLife: '5:0' })).shown, false);
  assert.equal((await ask(grants, session, ['submit'], 'deny', { sessionLife: '5:900' })).shown, true, 'cleared');
  assert.equal(
    (await ask(grants, session, ['submit'], 'deny', { sessionLife: '5:0' })).shown,
    true,
    'dropped, not hidden'
  );
});

test('a payment step is a floor: once only, no grant of any kind, not skipped by Allow all actions, never in a run', async () => {
  const audits = [];
  const allowAll = { ...memoryGrants(), isBlocked: async () => false, allowAllActions: async () => true };
  const grants = { ...allowAll, audit: async (a, k, d) => audits.push([a, k, d]) };
  const session = 'sess_home_payfloor';
  // Saved and session allowances exist for the kind; a payment step still asks.
  grants.allowed.add('payfloor\nbrowser_submit');
  const pay = await ask({ ...grants, allowAllActions: async () => false }, session, ['submit'], 'always', {
    ...LIFE,
    payment: true,
  });
  assert.equal(pay.shown, true);
  assert.equal(pay.card.remember, null, 'once or deny only');
  assert.equal(pay.card.payment, true);
  // "Allow all actions" does not skip it.
  grants.allowed.clear();
  assert.equal((await ask(grants, session, ['submit'], 'deny', { ...LIFE, payment: true })).shown, true);
  // Answering "session" on it stores nothing for ordinary submits either.
  await ask({ ...grants, allowAllActions: async () => false }, session, ['submit'], 'session', {
    ...LIFE,
    payment: true,
  });
  assert.equal(
    (await ask({ ...grants, allowAllActions: async () => false }, session, ['submit'], 'deny', LIFE)).shown,
    true
  );
  // Unattended run refuses certain payment.
  setBrowserApprovalHooks(grants);
  await assert.rejects(
    requestBrowserApproval(fakeWindow(true), {
      ...asRequest(session, ['submit'], LIFE),
      unattended: true,
      unattendedAgent: 'payfloor',
      payment: true,
    }),
    /payments aren't allowed/,
    'unattended run refuses certain payment'
  );
  // Certain payment holds in non-bot sessions (e.g. coding session) and never allows grants.
  const codingCertain = await ask(grants, 'sess_coding', ['submit'], 'deny', {
    ...LIFE,
    payment: true,
  });
  assert.equal(codingCertain.shown, true, 'coding session asks for certain payment');
  assert.equal(codingCertain.card.remember, null, 'no grant offered for certain payment');
  assert.equal(codingCertain.card.payment, true);
  // Non-payment post in a non-bot session does not raise a card.
  const codingPlain = await ask(grants, 'sess_coding', ['post'], 'deny', { ...LIFE });
  assert.deepEqual(
    { shown: codingPlain.shown, outcome: codingPlain.outcome },
    { shown: false, outcome: true },
    'non-payment post does not gate a non-bot session'
  );
});

test('a denied card or one that goes away stores no session allowance', async () => {
  const grants = memoryGrants();
  const session = 'sess_home_nostore';
  assert.equal((await ask(grants, session, ['submit'], 'deny', LIFE)).outcome, false);
  const window = fakeWindow(true);
  setBrowserApprovalHooks(grants);
  const pending = requestBrowserApproval(window, asRequest(session, ['submit'], LIFE));
  await cardOrSettled(window, pending);
  window.emit('closed');
  assert.equal(await pending, false);
  assert.equal((await ask(grants, session, ['submit'], 'deny', LIFE)).shown, true);
});

test('approval dialog captures page metadata/snapshot lazily only when shown and degrades if capture fails', async () => {
  const grants = { ...memoryGrants(), isBlocked: async () => false };
  const session = 'sess_home_cardmedia';
  const favicon = 'data:image/png;base64,iVBORw0KGgo=';
  const snapshot = {
    dataUrl: 'data:image/jpeg;base64,/9j/4AAQ',
    width: 640,
    height: 360,
    targetBox: { x: 40, y: 50, width: 120, height: 32 },
  };
  const formFields = [
    { label: 'Subject', value: 'Order #42' },
    { label: 'Password', value: '••••', masked: true },
  ];
  let captureCalls = 0;

  const first = await ask(grants, session, ['submit'], 'always', {
    ...LIFE,
    formFields,
    captureCard: async () => {
      captureCalls += 1;
      return { pageTitle: 'Checkout', favicon, snapshot };
    },
  });
  assert.equal(first.shown, true);
  assert.equal(captureCalls, 1);
  assert.equal(first.card.pageTitle, 'Checkout');
  assert.equal(first.card.favicon, favicon);
  assert.deepEqual(first.card.snapshot, snapshot);
  assert.deepEqual(first.card.formFields, formFields);

  // Standing allow skips raising the card and never invokes captureCard.
  const second = await ask(grants, session, ['submit'], 'deny', {
    ...LIFE,
    captureCard: async () => {
      captureCalls += 1;
      return { pageTitle: 'Should Not Run' };
    },
  });
  assert.equal(second.shown, false);
  assert.equal(captureCalls, 1, 'standing allow must not invoke ask-time snapshot capture');

  // A failing captureCard does not fail or block the approval ask.
  const failing = await ask(grants, 'sess_home_cardmedia_fail', ['submit'], 'once', {
    ...LIFE,
    captureCard: async () => {
      throw new Error('capture failed');
    },
  });
  assert.equal(failing.shown, true);
  assert.equal(failing.outcome, true);
  assert.equal(failing.card.pageTitle, undefined);
  assert.equal(failing.card.favicon, undefined);
  assert.equal(failing.card.snapshot, undefined);
});

test('card request strips query string and fragment from the URL and drops URL-as-pageTitle before sending', async () => {
  const grants = memoryGrants();
  const rawUrl = 'http://127.0.0.1:55322/signin/callback?email=a%40b.com&code=secret123#frag';
  const result = await ask(grants, 'sess_home_marketer', ['submit'], 'once', {
    url: rawUrl,
    pageTitle: '127.0.0.1:55322/signin/callback?email=a%40b.com&code=secret123#frag',
    receiverOrigin: 'http://127.0.0.1:55322/post?leak=1#h',
    captureCard: async () => ({
      pageTitle: '127.0.0.1:55322/signin/callback?email=a%40b.com&code=secret123#frag',
    }),
  });
  assert.equal(result.shown, true);
  assert.equal(result.card.url, 'http://127.0.0.1:55322/signin/callback');
  assert.equal(result.card.pageTitle, undefined, 'pageTitle equal to page URL must be omitted');
  assert.equal(result.card.receiverOrigin, 'http://127.0.0.1:55322');
  const serialized = JSON.stringify(result.card);
  assert.ok(!serialized.includes('secret123'), 'query secret must not appear in any card field');
  assert.ok(!serialized.includes('#frag'), 'fragment must not appear in any card field');
  assert.ok(!serialized.includes('leak=1'), 'receiverOrigin query must not leak');
  setBrowserApprovalHooks({});
});

test('unconfirmed receiver never offers or stores a global standing or session grant', async () => {
  const grants = memoryGrants();
  const first = await ask(grants, 'sess_home_marketer', ['post'], 'always', {
    ...LIFE,
    url: 'https://news.example/article',
    receiverUnconfirmed: true,
  });
  assert.equal(first.shown, true);
  assert.equal(first.outcome, true);
  assert.equal(first.card.remember, null, 'unconfirmed receiver must only ask once/deny');
  assert.deepEqual([...grants.allowed], [], 'always on unconfirmed receiver must not store a global grant');

  const second = await ask(grants, 'sess_home_marketer', ['post'], 'session', {
    ...LIFE,
    url: 'https://news.example/article',
    receiverUnconfirmed: true,
  });
  assert.equal(second.shown, true);
  assert.equal(second.card.remember, null);

  // A real Send/Publish click on another site still asks.
  const realPost = await ask(grants, 'sess_home_marketer', ['post'], 'deny', {
    ...LIFE,
    url: 'https://mail.other.example/compose',
  });
  assert.equal(realPost.shown, true, 'real Send/Publish on another site must still ask');
  setBrowserApprovalHooks({});
});
