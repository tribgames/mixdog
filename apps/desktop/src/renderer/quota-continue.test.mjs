import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';
import { ComposerDock } from './ComposerDock.tsx';
import { defaultSessionLaneStore } from './session-lane-store.ts';
import { t as translate } from './i18n.ts';
import * as quotaContinue from './quota-continue.ts';
import { useConversationIsland } from './use-conversation-island.ts';
import { useConversationQuotaCard, rosterOffersOtherAccount } from './use-conversation-quota-card.ts';
import { inheritSessionDirectly } from './session-inheritance.ts';
import { DESKTOP_TOAST_EVENT } from './desktop-toasts.tsx';
import { transcriptTurnKeys } from './renderer-logic.mjs';

const { latestQuotaFailure, quotaDismissKey, quotaPanelVisible, quotaRemainingLabel, quotaResetLabel } = quotaContinue;
const quota = { provider: 'anthropic', model: 'claude-opus', resetAt: null };
const failed = (extra = {}) => ({ kind: 'turndone', status: 'failed', quota, ...extra });
const keysFor = (items) => items.map(() => 'turn:u1');

test('quota failure: only the latest failed turndone with quota and no later turn', () => {
  const base = [{ kind: 'user', id: 'u1', text: 'hi' }];
  assert.deepEqual(latestQuotaFailure([...base, failed()], keysFor([...base, failed()])), {
    turnKey: 'turn:u1',
    kind: 'quota_exhausted',
    quota,
  });
  for (const kind of ['overloaded', 'rate_limited', 'auth', 'policy', 'context_overflow']) {
    const other = [...base, failed({ errorKind: { kind } })];
    assert.equal(latestQuotaFailure(other, keysFor(other)), null, `${kind} has no usage banner`);
  }
  const plan = [...base, failed({ errorKind: { kind: 'entitlement' } })];
  assert.equal(latestQuotaFailure(plan, keysFor(plan))?.kind, 'entitlement');
  const described = [...base, failed({ quota: { ...quota }, errorKind: { kind: 'quota_exhausted', resetAt: 5_000 } })];
  assert.equal(latestQuotaFailure(described, keysFor(described))?.quota.resetAt, 5_000, 'reset from the descriptor');
  const noQuota = [...base, { kind: 'turndone', status: 'failed' }];
  assert.equal(latestQuotaFailure(noQuota, keysFor(noQuota)), null);
  const done = [...base, failed({ status: 'done' })];
  assert.equal(latestQuotaFailure(done, keysFor(done)), null);
  const later = [...base, failed(), { kind: 'user', id: 'u2', text: 'again' }];
  assert.equal(latestQuotaFailure(later, keysFor(later)), null, 'a later turn hides it');
  assert.equal(latestQuotaFailure([], []), null);
});

test('a stop the user’s own setting made carries what it was: the usage cap or a pin to a gone account', () => {
  const base = [{ kind: 'user', id: 'u1', text: 'hi' }];
  const held = (hold) => {
    const items = [...base, failed({ quota: { ...quota, hold } })];
    return latestQuotaFailure(items, keysFor(items))?.quota.hold;
  };
  assert.deepEqual(held({ kind: 'cap', percent: 80 }), { kind: 'cap', percent: 80 });
  assert.deepEqual(held({ kind: 'pinMissing' }), { kind: 'pinMissing' });
  assert.deepEqual(held({ kind: 'pinnedLimit' }), { kind: 'pinnedLimit' });
  assert.equal(held(undefined), undefined, "the provider's own limit holds nothing of the user's");
  assert.equal(held({ kind: 'cap' }), undefined, 'a cap without its value is not read as one');
});

test('panel visibility: idle, undismissed, quota present', () => {
  const failure = { turnKey: 'turn:u1', kind: 'quota_exhausted', quota };
  const state = { failure, sessionId: 's1', busy: false, dismissedKey: '' };
  assert.equal(quotaPanelVisible(state), true, 'exhausted quota stays visible without a known reset');
  const known = { ...failure, quota: { ...quota, resetAt: 5_000 } };
  assert.equal(quotaPanelVisible({ ...state, failure: known }), true);
  assert.equal(quotaPanelVisible({ ...state, failure: { ...failure, kind: 'billing' } }), true);
  assert.equal(quotaPanelVisible({ ...state, failure: null }), false, 'no quota failure / a later turn');
  const live = { ...state, failure: known };
  assert.equal(quotaPanelVisible({ ...live, busy: true }), false);
  assert.equal(quotaPanelVisible({ ...live, dismissedKey: quotaDismissKey('s1', 'turn:u1') }), false);
  assert.equal(quotaPanelVisible({ ...live, dismissedKey: quotaDismissKey('s1', 'turn:u0') }), true);
});

test('remaining label rounds up to whole minutes', () => {
  const now = 1_000_000;
  const at = (ms) => quotaRemainingLabel(now + ms, now);
  assert.equal(at((2 * 60 + 15) * 60_000), '2h 15m');
  assert.equal(at((2 * 60 + 5) * 60_000), '2h 05m');
  assert.equal(at(2 * 3_600_000), '2h');
  assert.equal(at(5 * 60_000 - 1), '5m');
  assert.equal(at(1), '1m');
  assert.equal(at((26 * 60 + 15) * 60_000), '1d 02h 15m');
  assert.equal(at(-5), translate('Under 1m'));
});

test('reset label is HH:mm today and carries the day otherwise', () => {
  const now = new Date(2026, 9, 12, 9, 0).getTime();
  assert.equal(quotaResetLabel(new Date(2026, 9, 12, 18, 40).getTime(), now), '18:40');
  assert.equal(quotaResetLabel(new Date(2026, 9, 13, 3, 5).getTime(), now), '10/13 03:05');
});

test('account guidance needs a manual roster with another signed-in account', () => {
  const accounts = [
    { id: 'a', authenticated: true },
    { id: 'b', authenticated: true },
  ];
  assert.equal(rosterOffersOtherAccount({ policy: 'manual', selectedId: 'a', accounts }), true);
  assert.equal(rosterOffersOtherAccount({ auto: false, selectedId: 'a', accounts }), true, 'legacy auto off');
  assert.equal(rosterOffersOtherAccount({ policy: 'limit', selectedId: 'a', accounts }), false, 'rotation does it');
  assert.equal(rosterOffersOtherAccount({ selectedId: 'a', accounts }), false, 'no policy: limit');
  assert.equal(rosterOffersOtherAccount({ policy: 'manual', selectedId: 'a', accounts: accounts.slice(0, 1) }), false);
  assert.equal(
    rosterOffersOtherAccount({
      policy: 'manual',
      selectedId: 'a',
      accounts: [
        accounts[0],
        { id: 'b', authenticated: true, reauthRequired: true },
        { id: 'c', authenticated: false },
      ],
    }),
    false,
    'signed-out accounts do not count'
  );
  assert.equal(rosterOffersOtherAccount(null), false);
});

/** Observers the test can fire (width changes). */
const observers = new Set();

function mount(t) {
  const { dom, root } = installTestDom(t, {
    expose: ['HTMLElement', 'Element', 'Node', 'KeyboardEvent', 'MouseEvent', 'MutationObserver', 'CustomEvent'],
    globals: {
      ResizeObserver: class {
        constructor(callback) {
          this.callback = callback;
        }
        observe() {
          observers.add(this);
        }
        disconnect() {
          observers.delete(this);
        }
      },
    },
    rootId: 'root',
  });
  dom.window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
  dom.window.requestAnimationFrame = (callback) => dom.window.setTimeout(() => callback(Date.now()), 16);
  dom.window.cancelAnimationFrame = (id) => dom.window.clearTimeout(id);
  dom.window.mixdogDesktop = {};
  t.after(() => defaultSessionLaneStore.clear());
  return { root, document: dom.window.document };
}

const dockProps = (overrides = {}) => ({
  sessionId: 'island-session',
  goalSubmissionId: '',
  showProjectSelector: false,
  reviewItems: [],
  reviewActive: true,
  reviewBusy: false,
  reviewSessionId: '',
  reviewCwd: '',
  children: React.createElement('form', { className: 'composer' }),
  ...overrides,
});

const banner = (document) => document.querySelector('.composer-quota-card');
const dockOrder = (document) =>
  [...document.querySelector('.composer-region').children].flatMap((child) =>
    child.classList.contains('composer-tray')
      ? [...child.querySelector('.composer-tray-body').children].map((item) => item.className)
      : [child.className]
  );
const guidanceText = (otherAccount = false) =>
  otherAccount
    ? translate("Switch accounts or to another provider's model to continue now")
    : translate("Switch to another provider's model to continue now");

function quotaBanner(t) {
  const { root, document } = mount(t);
  const calls = [];
  const render = (quotaCard) =>
    act(async () => root.render(React.createElement(ComposerDock, { ...dockProps(), quotaCard })));
  const resetAt = Date.now() + (2 * 60 + 15) * 60_000 - 1_000;
  return { document, calls, render, resetAt };
}

test('the quota banner is one line between the island and the composer, with no close', async (t) => {
  const { document, calls, render, resetAt } = quotaBanner(t);
  await render(null);
  assert.equal(banner(document), null);

  const time = quotaResetLabel(resetAt);
  await render({
    resetAt,
    otherAccount: false,
    reserved: false,
    busy: false,
    onToggleResume: () => calls.push('toggle'),
  });
  const section = banner(document);
  assert.deepEqual(dockOrder(document), ['composer-island-slot', 'composer-quota-card', 'composer']);
  assert.equal(document.querySelector('.composer-island-slot').dataset.mode, 'pill', 'the island stays a pill');
  assert.ok(section.querySelector('svg.composer-quota-card-icon'), 'warning glyph');
  assert.equal(section.querySelector('.composer-quota-card-title').textContent, translate('Usage limit reached'));
  assert.equal(
    section.querySelector('.composer-quota-card-reset').textContent,
    translate('· {{remaining}} left', {
      remaining: '2h 15m',
    })
  );
  assert.equal(section.querySelector('.composer-quota-card-guide').textContent, `· ${guidanceText()}`);
  assert.equal(section.dataset.guidanceHidden, undefined, 'room for the guidance');
  const buttons = [...section.querySelectorAll('button')];
  assert.deepEqual(
    buttons.map((button) => [button.textContent, button.classList.contains('composer-island-button-primary')]),
    [[translate('Resume at {{time}}', { time }), true]],
    'only the resume button: no close, no switch'
  );
  assert.equal(buttons[0].getAttribute('aria-pressed'), 'false');
  assert.equal(buttons[0].dataset.reserved, undefined, 'off: the clock stays still');
  await act(async () => buttons[0].click());
  assert.deepEqual(calls, ['toggle']);
});

test('a remote outage renders no connection card above the composer while blocking sends', async (t) => {
  const { root, document } = mount(t);
  const { RemoteConnectionBanner, useRemoteSendBlocked } = await import('./RemoteConnectionBanner.tsx');
  const { clearRemoteConnectionState, setRemoteConnectionState } = await import('./remote-connection-state.ts');
  const page = globalThis.window;
  const realSetTimeout = page.setTimeout;
  // The ten seconds a short gap is given before the outage begins pass at once.
  page.setTimeout = (callback, ms, ...args) => realSetTimeout(callback, ms === 10_000 ? 0 : ms, ...args);
  let sendBlocked = false;
  function Probe() {
    sendBlocked = useRemoteSendBlocked();
    return null;
  }
  t.after(() => {
    page.setTimeout = realSetTimeout;
    clearRemoteConnectionState();
  });
  await act(async () =>
    root.render(
      React.createElement(
        React.Fragment,
        null,
        React.createElement(RemoteConnectionBanner),
        React.createElement(Probe),
        React.createElement(ComposerDock, dockProps())
      )
    )
  );
  await act(async () => setRemoteConnectionState('reconnecting'));
  await act(() => new Promise((resolve) => realSetTimeout(resolve, 10)));
  assert.deepEqual(dockOrder(document), ['composer-island-slot', 'composer']);
  assert.equal(document.querySelector('.composer-connection-line'), null);
  assert.equal(sendBlocked, true);
});

test('a stop at the usage cap the user set says so, and says it short when the full title has no room', async (t) => {
  const { document, render, resetAt } = quotaBanner(t);
  const window = document.defaultView;
  const full = translate('Reached the usage cap you set ({{percent}}%)', { percent: 80 });
  const short = translate('Usage cap ({{percent}}%) reached', { percent: 80 });
  // The line as the stylesheet lays it out: `room` for the title and the guidance together; the title takes its own
  // width up to all of it (cut past that), the guidance what is left. That it is so in Chrome, and the wrap below one
  // line, is composer-quota-card-layout.slow.test.mjs.
  let room = 600;
  const own = (element) => element.textContent.length * 8;
  const scroll = Object.getOwnPropertyDescriptor(window.HTMLElement.prototype, 'scrollWidth');
  const client = Object.getOwnPropertyDescriptor(window.Element.prototype, 'clientWidth');
  Object.defineProperty(window.HTMLElement.prototype, 'scrollWidth', {
    configurable: true,
    get() {
      return this.classList?.contains('composer-quota-card-title') ? own(this) : 0;
    },
  });
  Object.defineProperty(window.Element.prototype, 'clientWidth', {
    configurable: true,
    get() {
      const title = this.parentElement?.querySelector('.composer-quota-card-title');
      if (this.classList?.contains('composer-quota-card-title')) return Math.min(own(this), room);
      if (this.classList?.contains('composer-quota-card-guide') && title) return room - Math.min(own(title), room);
      return 0;
    },
  });
  t.after(() => {
    if (scroll) Object.defineProperty(window.HTMLElement.prototype, 'scrollWidth', scroll);
    if (client) Object.defineProperty(window.Element.prototype, 'clientWidth', client);
  });
  await render({ hold: { kind: 'cap', percent: 80 }, resetAt, otherAccount: false, reserved: false, busy: false });
  const section = banner(document);
  const title = () => section.querySelector('.composer-quota-card-title').textContent;
  assert.equal(section.getAttribute('aria-label'), full);
  assert.equal(title(), full, 'room for the whole title');
  assert.ok(section.querySelector('.composer-quota-card-reset'), 'the reset time stays');
  assert.equal(section.querySelector('.composer-quota-card-guide').textContent, `· ${guidanceText()}`);

  room = full.length * 8 - 1;
  await act(async () => {
    for (const observer of observers) observer.callback([]);
  });
  assert.equal(title(), short, 'too narrow: the short form shows');
  assert.equal(section.getAttribute('aria-label'), full, 'the whole title stays the card name');

  room = 600;
  await act(async () => {
    for (const observer of observers) observer.callback([]);
  });
  assert.equal(title(), full, 'wide again: the whole title');
});

test('a pinned account at its limit stops the route saying so', async (t) => {
  const { document, render, resetAt } = quotaBanner(t);
  await render({ hold: { kind: 'pinnedLimit' }, resetAt, otherAccount: true, reserved: false, busy: false });
  assert.equal(
    banner(document).querySelector('.composer-quota-card-title').textContent,
    translate('The pinned account reached its limit')
  );
});

test('a reserved resume spins its button and pressing it cancels', async (t) => {
  const { document, calls, render, resetAt } = quotaBanner(t);
  await render({
    resetAt,
    otherAccount: false,
    reserved: true,
    busy: false,
    onToggleResume: () => calls.push('toggle'),
  });
  const reserved = banner(document).querySelector('button');
  assert.equal(reserved.getAttribute('aria-pressed'), 'true');
  assert.equal(reserved.dataset.reserved, 'true', 'on: the icon spins');
  assert.equal(reserved.getAttribute('title'), translate('Resume reserved · click to cancel'));
});

test('a quota stop with an unknown reset has no time part and no resume button', async (t) => {
  const { document, render } = quotaBanner(t);
  await render({ resetAt: null, otherAccount: true, reserved: false, busy: false });
  assert.equal(banner(document).querySelector('.composer-quota-card-reset'), null);
  assert.equal(banner(document).querySelector('button'), null);
  assert.equal(banner(document).querySelector('.composer-quota-card-guide').textContent, `· ${guidanceText(true)}`);
});

test('a plan or billing stop shows its own guidance and never offers a resume', async (t) => {
  const { root, document } = mount(t);
  for (const [kind, title, guide] of [
    ['entitlement', 'Not included in your plan', 'Upgrade your plan, or choose another model or provider.'],
    ['billing', 'Out of credits or at spend limit', 'Check your billing with the provider, then try again.'],
  ]) {
    await act(async () =>
      root.render(
        React.createElement(ComposerDock, {
          ...dockProps(),
          quotaCard: { kind, resetAt: null, otherAccount: false, reserved: false, busy: false },
        })
      )
    );
    const section = banner(document);
    assert.equal(section.querySelector('.composer-quota-card-title').textContent, translate(title));
    assert.equal(section.querySelector('.composer-quota-card-guide').textContent, `· ${translate(guide)}`);
    assert.equal(section.querySelector('button'), null);
    assert.equal(section.querySelector('.composer-quota-card-reset'), null);
  }
});

test('a guidance that does not fit is hidden and kept as the tooltip and description', async (t) => {
  const { root, document } = mount(t);
  const window = document.defaultView;
  let room = 200;
  const text = (element) => element.classList?.contains('composer-quota-card-guide');
  const scroll = Object.getOwnPropertyDescriptor(window.HTMLElement.prototype, 'scrollWidth');
  const client = Object.getOwnPropertyDescriptor(window.Element.prototype, 'clientWidth');
  Object.defineProperty(window.HTMLElement.prototype, 'scrollWidth', {
    configurable: true,
    get() {
      return text(this) ? 480 : 0;
    },
  });
  Object.defineProperty(window.Element.prototype, 'clientWidth', {
    configurable: true,
    get() {
      return text(this) ? room : 0;
    },
  });
  t.after(() => {
    if (scroll) Object.defineProperty(window.HTMLElement.prototype, 'scrollWidth', scroll);
    if (client) Object.defineProperty(window.Element.prototype, 'clientWidth', client);
  });
  const resetAt = Date.now() + 3_600_000;
  await act(async () =>
    root.render(
      React.createElement(ComposerDock, {
        ...dockProps(),
        quotaCard: { resetAt, otherAccount: false, reserved: false, busy: false, onToggleResume() {} },
      })
    )
  );
  const section = banner(document);
  assert.equal(section.dataset.guidanceHidden, 'true');
  assert.equal(section.title, guidanceText());
  assert.equal(document.getElementById(section.getAttribute('aria-describedby')).textContent, guidanceText());
  assert.ok(section.querySelector('.composer-quota-card-title'), 'title stays');
  assert.ok(section.querySelector('.composer-quota-card-reset'), 'reset stays');
  assert.ok(section.querySelector('button'), 'resume stays');

  room = 600;
  await act(async () => {
    for (const observer of observers) observer.callback([]);
  });
  assert.equal(section.dataset.guidanceHidden, undefined, 'wide again: the guidance shows');
  assert.equal(section.hasAttribute('title'), false);
  assert.equal(section.hasAttribute('aria-describedby'), false);
});

function QuotaHarness(props) {
  const { quotaCard, quotaResume } = useConversationQuotaCard(props);
  return React.createElement(ComposerDock, { ...dockProps(), quotaCard, quotaResume });
}

const conversation = [
  { kind: 'user', id: 'u1', text: 'hi' },
  { kind: 'assistant', id: 'a1', text: 'hello' },
  { kind: 'turndone', id: 'd1', status: 'done' },
];
const quotaStop = (resetAt) => [
  ...conversation,
  { kind: 'user', id: 'u2', text: 'do it' },
  {
    kind: 'turndone',
    id: 'd2',
    status: 'failed',
    quota: { provider: 'anthropic-oauth', model: 'claude-opus', resetAt },
  },
];

const settle = () => new Promise((resolve) => setTimeout(resolve, 0));

/** The host's quota calls and the exhausted provider's account roster. */
function quotaHost(document, roster = null) {
  const host = { schedules: [], cancels: [], retries: [], rosterReads: [], roster };
  document.defaultView.mixdogDesktop = {
    scheduleQuotaResume: async (sessionId) => {
      host.schedules.push(sessionId);
      return true;
    },
    cancelQuotaResume: async (sessionId) => {
      host.cancels.push(sessionId);
      return true;
    },
    invokeCapability: async ({ capability, args, sessionId }) => {
      if (capability === 'retryFailedTurn') {
        host.retries.push({ sessionId, args });
        return { value: true };
      }
      assert.equal(capability, 'getProviderAccounts');
      host.rosterReads.push(args[0]);
      if (!host.roster) throw new Error('no roster');
      return { value: host.roster };
    },
  };
  return host;
}

function quotaProps(overrides = {}) {
  const settledItems = overrides.settledItems ?? quotaStop(Date.now() + 3_600_000);
  return {
    draftMode: false,
    snapshot: { sessionId: 's1' },
    sessionId: 's1',
    pendingPromptCount: 0,
    invokeResult: async (action) => action(),
    ...overrides,
    settledItems,
    settledTurnKeys: transcriptTurnKeys(settledItems),
  };
}

function quotaReservation(t) {
  const now = new Date(2026, 9, 12, 13, 0).getTime();
  t.mock.method(Date, 'now', () => now);
  const { root, document } = mount(t);
  const host = quotaHost(document);
  const resetAt = now + 10 * 60_000;
  const waiting = {
    state: 'waiting',
    turnKey: 'turn:u2',
    provider: 'anthropic-oauth',
    model: 'claude-opus',
    resetAt: now + 24 * 60_000,
  };
  const render = (quotaResume, chatProvider = 'anthropic-oauth', stoppedAt = resetAt) =>
    act(async () => {
      root.render(
        React.createElement(
          QuotaHarness,
          quotaProps({
            chatProvider,
            settledItems: quotaStop(stoppedAt),
            snapshot: { sessionId: 's1', quotaResume },
          })
        )
      );
    });
  return { document, host, waiting, render };
}

test('a desktop reservation keeps the original quota countdown and leaves an unknown reset blank', async (t) => {
  const { document, waiting, render } = quotaReservation(t);
  await render(waiting);
  const known = banner(document).querySelector('.composer-quota-card-reset')?.textContent;
  await render(waiting, 'anthropic-oauth', null);
  const unknown = banner(document).querySelector('.composer-quota-card-reset')?.textContent;
  assert.deepEqual({ known, unknown }, { known: '· 10m left', unknown: undefined });
  assert.equal(banner(document).querySelector('button').textContent, translate('Cancel resume'));
});

test('phone quota actions distinguish reset time, the actual reservation and a usable model', async (t) => {
  const { document, host, waiting, render } = quotaReservation(t);
  document.documentElement.setAttribute('data-mixdog-mobile-tabs', '');
  const check = (heading, label, pressed) => {
    const section = banner(document);
    const button = section.querySelector('button');
    assert.equal(section.querySelector('.composer-quota-card-title').textContent, heading);
    assert.equal(section.querySelector('.composer-quota-card-reset'), null);
    assert.equal(button.textContent, label);
    assert.equal(button.getAttribute('aria-pressed'), pressed);
    assert.equal(
      document.getElementById(button.getAttribute('aria-describedby')),
      section.querySelector('.composer-quota-card-text')
    );
    return button;
  };
  await render(null);
  const schedule = check('Quota reached', 'Resume at 13:10', 'false');
  const section = banner(document);
  assert.equal(document.getElementById(section.getAttribute('aria-describedby')).textContent, guidanceText());
  await act(async () => schedule.click());
  assert.deepEqual(host.schedules, ['s1']);

  await render(waiting);
  const cancel = check('Auto-resume at 13:24', 'Cancel reservation', 'true');
  await act(async () => cancel.click());
  assert.deepEqual(host.cancels, ['s1']);
  await render(waiting, 'anthropic-oauth', null);
  check('Auto-resume at 13:24', 'Cancel reservation', 'true');

  await render(waiting, 'openai-oauth');
  const resume = check('Model changed', 'Resume now', null);
  assert.equal(resume.dataset.reserved, undefined);
  await act(async () => resume.click());
  assert.deepEqual(host.retries, [{ sessionId: 's1', args: ['s1', 'turn:u2'] }]);
});

test('a changed model offers immediate resume only outside the stop limit without automatically submitting', async (t) => {
  const { root, document } = mount(t);
  const host = quotaHost(document);
  const resetAt = Date.now() + 3_600_000;
  const render = (chatProvider, chatModel, settledItems = quotaStop(resetAt)) =>
    act(async () => {
      root.render(
        React.createElement(
          QuotaHarness,
          quotaProps({
            chatProvider,
            chatModel,
            settledItems,
          })
        )
      );
      await settle();
    });
  await render('anthropic-oauth', 'claude-opus');
  assert.ok(banner(document), 'still on the exhausted model');
  // Without a model-scoped limit on the stop, a same-provider model switch does not count as switched.
  await render('anthropic-oauth', 'claude-sonnet');
  assert.equal(banner(document).querySelector('.composer-quota-card-guide').textContent, `· ${guidanceText()}`);
  assert.notEqual(banner(document).querySelector('button').textContent, translate('Resume with changed model'));
  // A cross-provider switch always counts as switched.
  await render('openai-oauth', 'gpt-5.1');
  assert.equal(banner(document).querySelectorAll('button').length, 1);
  assert.equal(banner(document).querySelector('button').textContent, translate('Resume with changed model'));
  assert.deepEqual(host.retries, []);
  await act(async () => {
    banner(document).querySelector('button').click();
    await settle();
  });
  assert.deepEqual(host.retries, [{ sessionId: 's1', args: ['s1', 'turn:u2'] }]);
  await render('', '');
  assert.ok(banner(document), 'unknown chat route keeps the banner');
});

test('a deferred model switch respects the limit scope recorded on the stop', async (t) => {
  const { root, document } = mount(t);
  const host = quotaHost(document);
  const approvals = {
    approvalDock: null,
    answerQuestion: null,
    answerHint: '',
    retiredApproval: null,
    answeredElsewhere: false,
    viewerDevice: '',
    wrapSubmit: (fn) => fn,
  };
  const actions = { composerInvokeResult: async (action) => action() };
  function IslandHarness({ routeSnapshot, settledItems }) {
    const island = useConversationIsland({
      approvals,
      draftMode: false,
      snapshot: { sessionId: 's1' },
      routeSnapshot,
      settledItems,
      settledTurnKeys: transcriptTurnKeys(settledItems),
      pendingPromptCount: 0,
      actions,
    });
    return React.createElement(ComposerDock, {
      ...dockProps(),
      quotaCard: island.quotaCard,
      quotaResume: island.quotaResume,
    });
  }
  const stoppedWith = (quotaRecord) => [
    ...conversation,
    { kind: 'user', id: 'u2', text: 'do it' },
    {
      kind: 'turndone',
      id: 'd2',
      status: 'failed',
      provider: quotaRecord.provider,
      modelId: quotaRecord.model,
      quota: quotaRecord,
    },
  ];
  const render = (routeSnapshot, settledItems) =>
    act(async () => {
      root.render(React.createElement(IslandHarness, { routeSnapshot, settledItems }));
      await settle();
    });

  // Shared 5H account-scoped stop: Opus -> Sonnet on the same provider stays on switch guidance;
  // picking another provider (held in pendingRoute -> routeSnapshot.provider/model) offers immediate resume.
  const accountStop = stoppedWith({
    provider: 'anthropic-oauth',
    model: 'claude-opus-4-6',
    resetAt: null,
    scope: { kind: 'account' },
  });
  await render(
    {
      sessionId: 's1',
      provider: 'anthropic-oauth',
      model: 'claude-sonnet-4-6',
      sessionProvider: 'anthropic-oauth',
      sessionModel: 'claude-opus-4-6',
    },
    accountStop
  );
  assert.equal(banner(document).querySelector('.composer-quota-card-guide').textContent, `· ${guidanceText()}`);
  assert.equal(banner(document).querySelector('button'), null);

  await render(
    {
      sessionId: 's1',
      provider: 'openai-oauth',
      model: 'gpt-5.4',
      sessionProvider: 'anthropic-oauth',
      sessionModel: 'claude-opus-4-6',
    },
    accountStop
  );
  assert.equal(banner(document).querySelector('button').textContent, translate('Resume with changed model'));

  // Older/unknown stop with no scope field: same-provider switch is treated as not switched.
  const unknownScopeStop = stoppedWith({ provider: 'anthropic-oauth', model: 'claude-opus-4-6', resetAt: null });
  await render(
    {
      sessionId: 's1',
      provider: 'anthropic-oauth',
      model: 'claude-sonnet-4-6',
      sessionProvider: 'anthropic-oauth',
      sessionModel: 'claude-opus-4-6',
    },
    unknownScopeStop
  );
  assert.equal(banner(document).querySelector('.composer-quota-card-guide').textContent, `· ${guidanceText()}`);
  assert.equal(banner(document).querySelector('button'), null);

  // Model-scoped stop (seven_day_opus): another Opus stays blocked, Sonnet is outside the scope and resumes.
  const opusOnlyStop = stoppedWith({
    provider: 'anthropic-oauth',
    model: 'claude-opus-4-5',
    resetAt: null,
    scope: { kind: 'model', models: ['opus'] },
  });
  await render(
    {
      sessionId: 's1',
      provider: 'anthropic-oauth',
      model: 'claude-opus-4-6',
      sessionProvider: 'anthropic-oauth',
      sessionModel: 'claude-opus-4-5',
    },
    opusOnlyStop
  );
  assert.equal(banner(document).querySelector('button'), null);

  await render(
    {
      sessionId: 's1',
      provider: 'anthropic-oauth',
      model: 'claude-sonnet-4-6',
      sessionProvider: 'anthropic-oauth',
      sessionModel: 'claude-opus-4-5',
    },
    opusOnlyStop
  );
  assert.equal(
    banner(document).querySelector('.composer-quota-card-guide').textContent,
    `· ${translate('Continue from where you left off.')}`
  );
  assert.equal(banner(document).querySelector('button').textContent, translate('Resume with changed model'));

  // Codex except-scoped stop (5H covers everything except gpt-5-codex-spark): gpt-5.3 stays blocked, spark resumes.
  const codexExceptStop = stoppedWith({
    provider: 'openai-oauth',
    model: 'gpt-5.4',
    resetAt: null,
    scope: { kind: 'model', except: ['gpt-5-codex-spark'] },
  });
  await render(
    {
      sessionId: 's1',
      provider: 'openai-oauth',
      model: 'gpt-5.3',
      sessionProvider: 'openai-oauth',
      sessionModel: 'gpt-5.4',
    },
    codexExceptStop
  );
  assert.equal(banner(document).querySelector('button'), null);

  await render(
    {
      sessionId: 's1',
      provider: 'openai-oauth',
      model: 'gpt-5-codex-spark',
      sessionProvider: 'openai-oauth',
      sessionModel: 'gpt-5.4',
    },
    codexExceptStop
  );
  assert.equal(banner(document).querySelector('button').textContent, translate('Resume with changed model'));
  await act(async () => {
    banner(document).querySelector('button').click();
    await settle();
  });
  assert.deepEqual(host.retries, [{ sessionId: 's1', args: ['s1', 'turn:u2'] }]);
});

test('pooled composite scope allows switching to a model another account can serve while keeping shared 5H blocked', async (t) => {
  const { root, document } = mount(t);
  const host = quotaHost(document);
  const stoppedWith = (quotaValue) => [
    { kind: 'user', id: 'u2', text: 'go' },
    { kind: 'turndone', status: 'failed', quota: quotaValue },
  ];
  const render = (chatProvider, chatModel, items) =>
    act(async () => {
      root.render(
        React.createElement(
          QuotaHarness,
          quotaProps({
            chatProvider,
            chatModel,
            settledItems: items,
          })
        )
      );
      await settle();
    });

  // Antigravity pool: account A blocks Gemini (no separate Argon bucket), account B blocks only Argon.
  // Intersection is `all([gemini, argon])`: gemini-4-argon stays blocked, gemini-3.8-flash is usable on B.
  const pooledAntigravityStop = stoppedWith({
    provider: 'antigravity-oauth',
    model: 'gemini-4-argon',
    resetAt: null,
    scope: {
      kind: 'all',
      scopes: [
        { kind: 'model', models: ['gemini'] },
        { kind: 'model', models: ['argon'] },
      ],
    },
  });
  await render('antigravity-oauth', 'gemini-4-argon', pooledAntigravityStop);
  assert.equal(banner(document).querySelector('button'), null);

  await render('antigravity-oauth', 'gemini-3.8-flash', pooledAntigravityStop);
  assert.equal(banner(document).querySelector('button').textContent, translate('Resume with changed model'));
  await act(async () => {
    banner(document).querySelector('button').click();
    await settle();
  });
  assert.deepEqual(host.retries, [{ sessionId: 's1', args: ['s1', 'turn:u2'] }]);

  // Anthropic shared 5H stays account-wide: Opus -> Sonnet stays blocked.
  const anthropicSharedStop = stoppedWith({
    provider: 'anthropic-oauth',
    model: 'claude-opus-4-6',
    resetAt: null,
    scope: { kind: 'account' },
  });
  await render('anthropic-oauth', 'claude-sonnet-4-6', anthropicSharedStop);
  assert.equal(banner(document).querySelector('button'), null);
});

test('a pinned account’s own stop is escaped by changing or clearing the pin on the same model', async (t) => {
  const { root, document } = mount(t);
  const host = quotaHost(document);
  const render = (chatAccount, quotaValue) =>
    act(async () => {
      const settledItems = [
        { kind: 'user', id: 'u2', text: 'go' },
        { kind: 'turndone', status: 'failed', quota: quotaValue },
      ];
      root.render(
        React.createElement(
          QuotaHarness,
          quotaProps({ chatProvider: 'openai-oauth', chatModel: 'gpt-5.5', chatAccount, settledItems })
        )
      );
      await settle();
    });
  const pinnedStop = (hold) => ({
    provider: 'openai-oauth',
    model: 'gpt-5.5',
    resetAt: null,
    scope: { kind: 'account' },
    hold,
    account: 'acct-b',
  });

  for (const hold of [{ kind: 'pinnedLimit' }, { kind: 'pinMissing' }]) {
    await render('acct-b', pinnedStop(hold));
    assert.equal(banner(document).querySelector('button'), null, `${hold.kind}: the same pin stays stopped`);
    await render('acct-a', pinnedStop(hold));
    assert.equal(banner(document).querySelector('button')?.textContent, translate('Resume with changed model'));
    await render('', pinnedStop(hold));
    assert.equal(banner(document).querySelector('button')?.textContent, translate('Resume with changed model'));
  }
  await act(async () => {
    banner(document).querySelector('button').click();
    await settle();
  });
  assert.deepEqual(host.retries, [{ sessionId: 's1', args: ['s1', 'turn:u2'] }]);

  // An unpinned stop held every account: pinning one of them escapes nothing.
  const { account: _, ...unpinned } = pinnedStop(undefined);
  await render('acct-a', unpinned);
  assert.equal(banner(document).querySelector('button'), null);

  document.documentElement.setAttribute('data-mixdog-mobile-tabs', '');
  await render('acct-a', pinnedStop({ kind: 'pinnedLimit' }));
  assert.equal(banner(document).querySelector('.composer-quota-card-title').textContent, 'Account changed');
  assert.equal(banner(document).querySelector('button').textContent, 'Resume now');
});

test('a usable route offers one-click immediate resume even with a timed reservation', async (t) => {
  const { root, document } = mount(t);
  const host = quotaHost(document);
  const resetAt = Date.now() + 3_600_000;
  const waitingResume = {
    state: 'waiting',
    turnKey: 'turn:u2',
    provider: 'anthropic-oauth',
    model: 'claude-opus',
    resetAt,
  };
  const render = (chatProvider, chatModel, quotaResume) =>
    act(async () => {
      root.render(
        React.createElement(
          QuotaHarness,
          quotaProps({
            chatProvider,
            chatModel,
            settledItems: quotaStop(resetAt),
            snapshot: { sessionId: 's1', quotaResume },
          })
        )
      );
      await settle();
    });

  // On the exhausted route, a reservation still shows Cancel resume.
  await render('anthropic-oauth', 'claude-opus', waitingResume);
  assert.equal(banner(document).querySelector('button').textContent, translate('Cancel resume'));
  assert.equal(banner(document).querySelector('button').dataset.reserved, 'true');

  // Switching to another provider immediately surfaces one-click Resume with changed model despite the reservation.
  await render('openai-oauth', 'gpt-new', waitingResume);
  assert.equal(banner(document).querySelectorAll('button').length, 1);
  const button = banner(document).querySelector('button');
  assert.equal(button.textContent, translate('Resume with changed model'));
  assert.equal(button.dataset.reserved, undefined);
  assert.equal(button.getAttribute('aria-pressed'), null);
  await act(async () => {
    button.click();
    await settle();
  });
  assert.deepEqual(host.cancels, []);
  assert.deepEqual(host.retries, [{ sessionId: 's1', args: ['s1', 'turn:u2'] }]);
});

test('a refused immediate resume reports an actionable error instead of silently doing nothing', async (t) => {
  const { root, document } = mount(t);
  quotaHost(document);
  document.defaultView.mixdogDesktop.invokeCapability = async () => ({ value: false });
  const errors = [];
  await act(async () => {
    root.render(
      React.createElement(
        QuotaHarness,
        quotaProps({
          chatProvider: 'openai-oauth',
          chatModel: 'gpt-new',
          invokeResult: async (action) => {
            try {
              return await action();
            } catch (error) {
              errors.push(error.message);
            }
          },
        })
      )
    );
    await settle();
  });
  await act(async () => {
    banner(document).querySelector('button').click();
    await settle();
  });
  assert.deepEqual(errors, [translate('Unable to resume this turn. Check its status or send a new message.')]);
  assert.equal(banner(document).querySelector('button').disabled, false);
});

test('a manual roster with another signed-in account adds the account guidance', async (t) => {
  const { root, document } = mount(t);
  const host = quotaHost(document, {
    policy: 'manual',
    selectedId: 'a',
    accounts: [
      { id: 'a', authenticated: true },
      { id: 'b', authenticated: true },
    ],
  });
  await act(async () => {
    root.render(React.createElement(QuotaHarness, quotaProps()));
    await settle();
  });
  assert.deepEqual(host.rosterReads, ['anthropic-oauth'], 'the exhausted provider');
  assert.equal(banner(document).querySelector('.composer-quota-card-guide').textContent, `· ${guidanceText(true)}`);
});

test('a reopened banner reads the roster afresh; a failed read drops the earlier account guidance', async (t) => {
  const { root, document } = mount(t);
  const host = quotaHost(document, {
    policy: 'manual',
    selectedId: 'a',
    accounts: [
      { id: 'a', authenticated: true },
      { id: 'b', authenticated: true },
    ],
  });
  const render = (chatProvider, chatModel) =>
    act(async () => {
      root.render(React.createElement(QuotaHarness, quotaProps({ chatProvider, chatModel })));
      await settle();
    });
  await render('anthropic-oauth', 'claude-opus');
  assert.equal(banner(document).querySelector('.composer-quota-card-guide').textContent, `· ${guidanceText(true)}`);
  await render('openai-oauth', 'gpt-5.4');
  assert.equal(banner(document).querySelector('button').textContent, translate('Resume with changed model'));
  host.roster = null;
  await render('anthropic-oauth', 'claude-opus');
  assert.deepEqual(host.rosterReads, ['anthropic-oauth', 'anthropic-oauth'], 'read again on reopening');
  assert.equal(banner(document).querySelector('.composer-quota-card-guide').textContent, `· ${guidanceText()}`);
});

test('a roster that cannot be read keeps the provider guidance', async (t) => {
  const { root, document } = mount(t);
  const host = quotaHost(document);
  await act(async () => {
    root.render(React.createElement(QuotaHarness, quotaProps()));
    await settle();
  });
  assert.deepEqual(host.rosterReads, ['anthropic-oauth']);
  assert.equal(banner(document).querySelector('.composer-quota-card-guide').textContent, `· ${guidanceText()}`);
});

test('the resume button toggles the reservation and the banner stays; no island pill beside it', async (t) => {
  const { root, document } = mount(t);
  const host = quotaHost(document);
  const resetAt = Date.now() + 3_600_000;
  const waitingResume = {
    state: 'waiting',
    turnKey: 'turn:u2',
    provider: 'anthropic-oauth',
    model: 'claude-opus',
    resetAt,
  };
  const render = (snapshot) =>
    act(async () => {
      root.render(React.createElement(QuotaHarness, quotaProps({ snapshot, settledItems: quotaStop(resetAt) })));
      await settle();
    });
  const resume = () => banner(document).querySelector('button');

  // Off: pressing reserves; the banner stays.
  await render({ sessionId: 's1' });
  assert.equal(resume().dataset.reserved, undefined);
  await act(async () => {
    resume().click();
    await settle();
  });
  assert.deepEqual(host.schedules, ['s1']);
  assert.ok(banner(document), 'the banner stays');

  // Reserved (by the click or by the runtime on its own): the button spins,
  // the island shows no separate waiting pill, and pressing cancels.
  await render({ sessionId: 's1', quotaResume: waitingResume });
  assert.equal(resume().dataset.reserved, 'true');
  assert.equal(document.querySelector('.composer-island-seg-warning'), null, 'no pill beside the banner');
  await act(async () => {
    resume().click();
    await settle();
  });
  assert.deepEqual(host.cancels, ['s1']);
  assert.ok(banner(document), 'cancelling keeps the banner, off again once the snapshot drops the reservation');
  await render({ sessionId: 's1' });
  assert.equal(resume().dataset.reserved, undefined);
});

test('a reservation without a banner still shows the island pill, which offers only cancel', async (t) => {
  const { root, document } = mount(t);
  const host = quotaHost(document);
  const resetAt = Date.now() + 3_600_000;
  await act(async () => {
    root.render(
      React.createElement(
        QuotaHarness,
        quotaProps({
          snapshot: {
            sessionId: 's1',
            quotaResume: {
              state: 'waiting',
              turnKey: 'turn:u2',
              provider: 'anthropic-oauth',
              model: 'claude-opus',
              resetAt,
            },
          },
          settledItems: quotaStop(resetAt),
          pendingPromptCount: 1,
        })
      )
    );
    await settle();
  });
  assert.equal(banner(document), null, 'a queued prompt hides the banner');
  await act(async () => document.querySelector('.composer-island-seg-warning').click());
  const panelButtons = [...document.querySelectorAll('.composer-island-quota .composer-island-pfoot button')];
  assert.deepEqual(
    panelButtons.map((button) => button.textContent),
    [translate('Cancel resume')]
  );
  await act(async () => {
    panelButtons[0].click();
    await settle();
  });
  assert.deepEqual(host.cancels, ['s1']);
});

test('a new turn removes the banner', async (t) => {
  const { root, document } = mount(t);
  quotaHost(document);
  const render = (overrides) =>
    act(async () => {
      root.render(React.createElement(QuotaHarness, quotaProps(overrides)));
      await settle();
    });
  await render({});
  assert.ok(banner(document));
  await render({ snapshot: { sessionId: 's1', busy: true } });
  assert.equal(banner(document), null, 'running');
  await render({ snapshot: { sessionId: 's1', commandBusy: true } });
  assert.equal(banner(document), null, 'compacting');
  await render({ pendingPromptCount: 1 });
  assert.equal(banner(document), null, 'queued');
  await render({ settledItems: [...quotaStop(null), { kind: 'user', id: 'u3', text: 'next' }] });
  assert.equal(banner(document), null, 'a later turn');
});

test('an explicit whole carry refuses a chat the target model cannot hold; /inherit still compacts', async (t) => {
  const { document } = mount(t);
  const seen = [];
  document.defaultView.addEventListener(DESKTOP_TOAST_EVENT, (event) => seen.push(event.detail));
  document.defaultView.mixdogDesktop = {
    invokeCapability: async () => ({
      value: { known: true, fits: false, willCompact: true, used: 900, limit: 100, percent: 900 },
    }),
  };
  const carried = [];
  const inherit = async (...args) => {
    carried.push(args);
  };
  const route = { provider: 'openai-oauth', model: 'gpt-5.1' };
  assert.equal(await inheritSessionDirectly('s1', route, inherit, { compact: false }), false);
  assert.deepEqual(carried, []);
  assert.equal(seen.at(-1).tone, 'warn');
  assert.equal(
    seen.at(-1).text,
    translate('This chat is long, so it can only be forked to {{model}} as a summary.', { model: 'GPT-5.1' })
  );
  assert.equal(await inheritSessionDirectly('s1', route, inherit, { compact: true }), true);
  assert.equal(await inheritSessionDirectly('s1', route, inherit), true);
  assert.deepEqual(carried, [
    ['s1', route, { compact: true }],
    ['s1', route],
  ]);
});

test('a waiting resume shows the warning pill and expands into its panel', async (t) => {
  const { root, document } = mount(t);
  const calls = [];
  const resetAt = Date.now() + (2 * 60 + 15) * 60_000 - 1_000;
  await act(async () =>
    root.render(
      React.createElement(ComposerDock, {
        ...dockProps(),
        quotaResume: {
          model: 'Claude Opus',
          resetAt,
          onCancel: () => calls.push('cancel'),
        },
      })
    )
  );
  assert.equal(document.querySelector('.composer-island-quota'), null, 'collapsed until the pill is opened');
  const pill = document.querySelector('.composer-island-seg.composer-island-seg-warning');
  assert.ok(pill.querySelector('svg'), 'clock glyph');
  assert.match(pill.textContent, /Claude Opus/);
  assert.match(pill.textContent, new RegExp(quotaResetLabel(resetAt)));
  assert.match(pill.querySelector('.composer-island-seg-sub').textContent, /2h 15m/);

  await act(async () => pill.click());
  const panel = document.querySelector('.composer-island-quota');
  assert.ok(panel, 'D-2 panel');
  assert.match(
    panel.querySelector('.composer-island-ptitle').textContent,
    new RegExp(
      translate('Resumes automatically at {{time}} in {{model}}', {
        time: quotaResetLabel(resetAt),
        model: 'Claude Opus',
      })
    )
  );
  const buttons = [...panel.querySelectorAll('.composer-island-pfoot button')];
  assert.deepEqual(
    buttons.map((button) => button.textContent),
    [translate('Cancel resume')]
  );
  await act(async () => buttons[0].click());
  assert.deepEqual(calls, ['cancel']);

  await act(async () => root.render(React.createElement(ComposerDock, { ...dockProps(), quotaResume: null })));
  assert.equal(document.querySelector('.composer-island-seg-warning'), null, 'cancelled: pill gone');
});
