import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import {
  ComposerDock,
  DESKTOP_TOAST_EVENT,
  QuotaHarness,
  banner,
  conversation,
  dockProps,
  guidanceText,
  inheritSessionDirectly,
  mount,
  quotaHost,
  quotaProps,
  quotaReservation,
  quotaStop,
  settle,
  transcriptTurnKeys,
  translate,
  useConversationIsland,
} from './quota-continue-fixtures.mjs';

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
