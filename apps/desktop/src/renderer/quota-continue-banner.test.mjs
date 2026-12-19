import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import {
  ComposerDock,
  QuotaHarness,
  banner,
  dockOrder,
  dockProps,
  guidanceText,
  mount,
  observers,
  quotaBanner,
  quotaHost,
  quotaProps,
  quotaResetLabel,
  quotaStop,
  settle,
  translate,
} from './quota-continue-fixtures.mjs';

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
