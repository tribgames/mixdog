import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import {
  ComposerDock,
  QuotaHarness,
  banner,
  dockOrder,
  dockProps,
  mount,
  quotaBanner,
  quotaHost,
  quotaProps,
  quotaStop,
  settle,
  translate,
} from './quota-continue-fixtures.mjs';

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
