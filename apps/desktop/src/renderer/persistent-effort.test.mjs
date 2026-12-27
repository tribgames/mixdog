// Persistent reasoning in the effort control, the /persistent command and the running mark.
import assert from 'node:assert/strict';
import test, { after } from 'node:test';
import React, { act } from 'react';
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
const { createSlashExecutor } = await import('./composer-slash-executor.ts');
const { getReplyStyle } = await import('./reply-style-store.ts');
// Heard before a case empties the storage.
getReplyStyle();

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
