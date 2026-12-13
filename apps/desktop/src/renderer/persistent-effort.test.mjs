// Persistent reasoning in the effort control, the /persistent command and the running mark.
import assert from 'node:assert/strict';
import test, { after, mock } from 'node:test';
import React, { act, useState } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

const { restore } = installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: ['Node', 'HTMLElement', 'Event', 'KeyboardEvent', 'MouseEvent', 'navigator'],
});
window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
window.requestAnimationFrame = (callback) => window.setTimeout(callback, 0);
window.cancelAnimationFrame = (handle) => window.clearTimeout(handle);
after(restore);

const { createRoot } = await import('react-dom/client');
const { RouteEditor } = await import('./RouteEditor.tsx');
const { createSlashExecutor } = await import('./composer-slash-executor.ts');
const { LiveActivity } = await import('./transcript-status.tsx');

const noop = () => {};
const LEVELS = [
  { value: 'low', label: 'Low' },
  { value: 'high', label: 'High' },
];
const PERSISTENT = { value: 'persistent', label: 'Persistent' };

/** The editor over a route whose effort follows its own changes, as the picker's does. */
async function mountEditor(t, { model, effort, effortOptions, ...extra }) {
  const changes = [];
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  function Harness() {
    const [current, setCurrent] = useState(effort);
    return React.createElement(RouteEditor, {
      models: [],
      provider: 'openai',
      model,
      triggerModel: 'GPT Test',
      effort: current,
      effortOptions,
      fast: false,
      fastVisible: false,
      fastAvailable: false,
      contextVisible: false,
      contextPercent: 100,
      contextDefaultPercent: 100,
      contextTokens: 0,
      catalogLoaded: true,
      catalogRefreshing: false,
      catalogError: '',
      providerSetupError: '',
      modelDisabled: false,
      tuningDisabled: false,
      onSelectModel: noop,
      onChangeEffort: (value) => {
        changes.push(value);
        setCurrent(value);
      },
      onChangeSpeed: noop,
      onChangeContext: noop,
      ...extra,
    });
  }
  await act(async () => root.render(React.createElement(Harness)));
  await act(async () => host.querySelector('.model-trigger').click());
  const effortRow = [...document.querySelectorAll('.route-sheet-row')].find((row) =>
    row.textContent.includes('Reasoning effort')
  );
  await act(async () => effortRow.click());
  return { host, changes };
}

const options = () => [...document.querySelectorAll('[role="menuitemradio"]')];
const option = (label) => options().find((button) => button.textContent.includes(label));
const persistentRow = () => document.querySelector('[data-effort-option="persistent"]');
const PointerEventCtor = () => window.PointerEvent ?? window.MouseEvent;
const pointer = (target, type, init = {}) =>
  act(async () => {
    target.dispatchEvent(new (PointerEventCtor())(type, { bubbles: true, cancelable: true, button: 0, ...init }));
  });
const pointerClick = (target) =>
  act(async () => {
    target.dispatchEvent(new window.MouseEvent('click', { bubbles: true, cancelable: true, detail: 1 }));
  });

test('where the route offers Persistent it is a separate ∞ stop after the levels; elsewhere nothing changes', async (t) => {
  await mountEditor(t, { model: 'gpt-offered', effort: 'low', effortOptions: [...LEVELS, PERSISTENT] });
  assert.deepEqual(
    options().map((button) => button.textContent),
    ['Low', 'High', 'Persistent']
  );
  const row = persistentRow();
  assert.equal(row.previousElementSibling.tagName, 'HR', 'set apart by a separator');
  assert.ok(row.querySelector('.persistent-glyph'), 'drawn with the ∞');
  assert.equal(row.getAttribute('aria-checked'), 'false');
});

test('a route without Persistent shows only its levels', async (t) => {
  await mountEditor(t, { model: 'gpt-plain', effort: 'low', effortOptions: LEVELS });
  assert.deepEqual(
    options().map((button) => button.textContent),
    ['Low', 'High']
  );
  assert.equal(persistentRow(), null);
  assert.equal(document.querySelector('.route-sheet-flyout .route-sheet-separator, .route-sheet-pane hr'), null);
});

test('one ordinary click selects Persistent, and the picker button names it in its tone', async (t) => {
  const { host, changes } = await mountEditor(t, {
    model: 'gpt-click',
    effort: 'low',
    effortOptions: [...LEVELS, PERSISTENT],
  });
  await pointerClick(persistentRow());
  assert.deepEqual(changes, ['persistent']);
  assert.equal(persistentRow().getAttribute('aria-checked'), 'true');
  assert.equal(option('Low').getAttribute('aria-checked'), 'false');
  const trigger = host.querySelector('.model-trigger .persistent-label');
  assert.ok(trigger, 'the picker button shows the Persistent state');
  assert.ok(trigger.querySelector('.persistent-glyph'));
  assert.equal(trigger.textContent, 'Persistent');
  // Like any selected level, clicking it again changes nothing.
  await pointerClick(persistentRow());
  assert.deepEqual(changes, ['persistent']);
});

test('choosing another level while on turns Persistent off', async (t) => {
  const { host, changes } = await mountEditor(t, {
    model: 'gpt-level',
    effort: 'persistent',
    effortOptions: [...LEVELS, PERSISTENT],
  });
  assert.equal(persistentRow().getAttribute('aria-checked'), 'true');
  await act(async () => option('High').click());
  assert.deepEqual(changes, ['high']);
  assert.equal(persistentRow().getAttribute('aria-checked'), 'false');
  assert.equal(host.querySelector('.model-trigger .persistent-label'), null);
});

test('keyboard and assistive technology: the arrows reach the row and a click with no pointer selects it', async (t) => {
  const { changes } = await mountEditor(t, {
    model: 'gpt-keys',
    effort: 'high',
    effortOptions: [...LEVELS, PERSISTENT],
  });
  const high = option('High');
  high.focus();
  await act(async () =>
    high.dispatchEvent(new window.KeyboardEvent('keydown', { bubbles: true, cancelable: true, key: 'ArrowDown' }))
  );
  assert.equal(document.activeElement, persistentRow(), 'the separator is not a stop');
  // Enter, Space and a screen reader's activation reach a button as a click without a pointer (detail 0).
  await act(async () => persistentRow().click());
  assert.deepEqual(changes, ['persistent']);
});

test('touch: a tap selects it at once', async (t) => {
  const { changes } = await mountEditor(t, {
    model: 'gpt-touch',
    effort: 'low',
    effortOptions: [...LEVELS, PERSISTENT],
  });
  const touch = { pointerType: 'touch', clientX: 40, clientY: 40 };
  await pointer(persistentRow(), 'pointerdown', touch);
  await pointer(persistentRow(), 'pointerup', touch);
  await pointerClick(persistentRow());
  assert.deepEqual(changes, ['persistent']);
});

function slashRun({ state, turnBusy = false, draftMode = true }) {
  const out = { errors: [], notices: [], drafts: [], efforts: [] };
  // A started session's change waits for its stream; this one has none to wait for.
  window.mixdogDesktop = { ...window.mixdogDesktop, sessionStreamPosition: async () => null };
  const execute = createSlashExecutor({
    draftMode,
    sessionId: draftMode ? '' : 's1',
    turnBusy,
    provider: 'openai',
    model: 'gpt-slash',
    // The composer's own props say nothing of the catalog or Auto; the command reads the route's effort state.
    effort: 'low',
    fast: false,
    fastCapable: false,
    modelParameters: {},
    routeEffort: () => state,
    onDraftModelSelection: (selection) => out.drafts.push(selection),
    invokeCapabilityResult: async (capability, args) => {
      out.efforts.push([capability, ...args]);
      return { value: args[0] };
    },
    setAttachmentError: (message) => out.errors.push(message),
    showNotice: (message) => out.notices.push(message),
    clearNotice() {},
  });
  return execute('/persistent').then((ok) => ({ ok, ...out }));
}
const VALUES = ['low', 'medium', 'high', 'persistent'];

test('/persistent says plainly when the current model does not offer it, or nothing is known of the route yet', async () => {
  for (const state of [{ values: ['low', 'high'], effort: 'high', autoOn: false }, null]) {
    const run = await slashRun({ state });
    assert.equal(run.ok, false);
    assert.deepEqual(run.errors.at(-1), 'Persistent is not available for the current model.');
    assert.deepEqual(run.drafts, []);
    assert.deepEqual(run.notices, []);
  }
});

test('/persistent turns it on, and while it is in effect turns it off to the model default level', async () => {
  const on = await slashRun({ state: { values: VALUES, effort: 'medium', autoOn: false } });
  assert.equal(on.ok, true);
  assert.equal(on.drafts[0].effort, 'persistent');
  assert.deepEqual(on.notices, ['Persistent mode on']);
  const off = await slashRun({ state: { values: VALUES, effort: 'persistent', autoOn: false } });
  assert.equal(off.drafts[0].effort, 'high');
  assert.deepEqual(off.notices, ['Persistent mode off']);
  // Without High, the core's next default.
  const noHigh = await slashRun({
    state: { values: ['low', 'medium', 'persistent'], effort: 'persistent', autoOn: false },
  });
  assert.equal(noHigh.drafts[0].effort, 'medium');
  // A started session sets it through the session's effort.
  const session = await slashRun({ state: { values: VALUES, effort: 'low', autoOn: false }, draftMode: false });
  assert.deepEqual(session.efforts, [['setEffort', 'persistent']]);
  assert.deepEqual(session.notices, ['Persistent mode on']);
});

test('/persistent counts Auto: a Persistent level Auto replaces is not in effect, so the command turns it on', async () => {
  const run = await slashRun({ state: { values: VALUES, effort: 'persistent', autoOn: true } });
  assert.equal(run.ok, true);
  assert.equal(run.drafts[0].effort, 'persistent');
  assert.deepEqual(run.notices, ['Persistent mode on']);
});

test('/persistent keeps no level across conversations: turning off lands on the same level whatever ran before', async () => {
  // Conversation A turned it on from Low, conversation B (same model) from Medium; back in A it turns off.
  await slashRun({ state: { values: VALUES, effort: 'low', autoOn: false } });
  await slashRun({ state: { values: VALUES, effort: 'medium', autoOn: false } });
  const offInA = await slashRun({ state: { values: VALUES, effort: 'persistent', autoOn: false } });
  assert.equal(offInA.drafts[0].effort, 'high');
});

test('/persistent waits for the running turn, like /effort', async () => {
  const run = await slashRun({
    state: { values: VALUES, effort: 'low', autoOn: false },
    turnBusy: true,
    draftMode: false,
  });
  assert.equal(run.ok, false);
  assert.equal(run.errors.at(-1), 'Wait for the current turn to finish before /persistent.');
  assert.deepEqual(run.efforts, []);
});

test('/persistent previews the effort alone: speed and context show as the session stores them, and only the effort is sent', async (t) => {
  const { useModelSelection } = await import('./use-model-selection.ts');
  const stored = {
    provider: 'openai',
    model: 'gpt-slash',
    effort: 'high',
    fast: true,
    contextPercent: 50,
    contextTokens: 500_000,
  };
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  t.after(() => host.remove());
  const seen = {};
  // Any picker of the session, as it shows the route.
  function Picker() {
    seen.selection = useModelSelection('s-keep', stored).selection;
    return null;
  }
  await act(async () => root.render(React.createElement(Picker)));
  window.mixdogDesktop = { ...window.mixdogDesktop, sessionStreamPosition: async () => null };
  const sent = [];
  let answer;
  const execute = createSlashExecutor({
    draftMode: false,
    sessionId: 's-keep',
    turnBusy: false,
    provider: stored.provider,
    model: stored.model,
    effort: stored.effort,
    fast: stored.fast,
    fastCapable: true,
    modelParameters: {},
    routeEffort: () => ({ values: VALUES, effort: 'high', autoOn: false }),
    invokeCapabilityResult: (capability, args) => {
      sent.push([capability, ...args]);
      return new Promise((resolve) => {
        answer = () => resolve({ value: args[0] });
      });
    },
    setAttachmentError() {},
    showNotice() {},
    clearNotice() {},
  });
  let done;
  await act(async () => {
    done = execute('/persistent');
  });
  // On its way: only the effort differs from what the session stores.
  assert.deepEqual(seen.selection, { ...stored, effort: 'persistent' });
  assert.deepEqual(sent, [['setEffort', 'persistent']], 'the core is asked for the effort alone');
  await act(async () => {
    answer();
    await done;
  });
  assert.deepEqual(seen.selection, stored, 'settled with no stream to wait for, the stored route shows');
  await act(async () => root.unmount());
});

test('another device moves the session to another model before /persistent answers: the picker shows that model whole', async (t) => {
  const { useModelSelection } = await import('./use-model-selection.ts');
  const onX = { provider: 'openai', model: 'gpt-slash', effort: 'high', fast: true, contextPercent: 50 };
  const onY = { provider: 'openai', model: 'gpt-other', effort: 'low', fast: true, contextPercent: 75 };
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  t.after(() => host.remove());
  const seen = {};
  function Picker({ stored }) {
    const picker = useModelSelection('s-moved', stored);
    seen.selection = picker.selection;
    seen.begin = picker.begin;
    seen.settle = picker.settle;
    return null;
  }
  const stream = (stored) => act(async () => root.render(React.createElement(Picker, { stored })));
  await stream(onX);
  window.mixdogDesktop = { ...window.mixdogDesktop, sessionStreamPosition: async () => null };
  let answer;
  const execute = createSlashExecutor({
    draftMode: false,
    sessionId: 's-moved',
    turnBusy: false,
    provider: onX.provider,
    model: onX.model,
    effort: onX.effort,
    fast: onX.fast,
    fastCapable: true,
    modelParameters: {},
    routeEffort: () => ({ values: VALUES, effort: 'high', autoOn: false }),
    invokeCapabilityResult: (_capability, args) =>
      new Promise((resolve) => {
        answer = () => resolve({ value: args[0] });
      }),
    setAttachmentError() {},
    showNotice() {},
    clearNotice() {},
  });
  let done;
  await act(async () => {
    done = execute('/persistent');
  });
  assert.deepEqual(seen.selection, { ...onX, effort: 'persistent' });
  // The stream delivers the other device's switch before the command's answer.
  await stream(onY);
  assert.deepEqual(seen.selection, onY, 'an effort change made on the old model does not bring it back');
  // A pick of another model made here still shows its own route while it is on its way.
  const onZ = { provider: 'openai', model: 'gpt-third', effort: 'medium' };
  let picked;
  await act(async () => {
    picked = seen.begin(onZ);
  });
  assert.deepEqual(seen.selection, onZ);
  await act(async () => {
    answer();
    await done;
    seen.settle(picked, null);
  });
  await act(async () => root.unmount());
});

test('a change made on another model replaces one that no longer applies: effort on X, remote Y, /persistent on Y, remote X', async (t) => {
  const { useModelSelection } = await import('./use-model-selection.ts');
  const onX = { provider: 'openai', model: 'gpt-slash', effort: 'high', fast: true, contextPercent: 50 };
  const onY = { provider: 'openai', model: 'gpt-other', effort: 'low', fast: true, contextPercent: 75 };
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  t.after(() => host.remove());
  const seen = {};
  function Picker({ stored }) {
    const picker = useModelSelection('s-back', stored);
    seen.selection = picker.selection;
    seen.begin = picker.begin;
    seen.settle = picker.settle;
    return null;
  }
  const stream = (stored) => act(async () => root.render(React.createElement(Picker, { stored })));
  await stream(onX);
  window.mixdogDesktop = { ...window.mixdogDesktop, sessionStreamPosition: async () => null };
  // An effort picked on X, still unanswered.
  let picked;
  await act(async () => {
    picked = seen.begin({ provider: onX.provider, model: onX.model, effort: 'low' });
  });
  assert.deepEqual(seen.selection, { ...onX, effort: 'low' });
  await stream(onY);
  assert.deepEqual(seen.selection, onY);
  // /persistent on Y while the pick on X is still unanswered.
  let answer;
  const execute = createSlashExecutor({
    draftMode: false,
    sessionId: 's-back',
    turnBusy: false,
    provider: onY.provider,
    model: onY.model,
    effort: onY.effort,
    fast: onY.fast,
    fastCapable: true,
    modelParameters: {},
    routeEffort: () => ({ values: VALUES, effort: 'low', autoOn: false }),
    invokeCapabilityResult: (_capability, args) =>
      new Promise((resolve) => {
        answer = () => resolve({ value: args[0] });
      }),
    setAttachmentError() {},
    showNotice() {},
    clearNotice() {},
  });
  let done;
  await act(async () => {
    done = execute('/persistent');
  });
  assert.deepEqual(seen.selection, { ...onY, effort: 'persistent' });
  // The other device switches back to X before /persistent answers.
  await stream(onX);
  assert.deepEqual(seen.selection, onX, 'the change made on Y does not show over X, nor Y with defaults');
  await act(async () => {
    seen.settle(picked, null);
    answer();
    await done;
  });
  assert.deepEqual(seen.selection, onX);
  await act(async () => root.unmount());
});

test('the conversation reads the live catalog, so /persistent sees Persistent even when the stored catalog does not', async (t) => {
  const row = {
    provider: 'openai',
    model: 'gpt-live',
    display: 'GPT Live',
    effortOptions: [...LEVELS, PERSISTENT],
    fastCapable: false,
    fastPreferred: false,
    modelParameterOptions: [],
    parameterVariants: [],
    defaultModelParameters: {},
    savedModelParameters: {},
  };
  window.localStorage.clear();
  // Browser storage refuses every write: the catalog lives only in memory.
  mock.method(Object.getPrototypeOf(window.localStorage), 'setItem', () => {
    throw new Error('QuotaExceededError');
  });
  t.after(() => mock.restoreAll());
  const previous = window.mixdogDesktop;
  window.mixdogDesktop = {
    rendererDiagnostic() {},
    listProviderModels: async () => [row],
    invokeCapability: async () => ({ value: { api: [{ id: 'openai', authenticated: true }] }, snapshot: null }),
    sessionStreamPosition: async () => ({ epoch: 'unfed', seq: 1, order: 1 }),
  };
  t.after(() => {
    window.mixdogDesktop = previous;
  });
  const { ConversationRouteEffort } = await import('./route-effort.ts');
  const { readCachedModelCatalog, invalidateSharedModelCatalogRequest } = await import('./model-catalog-cache.ts');
  invalidateSharedModelCatalogRequest();
  const held = { current: null };
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  t.after(() => host.remove());
  await act(async () =>
    root.render(
      React.createElement(ConversationRouteEffort, {
        route: { provider: 'openai', model: 'gpt-live', effort: 'high', draft: true },
        held,
      })
    )
  );
  for (let round = 0; round < 5 && !held.current?.values.length; round++) {
    await act(async () => new Promise((resolve) => setTimeout(resolve, 0)));
  }
  assert.deepEqual(readCachedModelCatalog().models, [], 'nothing reached storage');
  assert.deepEqual(held.current, { values: ['low', 'high', 'persistent'], effort: 'high', autoOn: false });
  const run = await slashRun({ state: held.current });
  assert.equal(run.drafts[0].effort, 'persistent');
  await act(async () => root.unmount());
});

test('Auto replacing a Persistent level: the picker names Auto, and Persistent is not checked', async (t) => {
  const { host } = await mountEditor(t, {
    model: 'gpt-auto',
    effort: 'persistent',
    effortOptions: [...LEVELS, PERSISTENT],
    turnEffort: 'medium',
    autoEffort: { enabled: true, pending: false },
    onChangeAutoEffort: noop,
  });
  assert.equal(host.querySelector('.model-trigger .persistent-label'), null);
  assert.match(host.querySelector('.model-trigger').textContent, /Auto \(Medium\)/);
  assert.equal(persistentRow().getAttribute('aria-checked'), 'false');
});

function mountActivity(t) {
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  t.after(() => act(async () => root.unmount()));
  const render = (snapshot) =>
    act(async () =>
      root.render(
        React.createElement(LiveActivity, {
          snapshot: {
            sessionId: 'running',
            busy: true,
            spinner: { active: true, mode: 'tool-use', startedAt: Date.now() - 65_000 },
            ...snapshot,
          },
        })
      )
    );
  return { host, render };
}

test('a running Persistent turn shows the ∞ beside its elapsed time, and no deadline', async (t) => {
  mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 1_000_000 });
  t.after(() => mock.timers.reset());
  const { host, render } = mountActivity(t);
  await render({ effort: 'persistent' });
  const band = host.querySelector('.live-activity');
  assert.ok(band.hasAttribute('data-persistent'));
  assert.ok(band.querySelector('.live-activity-persistent .persistent-glyph-trace'), 'the ∞ runs');
  assert.equal(band.querySelector('.live-activity-logo'), null, 'in place of the usual mark');
  assert.match(band.querySelector('.live-activity-meta').textContent, /1m 05s/);
  assert.doesNotMatch(band.textContent, /until|deadline|left/i);
  await render({ effort: 'high' });
  assert.equal(host.querySelector('.live-activity').hasAttribute('data-persistent'), false);
  assert.equal(host.querySelector('.persistent-glyph'), null);
  assert.ok(host.querySelector('.live-activity-logo'));
});

test('the running mark follows the effort the turn resolved, and Auto replacing a saved Persistent', async (t) => {
  const { publishAutoEffort } = await import('./auto-effort-store.ts');
  const { writeCachedModelCatalog } = await import('./model-catalog-cache.ts');
  window.localStorage.clear();
  writeCachedModelCatalog([
    {
      provider: 'openai',
      model: 'gpt-auto',
      display: 'GPT Auto',
      effortOptions: [...LEVELS, PERSISTENT],
      autoEffortCapable: true,
      fastCapable: false,
      fastPreferred: false,
      modelParameterOptions: [],
    },
  ]);
  publishAutoEffort({ autoEffort: { installed: true, enabled: true, supported: true } });
  t.after(() => window.localStorage.clear());
  mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 1_000_000 });
  t.after(() => mock.timers.reset());
  const { host, render } = mountActivity(t);
  const persistentShown = () => host.querySelector('.live-activity').hasAttribute('data-persistent');
  const route = { provider: 'openai', model: 'gpt-auto' };
  // The turn resolved another level than the saved one.
  await render({ ...route, effort: 'persistent', turnEffort: 'high' });
  assert.equal(persistentShown(), false);
  await render({ ...route, effort: 'high', turnEffort: 'persistent' });
  assert.equal(persistentShown(), true);
  // Auto replaces the saved Persistent: until the judge resolves the turn, nothing reads as Persistent.
  await render({ ...route, effort: 'persistent', effortAuto: true });
  assert.equal(persistentShown(), false);
  await render({ ...route, effort: 'persistent', effortAuto: true, turnEffort: 'medium' });
  assert.equal(persistentShown(), false);
});

test('under every shipped skin, on the desktop and the phone, every Persistent mark is drawn as the chip', async (t) => {
  const { SKIN_MANIFEST } = await import('./skin-manifest.ts');
  // 33-skin.css's chip rule (persistent-ink-contrast.slow.test.mjs reads what it paints in Chrome).
  const chip = 'html[data-mixdog-skin] :is(.persistent-label, .live-activity-persistent)';
  const { host } = await mountEditor(t, {
    model: 'gpt-chip',
    effort: 'persistent',
    effortOptions: [...LEVELS, PERSISTENT],
  });
  const activity = mountActivity(t);
  await activity.render({ effort: 'persistent' });
  const marks = {
    'picker button': host.querySelector('.model-trigger .persistent-label'),
    'effort row': document.querySelector('.route-sheet-row .route-sheet-value > .persistent-label'),
    'effort option': document.querySelector('.persistent-option > .persistent-label'),
    'running mark': activity.host.querySelector('.live-activity-persistent'),
  };
  for (const [name, mark] of Object.entries(marks)) assert.ok(mark, name);
  assert.ok(
    marks['picker button'].querySelector('.persistent-glyph') &&
      marks['effort option'].querySelector('.persistent-glyph')
  );
  const root = document.documentElement;
  t.after(() => {
    root.removeAttribute('data-mixdog-skin');
    root.removeAttribute('data-mixdog-mobile-tabs');
  });
  for (const name of Object.keys(marks))
    assert.equal(marks[name].matches(chip), false, `${name}: plain without a skin`);
  for (const skin of SKIN_MANIFEST) {
    for (const phone of [false, true]) {
      root.setAttribute('data-mixdog-skin', skin.id);
      root.toggleAttribute('data-mixdog-mobile-tabs', phone);
      for (const [name, mark] of Object.entries(marks)) {
        assert.ok(mark.matches(chip), `${skin.id}${phone ? ' phone' : ''}: ${name}`);
      }
    }
  }
});
