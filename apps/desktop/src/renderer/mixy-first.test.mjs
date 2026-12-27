import assert from 'node:assert/strict';
import test, { after, mock } from 'node:test';
import React, { act } from 'react';
import { installTestDom, toolModulesSource } from './test-support/test-dom.mjs';
import { waitFor as waitUntil } from './test-support/wait-for.mjs';

const { restore: restoreBootstrapDom } = installTestDom(null);
after(restoreBootstrapDom);
const { AgentActivityPane } = await import('./AgentActivityPane.tsx');
const { resetMixyStatus } = await import('./mixy-identity.ts');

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

/** The dialog never opens by itself: open it from the empty-state button. */
async function openFromEmptyState(document) {
  await act(async () => document.querySelector('.mixy-empty button').click());
  return waitFor(() => dialog(document));
}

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
