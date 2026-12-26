import assert from 'node:assert/strict';
import test, { after, mock } from 'node:test';
import React, { act } from 'react';
import { installTestDom, toolModulesSource } from './test-support/test-dom.mjs';
import { waitFor as waitUntil } from './test-support/wait-for.mjs';

const { restore: restoreBootstrapDom } = installTestDom(null);
after(restoreBootstrapDom);
const { AgentActivityPane } = await import('./AgentActivityPane.tsx');
const { publishMixyStatus, readMixyStatus, resetMixyStatus } = await import('./mixy-identity.ts');

const AGENTS = [{ id: 'maintainer', label: 'Maintainer', locked: true }];
const MODELS = [{ provider: 'openai', model: 'test-model', display: 'Test model', effortOptions: [] }];
const DEFAULT_MIXY_BODY = '- Default Mixy rule.';

async function settle() {
  await act(async () => {
    // setImmediate, not setTimeout: this must also flush while timers are faked.
    for (let index = 0; index < 8; index += 1) await new Promise((resolve) => setImmediate(resolve));
  });
}

/** Fake timers installed BEFORE the pane renders, so any delayed auto-open the
 *  product schedules lands on this clock. `advance` moves it inside act();
 *  `release` restores real timers before a step that waits on them. */
function fakeTimers(t) {
  mock.timers.enable({ apis: ['setTimeout', 'setInterval'] });
  t.after(() => mock.timers.reset());
  return {
    advance: (ms) =>
      act(async () => {
        mock.timers.tick(ms);
      }),
    release: () => mock.timers.reset(),
  };
}

const PAST_ANY_AUTO_OPEN_MS = 5_000;

/** The dialog is lazy: its first import takes longer than a few ticks. */
async function waitFor(find) {
  await waitUntil(find);
  return find();
}

function mount(t, { created, name = '', failedStatusReads = 0, failBodyRead = false }) {
  resetMixyStatus();
  const { dom, root } = installTestDom(t, {
    jsdom: { url: 'http://localhost/' },
    expose: [
      'HTMLElement',
      'HTMLInputElement',
      'HTMLTextAreaElement',
      'Element',
      'Node',
      'Event',
      'KeyboardEvent',
      'MouseEvent',
      'navigator',
    ],
    rootId: 'root',
  });
  dom.window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
  const calls = [];
  let mixyCreated = created;
  let lead = { name, avatar: null };
  let statusFailures = failedStatusReads;
  const status = () => ({ value: { created: mixyCreated, ...lead } });
  // The agent pool and the agent, workflow, web-search and provider-setup reference sets are pushed sections: a
  // mutation's refresh waits for each one the core has not published.
  const core = toolModulesSource();
  core.publishSection('agentPool', []);
  core.publishSection('agents', AGENTS);
  core.publishSection('workflows', []);
  core.publishSection('webSearch', {});
  core.publishSection('providerSetup', null);
  dom.window.mixdogDesktop = {
    sections: core.sections,
    listProviderModels: async () => MODELS,
    listProjects: async () => [{ path: 'C:/work' }, { path: 'C:/docs' }],
    invokeCapability: async ({ capability, args }) => {
      calls.push([capability, ...(args ?? [])]);
      if (capability === 'getLeadStatus' && statusFailures > 0) {
        statusFailures -= 1;
        throw new Error('Service control session is unavailable.');
      }
      if (capability === 'getLeadStatus') return status();
      if (capability === 'getLeadAgentBody') {
        if (failBodyRead) throw new Error('rules unreadable');
        return { value: DEFAULT_MIXY_BODY };
      }
      if (capability === 'saveLeadIdentity') {
        lead = { name: args[0].name ?? lead.name, avatar: args[0].avatar ?? lead.avatar };
        return status();
      }
      if (capability === 'setLeadCreated') {
        mixyCreated = args[0];
        return status();
      }
      if (capability === 'listAgents') return { value: AGENTS };
      return { value: null };
    },
    setModelRoute: async (route) => {
      calls.push(['setModelRoute', route]);
    },
    openAgentHome: async (agentId) => {
      calls.push(['openAgentHome', agentId]);
      return { sessionId: `sess_home_${agentId}` };
    },
    submitToSession: async (sessionId, prompt, options) => {
      calls.push(['submit', sessionId, prompt, options]);
      return true;
    },
  };
  const opened = [];
  const render = async () => {
    await act(async () =>
      root.render(
        React.createElement(AgentActivityPane, {
          active: true,
          sessions: [],
          // The page focus a caller once handed over (a coding session in use,
          // no home tab): showing the pane must never act on it.
          agentsPageFocus: {
            focused: { kind: 'session', id: 'work-1' },
            focusedTabCount: 1,
            openSessionIds: ['work-1'],
          },
          readComposerModel: () => ({ provider: 'openai', model: 'test-model' }),
          onOpenSession: (id, title) => opened.push([id, title]),
        })
      )
    );
    await settle();
  };
  const document = dom.window.document;
  const type = async (input, value) => {
    const proto =
      input instanceof dom.window.HTMLTextAreaElement ? dom.window.HTMLTextAreaElement : dom.window.HTMLInputElement;
    Object.getOwnPropertyDescriptor(proto.prototype, 'value').set.call(input, value);
    await act(async () => input.dispatchEvent(new dom.window.Event('input', { bubbles: true })));
  };
  const submit = async () => {
    await act(async () =>
      dialog(document).dispatchEvent(new dom.window.Event('submit', { bubbles: true, cancelable: true }))
    );
    await settle();
  };
  return { document, calls, opened, render, type, submit };
}

const dialog = (document) => document.querySelector('.mx-dialog-card');
const plus = (document) =>
  document.querySelector(
    '.agent-group-toolbar button[aria-label="Create representative bot"], .agent-group-toolbar button[aria-label="New bot or group room"]'
  );
const menuLabels = (document) =>
  [...document.querySelectorAll('[role="menuitem"]')].map((item) => item.textContent.trim());

/** The dialog never opens by itself: open it from the empty-state button. */
async function openFromEmptyState(document) {
  await act(async () => document.querySelector('.mixy-empty button').click());
  return waitFor(() => dialog(document));
}

test('no Mixy: the pane is empty, the dialog does not auto-open, and on request it opens with "Mixy" and its pup prefilled, both editable', async (t) => {
  const { document, calls, render } = mount(t, { created: false });
  const clock = fakeTimers(t);
  await render();
  assert.equal(document.querySelector('[data-agent-contact="lead"]'), null, 'no Mixy row');
  assert.match(document.querySelector('.mixy-empty').textContent, /No bots\./);
  await clock.advance(PAST_ANY_AUTO_OPEN_MS);
  await settle();
  assert.equal(dialog(document), null, 'the dialog does not open on its own');
  clock.release();
  const shown = await openFromEmptyState(document);
  assert.ok(shown, 'the dialog opened on request');
  assert.equal(shown.querySelector('h2').textContent, 'Create representative bot');
  const name = shown.querySelector('input[name="agent-name"]');
  assert.equal(name.value, 'Mixy');
  assert.equal(name.disabled, false, 'the name is editable');
  assert.ok(shown.querySelector('[role="radiogroup"][aria-label="Avatar"]'), 'the face is editable');
  assert.equal(shown.querySelector('.agent-create-preview').dataset.look, 'mixy-none-calm', "Mixy's own look");
  assert.ok(shown.querySelector('.mixy-create-face .agent-contact-badge'), 'the face carries the star');
  assert.doesNotMatch(shown.textContent, /fixed/);
  assert.equal(shown.querySelector('input[name="agent-description"]').value, 'Primary assistant');
  await settle();
  const body = shown.querySelector('textarea[aria-label="How it works"]');
  assert.equal(body.value, DEFAULT_MIXY_BODY, 'prefilled with effective MIXY.md rules');
  assert.equal(body.placeholder, 'Write how the representative bot works.');
  assert.equal(
    calls.some(([call]) => call === 'openAgentHome'),
    false,
    'nothing opens (or creates) its thread before it exists'
  );
});

test('Mixy made by another client while the dialog is open: what was typed stays, and the dialog says so', async (t) => {
  const { document, render, type } = mount(t, { created: false });
  await render();
  await settle();
  const shown = await openFromEmptyState(document);
  assert.equal(shown.querySelector('.changed-elsewhere'), null);
  await type(shown.querySelector('input[name="agent-name"]'), 'Typed');
  await act(async () => publishMixyStatus({ created: true, name: 'Theirs' }));
  await settle();
  assert.equal(dialog(document)?.querySelector('input[name="agent-name"]').value, 'Typed');
  assert.equal(dialog(document).querySelector('.changed-elsewhere')?.textContent, 'Changed elsewhere');
});

test('a failed status read is no answer: a profile without Mixy never shows it, and the read is retried', async (t) => {
  // Issue #243: a read that failed once (the service busy at startup) counted
  // as created for the whole run: Mixy's row (and the desktop pet) appeared
  // for a user who never made it, until a restart showed the create button.
  const { document, calls, render } = mount(t, { created: false, failedStatusReads: 2 });
  const clock = fakeTimers(t);
  await render();
  const reads = () => calls.filter(([call]) => call === 'getLeadStatus').length;
  // While unknown no Mixy row is offered: a click there created her chat.
  const clickMixy = async () => {
    const row = document.querySelector(
      '[data-agent-contact="lead"] button, [data-agent-contact="lead"] [role="button"]'
    );
    if (row) await act(async () => row.click());
    await settle();
  };
  assert.equal(reads(), 1);
  assert.equal(document.querySelector('.mixy-empty'), null, 'nothing decided yet');
  assert.equal(document.querySelector('[data-agent-contact="lead"]'), null, 'no Mixy row while unknown');
  await clickMixy();
  await clock.advance(2_000);
  await settle();
  assert.equal(reads(), 2, 'read again after the first failure');
  assert.equal(document.querySelector('.mixy-empty'), null);
  await clickMixy();
  assert.equal(
    calls.some(([call]) => call === 'openAgentHome'),
    false,
    'no thread is opened or created while the answer is unknown'
  );
  await clock.advance(5_000);
  await settle();
  assert.equal(reads(), 3, 'read again, later, after the second');
  assert.equal(document.querySelector('[data-agent-contact="lead"]'), null, 'no Mixy row');
  assert.match(document.querySelector('.mixy-empty').textContent, /No bots\./);
  await clock.advance(60_000);
  await settle();
  assert.equal(reads(), 3, 'an answer ends the retries');
});

test('a reset retires a read in flight: its late answer or failure changes nothing and schedules no retry', async (t) => {
  resetMixyStatus();
  const clock = fakeTimers(t);
  const pending = [];
  const old = {
    invokeCapability: () =>
      new Promise((resolve, reject) => {
        pending.push({ resolve, reject });
      }),
  };
  readMixyStatus(old);
  assert.equal(pending.length, 1);
  resetMixyStatus();
  pending[0].reject(new Error('host gone'));
  await settle();
  await clock.advance(2_000);
  await settle();
  assert.equal(pending.length, 1, 'the old read failed after the reset: no retry on the old API');
  // A read begun after the reset is its own; the old one cannot end it.
  const fresh = { invokeCapability: async () => ({ value: { created: false } }) };
  readMixyStatus(old);
  assert.equal(pending.length, 2);
  readMixyStatus(fresh);
  assert.equal(pending.length, 2, 'one read at a time');
  resetMixyStatus();
  pending[1].resolve({ value: { created: true } });
  await settle();
  readMixyStatus(fresh);
  await settle();
  const seen = [];
  const { useMixyStatus } = await import('./mixy-identity.ts');
  const { root } = installTestDom(t, { rootId: 'root' });
  function Probe() {
    seen.push(useMixyStatus(undefined, false).created);
    return null;
  }
  await act(async () => root.render(React.createElement(Probe)));
  assert.equal(seen.at(-1), false, 'the late answer of the retired read was ignored');
});

test('the dialog does not auto-open behind another dialog, nor after it closes', async (t) => {
  const { document, render } = mount(t, { created: false });
  const clock = fakeTimers(t);
  const onboarding = document.createElement('section');
  onboarding.setAttribute('role', 'dialog');
  onboarding.setAttribute('aria-modal', 'true');
  document.body.append(onboarding);
  await render();
  await clock.advance(PAST_ANY_AUTO_OPEN_MS);
  await settle();
  assert.equal(dialog(document), null);
  onboarding.remove();
  await clock.advance(PAST_ANY_AUTO_OPEN_MS);
  await settle();
  assert.equal(dialog(document), null, 'closing the other dialog does not open it');
});

test('the open dialog is published for the starter guide, and closing it clears that', async (t) => {
  const { mixyDialogOpen } = await import('./mixy-identity.ts');
  const { document, render } = mount(t, { created: false });
  await render();
  assert.equal(mixyDialogOpen(), false);
  assert.ok(await openFromEmptyState(document));
  assert.equal(mixyDialogOpen(), true);
  await act(async () => dialog(document).querySelector('button[aria-label="Close"]').click());
  await settle();
  assert.equal(mixyDialogOpen(), false);
});

test('with two panes holding the dialog open, closing one still reports it open', async (t) => {
  const { mixyDialogOpen } = await import('./mixy-identity.ts');
  const { useMixyFirstPane } = await import('./mixy-first.tsx');
  resetMixyStatus();
  const { root } = installTestDom(t, { rootId: 'root' });
  const panes = {};
  function Pane({ id }) {
    panes[id] = useMixyFirstPane(false);
    return null;
  }
  await act(async () =>
    root.render(
      React.createElement(React.Fragment, null, [
        React.createElement(Pane, { key: 'a', id: 'a' }),
        React.createElement(Pane, { key: 'b', id: 'b' }),
      ])
    )
  );
  await act(async () => panes.a.openMixyDialog());
  await act(async () => panes.b.openMixyDialog());
  assert.equal(mixyDialogOpen(), true);
  await act(async () => panes.a.closeMixyDialog());
  assert.equal(panes.b.creatingMixy, true);
  assert.equal(mixyDialogOpen(), true, 'pane B still has it open');
  await act(async () => panes.b.closeMixyDialog());
  assert.equal(mixyDialogOpen(), false);
});

test('closing leaves one 대표 에이전트 action; it and "+" both reopen the dialog', async (t) => {
  const { document, render } = mount(t, { created: false });
  await render();
  assert.ok(await openFromEmptyState(document));
  await act(async () => dialog(document).querySelector('button[aria-label="Close"]').click());
  await settle();
  assert.equal(dialog(document), null);
  const actions = document.querySelectorAll('.mixy-empty button');
  assert.equal(actions.length, 1);
  assert.equal(actions[0].textContent, 'Create representative bot');
  await act(async () => actions[0].click());
  await settle();
  assert.equal(dialog(document).querySelector('h2').textContent, 'Create representative bot');
  await act(async () => dialog(document).querySelector('button[aria-label="Close"]').click());
  await settle();
  // "+" opens the same mode directly: no 새 에이전트 / 새 대화방 menu.
  assert.equal(plus(document).getAttribute('aria-label'), 'Create representative bot');
  await act(async () => plus(document).click());
  await settle();
  assert.deepEqual(menuLabels(document), []);
  assert.equal(dialog(document).querySelector('h2').textContent, 'Create representative bot');
});

async function createRenamedRepresentative(t) {
  const mounted = mount(t, { created: false });
  const { document, render, type, submit } = mounted;
  await render();
  assert.ok(await openFromEmptyState(document));
  await type(dialog(document).querySelector('input[name="agent-name"]'), 'Navi');
  await act(async () => dialog(document).querySelector('[data-color="#5b9bff"]').click());
  await type(dialog(document).querySelector('textarea[aria-label="Personality"]'), '존댓말로 짧게');
  await type(dialog(document).querySelector('textarea[aria-label="How it works"]'), '# Navi\n\nHelp first.');
  await submit();
  return mounted;
}

test('creating a renamed representative saves its name and face', async (t) => {
  const { calls } = await createRenamedRepresentative(t);
  const saves = calls
    .filter(([call]) =>
      [
        'saveLeadIdentity',
        'saveLeadPersona',
        'saveLeadAgentBody',
        'setModelRoute',
        'setAgentRoute',
        'setLeadCreated',
      ].includes(call)
    )
    .map((call) => call.slice(0, 3));
  assert.deepEqual(saves, [
    [
      'saveLeadIdentity',
      {
        name: 'Navi',
        // A colour picked on Mixy's own look stays on it.
        avatar: { kind: 'mascot', species: 'mixy', accessory: 'none', expression: 'calm', color: '#5b9bff' },
      },
    ],
    ['saveLeadPersona', '존댓말로 짧게'],
    ['saveLeadAgentBody', '# Navi\n\nHelp first.'],
    // Mixy's own model: the Lead's Main route is never set.
    ['setAgentRoute', 'lead', { provider: 'openai', model: 'test-model' }],
    ['setLeadCreated', true, 'Primary assistant'],
  ]);
  assert.equal(
    calls.some(([call]) => call === 'saveAgentDefinition'),
    false,
    'the representative is not a custom agent'
  );
});

test('creating the representative without editing AGENT.md skips saveLeadAgentBody; clearing it restores default', async (t) => {
  const untouched = mount(t, { created: false });
  await untouched.render();
  assert.ok(await openFromEmptyState(untouched.document));
  await settle();
  await untouched.submit();
  assert.equal(
    untouched.calls.some(([call]) => call === 'saveLeadAgentBody'),
    false,
    'unchanged prefilled default is not rewritten'
  );

  const cleared = mount(t, { created: false });
  await cleared.render();
  assert.ok(await openFromEmptyState(cleared.document));
  await settle();
  await cleared.type(dialog(cleared.document).querySelector('textarea[aria-label="How it works"]'), '   ');
  await cleared.submit();
  assert.deepEqual(
    cleared.calls.filter(([call]) => call === 'saveLeadAgentBody'),
    [['saveLeadAgentBody', '']]
  );
});

test('if loading Mixy rules fails, AGENT.md is locked so creating does not overwrite default rules', async (t) => {
  const { document, calls, render, submit } = mount(t, { created: false, failBodyRead: true });
  await render();
  const shown = await openFromEmptyState(document);
  await settle();
  const body = shown.querySelector('textarea[aria-label="How it works"]');
  assert.equal(body.disabled, true);
  assert.equal(body.value, '');
  assert.match(shown.textContent, /Something went wrong\./);
  await submit();
  assert.equal(
    calls.some(([call]) => call === 'saveLeadAgentBody'),
    false
  );
  assert.equal(
    calls.some(([call]) => call === 'setLeadCreated'),
    true
  );
});

test('a created representative greets once with the welcome guide', async (t) => {
  const { document, calls, opened } = await createRenamedRepresentative(t);
  const greetings = calls.filter(([call]) => call === 'submit');
  assert.equal(greetings.length, 1);
  const [, sessionId, kickoff, options] = greetings[0];
  assert.equal(sessionId, 'sess_home_lead');
  assert.deepEqual(options, { kickoff: true });
  assert.match(kickoff, /^\[mixdog-runtime\] The user just created you as their primary agent named "Navi"/);
  assert.match(kickoff, /Mixdog에 오신 걸 환영합니다/);
  assert.match(kickoff, /하나씩 안내하겠습니다/);
  assert.match(kickoff, /setup-guide skill/);
  assert.match(kickoff, /필수 기능인데 설치할까요\?/);
  // The facts block: what is already set up, so the guide skips it.
  assert.match(kickoff, /Setup state \(facts from the app\):\n- Model provider: not connected\n- Projects added: 2\n/);
  assert.match(kickoff, /- Other agents: 0/);
  assert.doesNotMatch(kickoff, /mixdog:suggestions/);
  assert.ok(
    opened.some(([id, title]) => id === 'sess_home_lead' && title === 'Navi'),
    'the thread opens as Navi'
  );
  assert.equal(dialog(document), null);
});

test('after creation the list shows the chosen name and face, and reopening does not greet again', async (t) => {
  const { document, calls, render } = await createRenamedRepresentative(t);
  const row = await waitFor(() => document.querySelector('[data-agent-contact="lead"]'));
  assert.equal(row.querySelector('.agent-chat-title').textContent, 'Navi');
  assert.ok(row.querySelector('.agent-contact-badge'));
  // Reopening the pane does not greet again.
  await render();
  await render();
  assert.equal(calls.filter(([call]) => call === 'submit').length, 1);
  assert.equal(plus(document).getAttribute('aria-label'), 'New bot or group room');
  await act(async () => plus(document).click());
  await settle();
  assert.deepEqual(menuLabels(document), ['New bot', 'New group room']);
});

test('a profile with a renamed representative never sees the empty state and lists it by its name', async (t) => {
  const { document, render } = mount(t, { created: true, name: 'Momo' });
  await render();
  assert.equal(document.querySelector('.mixy-empty'), null);
  assert.equal(dialog(document), null);
  const row = await waitFor(() => document.querySelector('[data-agent-contact="lead"] .agent-chat-title'));
  assert.equal(row.textContent, 'Momo');
  await act(async () => plus(document).click());
  await settle();
  assert.deepEqual(menuLabels(document), ['New bot', 'New group room']);
});

test('showing the Bots page opens no tab: with Mixy created, only a row click opens its thread', async (t) => {
  // User: going from Sessions to Bots jumped the main area to a bot chat.
  const { document, calls, opened, render } = mount(t, { created: true, name: 'Momo' });
  const clock = fakeTimers(t);
  await render();
  await render();
  await clock.advance(PAST_ANY_AUTO_OPEN_MS);
  await settle();
  assert.deepEqual(opened, [], 'no tab opened or activated by showing the page');
  assert.equal(
    calls.some(([call]) => call === 'openAgentHome'),
    false
  );
  clock.release();
  const row = await waitFor(() => document.querySelector('[data-agent-contact="lead"]'));
  await act(async () => row.querySelector('button, [role="button"]').click());
  await settle();
  assert.deepEqual(opened, [['sess_home_lead', 'Momo']], 'a row click opens it');
});
