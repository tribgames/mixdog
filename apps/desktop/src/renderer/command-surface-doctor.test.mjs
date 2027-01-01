import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';
import { CommandSurface } from './CommandSurface.tsx';
import { OPEN_MODEL_PICKER_EVENT } from './model-picker-event.ts';

globalThis.IS_REACT_ACT_ENVIRONMENT = true;

const checks = [{ id: 'git', label: 'git', level: 'ok' }];
const issue = (id, fix, more = {}) => ({ id, fix, text: `core text of ${id}`, args: {}, ...more });
const MCP = issue('mcp', 'repair', { args: { names: 'jira, notes' } });
const MEMORY = issue('memory', 'repair');
const PHONE = issue('phone', 'repair');
const MODEL = issue('model', 'model');
const STORAGE = issue('storage', 'storage');

/** A card over a core whose answers the test gives: `calls` in the order they came, each with its `answer`. */
function setUp(context) {
  const { dom } = installTestDom(null, {
    html: '<!doctype html><html><body><button id="opener"></button><main></main></body></html>',
    jsdom: { url: 'https://mixdog.test/' },
    expose: ['HTMLElement', 'Node', 'history', 'Event', 'CustomEvent'],
    actEnvironment: false,
  });
  const root = createRoot(document.querySelector('main'));
  context.after(async () => {
    await act(async () => root.unmount());
    dom.window.close();
  });
  const calls = [];
  const api = {
    invokeCapability: ({ capability, args, sessionId }) =>
      new Promise((resolve, reject) => {
        calls.push({
          name: capability,
          args,
          sessionId,
          answer: (value) => act(async () => resolve({ value })),
          fail: (reason) => act(async () => reject(reason)),
        });
      }),
  };
  const pages = [];
  const card = {
    calls,
    pages,
    dom,
    async open(sessionId = 's1') {
      const props = { surface: 'doctor', api, sessionId, onOpenSettings: (page) => pages.push(page) };
      await act(async () => root.render(React.createElement(CommandSurface, { ...props, onClose: card.close })));
    },
    close: () => root.render(null),
    title: () => document.querySelector('.mx-dialog-card h2')?.textContent,
    rows: () =>
      [...document.querySelectorAll('.mx-dialog-card .mx-row')].map((row) =>
        [...row.querySelectorAll('label, .mixdog-settings__row-desc, button')]
          .map((part) => part.textContent)
          .join(' | ')
      ),
    button: (label) => [...document.querySelectorAll('button')].find((button) => button.textContent === label),
    press: (label) => act(async () => card.button(label).click()),
    said: () => document.querySelector('.mx-dialog-card [role="status"].sr-only').textContent,
    sign: () => ['done', 'warn'].find((kind) => document.querySelector(`.mx-dialog-icon .doctor-sign.is-${kind}`)),
  };
  return card;
}

test('the checks run once a press, and the rows stay until the new ones are there', async (context) => {
  const card = setUp(context);
  await card.open();
  assert.deepEqual([card.calls[0].name, card.calls[0].sessionId], ['runDoctor', 's1']);
  await card.calls[0].answer({ checks, issues: [STORAGE] });
  assert.equal(card.title(), '1 thing to fix');
  assert.deepEqual(card.rows(), ['Low storage space | Clean up']);
  assert.equal(card.button('Fix all'), undefined);

  card.button('Diagnose again').focus();
  await card.press('Diagnose again');
  assert.ok(document.querySelector('.mx-dialog-card').contains(document.activeElement), 'the focus stays in the card');
  assert.deepEqual(card.rows(), ['Low storage space | Clean up']);
  await card.calls[1].answer({ checks, issues: [] });
  assert.equal(card.title(), 'Everything looks healthy');
  assert.deepEqual(card.rows(), []);
  assert.equal(card.calls.length, 2);
});

test('all is well only while the last checks say so', async (context) => {
  const card = setUp(context);
  await card.open();
  await card.calls[0].answer({ checks, issues: [] });
  assert.deepEqual([card.title(), card.sign()], ['Everything looks healthy', 'done']);
  await card.press('Diagnose again');
  await card.calls[1].fail(new Error('socket hang up'));
  assert.deepEqual([card.title(), card.sign(), card.said()], ['Doctor', undefined, '']);

  await card.press('Diagnose again');
  await card.calls[2].answer({ checks, issues: [PHONE] });
  await card.press('Fix all');
  await card.calls[3].answer({ ok: true });
  assert.deepEqual([card.title(), card.sign(), card.said()], ['Doctor', undefined, 'Phone connected']);
  await card.calls[4].answer({ checks, issues: [] });
  assert.deepEqual([card.title(), card.sign()], ['Everything looks healthy', 'done']);
});

test('a problem whose fix only a newer core knows is shown and counted, without a button', async (context) => {
  const card = setUp(context);
  await card.open();
  await card.calls[0].answer({ checks, issues: [issue('printer', 'reboot')] });
  assert.equal(card.title(), '1 thing to fix');
  assert.deepEqual(card.rows(), ['core text of printer']);
});

test('the cards of two sessions know nothing of each other', async (context) => {
  const card = setUp(context);
  await card.open('a');
  await card.calls[0].answer({ checks, issues: [MCP, MODEL] });
  await card.press('Fix all');
  await card.open('b');
  assert.deepEqual(card.rows(), []);
  assert.deepEqual([card.calls[2].name, card.calls[2].sessionId], ['runDoctor', 'b']);
  await card.calls[2].answer({ checks, issues: [] });
  assert.equal(card.title(), 'Everything looks healthy');

  await card.open('a');
  assert.deepEqual(card.rows(), ['MCP disconnected | Jira, notes', 'No model chosen | Choose']);
  await card.calls[1].answer({ ok: true });
  assert.deepEqual([card.calls[3].name, card.calls[3].sessionId], ['runDoctor', 'a']);
  assert.deepEqual(card.rows(), ['MCP connected | Jira, notes', 'No model chosen | Choose']);
});

test('a second press starts neither a repair nor a sign-in again', async (context) => {
  const card = setUp(context);
  const twice = (label) =>
    act(async () => {
      const button = card.button(label);
      button.click();
      await null;
      button.click();
    });
  await card.open();
  const SIGN_IN = issue('mcpSignIn:notes', 'signIn', { target: 'notes' });
  await card.calls[0].answer({ checks, issues: [MCP, PHONE, SIGN_IN] });
  await twice('Fix all');
  for (const at of [1, 2]) await card.calls[at].answer({ ok: false, text: 'Nothing to repair', args: {} });
  await card.calls[3].answer({ checks, issues: [MCP, PHONE, SIGN_IN] });
  assert.deepEqual(
    card.calls.map(({ name, args }) => [name, ...args]),
    [['runDoctor'], ['repairDoctor', 'mcp'], ['repairDoctor', 'phone'], ['runDoctor']]
  );

  await twice('Sign in');
  assert.equal(card.button('Sign in').disabled, true);
  assert.equal(card.calls.length, 5);
  await card.calls[4].fail(new Error('refused'));
  assert.equal(card.button('Sign in').disabled, false);
});

test('Fix all repairs its rows one after another in place, then the checks run once', async (context) => {
  const card = setUp(context);
  await card.open();
  await card.calls[0].answer({ checks, issues: [MCP, MODEL, MEMORY, PHONE] });
  assert.deepEqual(card.rows(), [
    'MCP disconnected | Jira, notes',
    'No model chosen | Choose',
    'Memory organizing stopped',
    'Phone disconnected',
  ]);

  await card.press('Fix all');
  assert.deepEqual(
    card.calls.slice(1).map((call) => [call.name, call.args, call.sessionId]),
    [['repairDoctor', ['mcp'], 's1']]
  );
  assert.equal(card.button('Fix all').disabled, true);
  await card.calls[1].answer({ ok: true });
  assert.equal(card.said(), 'MCP connected');
  assert.equal(card.title(), '3 things to fix');
  assert.deepEqual(card.calls[2].args, ['memory']);
  await card.calls[2].answer({ ok: false, text: 'Memory was not organized', args: {} });
  assert.equal(card.said(), 'Memory organizing stopped: Memory was not organized');
  await card.calls[3].answer({ ok: true });

  const after = [
    'MCP connected | Jira, notes',
    'No model chosen | Choose',
    'Memory organizing stopped | Memory was not organized | Retry',
    'Phone connected',
  ];
  assert.deepEqual(card.rows(), after);
  assert.equal(card.calls[4].name, 'runDoctor');
  await card.calls[4].answer({ checks, issues: [MODEL, MEMORY] });
  assert.deepEqual(card.rows(), after, 'the checks that follow move nothing');
  assert.equal(card.said(), 'Phone connected. 2 things to fix');
  assert.equal(card.calls.length, 5);

  await card.press('Retry');
  assert.deepEqual([card.calls[5].name, card.calls[5].args], ['repairDoctor', ['memory']]);
  await card.calls[5].answer({ ok: true });
  await card.calls[6].answer({ checks, issues: [MODEL] });
  assert.equal(card.title(), '1 thing to fix');
});

test('a repair the checks do not confirm, or whose call fails, can be tried again', async (context) => {
  const card = setUp(context);
  await card.open();
  await card.calls[0].answer({ checks, issues: [MCP, PHONE] });
  await card.press('Fix all');
  await card.calls[1].fail(new Error('socket hang up'));
  await card.calls[2].answer({ ok: true });
  await card.calls[3].answer({ checks, issues: [MCP, PHONE] });
  assert.match(card.rows()[0], /^MCP disconnected \| (?!Jira).+ \| Retry$/, 'the reason in place of the names');
  assert.equal(card.rows()[1], 'Phone disconnected | Retry');
});

test('closing the card stops no repair, and the next one shows where they are', async (context) => {
  const card = setUp(context);
  await card.open();
  await card.calls[0].answer({ checks, issues: [MCP, MEMORY] });
  await card.press('Fix all');
  await act(async () => card.close());
  assert.equal(document.querySelector('.mx-dialog-card'), null);
  await card.calls[1].answer({ ok: true });
  assert.deepEqual(card.calls[2].args, ['memory']);

  await card.open();
  assert.deepEqual(card.rows(), ['MCP connected | Jira, notes', 'Memory organizing stopped']);
  assert.equal(card.calls.length, 3, 'nothing is asked while the repairs go on');
  await act(async () => card.close());
  await card.calls[2].answer({ ok: true });
  await card.calls[3].answer({ checks, issues: [] });

  await card.open();
  assert.deepEqual(card.rows(), ['MCP connected | Jira, notes', 'Memory organized']);
  await card.calls[4].answer({ checks, issues: [] });
  await act(async () => card.close());
  await card.open();
  await card.calls[5].answer({ checks, issues: [] });
  assert.deepEqual(card.rows(), [], 'what was shown is not shown again');
});

test('a repair the core goes on with keeps its spinner, card or none, until the checks show its end', async (context) => {
  context.mock.timers.enable({ apis: ['setTimeout'] });
  const pass = () => act(async () => context.mock.timers.tick(1500));
  const busy = () => document.querySelectorAll('.mx-dialog-card .mx-row .progress-spinner').length;
  const GIT = issue('git', 'repair');
  const VOICE = issue('voice', 'repair', { pending: true });
  const card = setUp(context);
  await card.open();
  await card.calls[0].answer({ checks, issues: [GIT, VOICE] });
  assert.equal(busy(), 1, 'what goes on already starts with the spinner');

  await card.press('Fix all');
  assert.deepEqual(card.calls[1].args, ['git']);
  await card.calls[1].answer({ ok: true, pending: true });
  await card.calls[2].answer({ checks, issues: [{ ...GIT, pending: true }, VOICE] });
  assert.equal(busy(), 2);
  await pass();
  assert.equal(card.button('Diagnose again').disabled, false, 'a recheck does not show');
  await card.calls[3].answer({ checks, issues: [{ ...GIT, pending: true }, issue('voice', 'repair')] });
  assert.deepEqual(card.rows(), ['Git not installed', 'Voice transcription not installed | Retry']);

  await act(async () => card.close());
  await pass();
  await card.calls[4].fail(new Error('socket hang up'));
  await pass();
  await card.calls[5].answer({ checks, issues: [] });
  await pass();
  assert.equal(card.calls.length, 6, 'nothing is asked once the repair has ended');
  await card.open();
  assert.deepEqual(card.rows(), ['Git installed', 'Voice transcription installed']);

  await card.calls[6].answer({ checks, issues: [VOICE] });
  await act(async () => card.close());
  await pass();
  assert.equal(card.calls.length, 7, 'a repair from elsewhere is followed by an open card only');
});

test('the rows of the user lead to the sign-in, the model picker and the storage page', async (context) => {
  const card = setUp(context);
  await card.open();
  await card.calls[0].answer({
    checks,
    issues: [
      issue('signIn:anthropic-oauth', 'signIn', { args: { provider: 'Anthropic OAuth' }, target: 'anthropic-oauth' }),
      issue('mcpSignIn:dropbox', 'signIn', { args: { name: 'dropbox' }, target: 'dropbox' }),
      issue('model:session', 'model', { args: { model: 'gone' } }),
      STORAGE,
    ],
  });
  assert.deepEqual(card.rows(), [
    'Sign in to Claude again | Sign in',
    'Dropbox needs sign-in | Sign in',
    'Chosen model unavailable | Change',
    'Low storage space | Clean up',
  ]);
  const signIns = [...document.querySelectorAll('button')].filter((button) => button.textContent === 'Sign in');
  await act(async () => signIns[0].click());
  await act(async () => signIns[1].click());
  assert.deepEqual(
    card.calls.slice(1).map((call) => [call.name, call.args[0]]),
    [
      ['beginOAuthProviderLogin', 'anthropic-oauth'],
      ['beginMcpOAuthLogin', 'dropbox'],
    ]
  );

  await card.press('Clean up');
  assert.deepEqual(card.pages, ['storage']);

  const stood = [];
  window.addEventListener(OPEN_MODEL_PICKER_EVENT, (event) => {
    event.preventDefault();
    stood.push(document.querySelector('.mx-dialog-card'));
  });
  await card.press('Change');
  assert.deepEqual(stood, [null], 'the picker is asked for once the card is gone');
  assert.deepEqual(card.pages, ['storage']);
});

test('a core that sends no issues shows the checks that are wrong, each with the page that fixes it', async (context) => {
  const card = setUp(context);
  await card.open();
  await card.calls[0].answer({
    checks: [
      ...checks,
      { id: 'mcp', label: 'mcp', level: 'warn', fix: { command: '/mcp' } },
      { id: 'data', label: 'data folder', level: 'fail', fix: { hint: 'check the folder permissions' } },
      { id: 'voice', label: 'voice', level: 'notApplicable' },
      { id: 'memory', label: 'memory', level: 'notChecked' },
    ],
  });
  assert.deepEqual(card.rows(), ['MCP | Open', 'Data folder check failed']);
  assert.equal(card.button('Fix all'), undefined);
  await card.press('Open');
  assert.deepEqual(card.pages, ['mcp']);
});

test('no failed check is called healthy, whether or not the core names an issue for it', async (context) => {
  const card = setUp(context);
  await card.open();
  // The core's CHECKS (diagnostics.rs), each of which can fail, and one a newer core might add.
  const ids = [
    ...['mixdog', 'node', 'providers', 'mcp', 'memory', 'localProvider', 'git', 'office', 'tidy', 'browser'],
    ...['computer', 'voice', 'automation', 'skills', 'plugins', 'hooks', 'data', 'config', 'printer'],
  ];
  let asked = 0;
  for (const id of ids) {
    for (const level of ['fail', 'absent']) {
      for (const issues of [[], undefined]) {
        if (asked > 0) await card.press('Diagnose again');
        await card.calls[asked++].answer({ checks: [{ id, label: id, level }], issues });
        assert.equal(card.title(), '1 thing to fix', `${id} ${level}`);
        assert.equal(card.rows().length, 1, `${id} ${level}`);
      }
    }
  }
});
