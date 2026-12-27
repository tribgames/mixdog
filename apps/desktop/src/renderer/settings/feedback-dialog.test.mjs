import assert from 'node:assert/strict';
import test from 'node:test';

import React, { act } from 'react';
import { installTestDom } from '../test-support/test-dom.mjs';

const { dom } = installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: ['HTMLElement', 'HTMLTextAreaElement', 'HTMLInputElement', 'File', 'FileReader'],
  actEnvironment: false,
});
globalThis.React = React;
Object.defineProperty(globalThis, 'navigator', { configurable: true, value: dom.window.navigator });
globalThis.IS_REACT_ACT_ENVIRONMENT = true;
window.HTMLElement.prototype.attachEvent = () => {};
window.HTMLElement.prototype.detachEvent = () => {};
window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
window.mixdogDesktop = { setTitleBarDimmed() {}, rendererDiagnostic() {} };

const { createRoot } = await import('react-dom/client');
const { AboutPanel } = await import('./about-panel.tsx');

async function setup(t, submitFeedback) {
  const previous = window.mixdogDesktop;
  window.mixdogDesktop = { ...previous, ...(submitFeedback ? { submitFeedback } : {}) };
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  await act(async () => root.render(React.createElement(AboutPanel)));
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
    window.mixdogDesktop = previous;
  });
  const opener = [...host.querySelectorAll('button')].find((b) => b.textContent.trim() === 'Give feedback');
  opener.focus();
  return { host, opener };
}

const dialog = () => document.querySelector('[data-settings-nested-dialog]');
const button = (label) =>
  [...dialog().querySelectorAll('button')].find(
    (b) => (b.textContent.trim() || b.getAttribute('aria-label')) === label
  );
const field = (selector) => dialog().querySelector(selector);

async function type(element, value) {
  const proto = element instanceof window.HTMLTextAreaElement ? window.HTMLTextAreaElement : window.HTMLInputElement;
  await act(async () => {
    Object.getOwnPropertyDescriptor(proto.prototype, 'value').set.call(element, value);
    element.dispatchEvent(new window.Event('input', { bubbles: true }));
  });
}

async function openDialog(opener) {
  await act(async () => opener.click());
}

test('submit sends a normalized payload, blocks duplicates while pending, and reports receipt', async (t) => {
  const pending = Promise.withResolvers();
  const calls = [];
  const { opener } = await setup(t, (input) => {
    calls.push(input);
    return pending.promise;
  });
  await openDialog(opener);
  await act(async () => field('[data-value=suggestion]').click());
  await type(field('textarea'), '  Add a dark mode  ');
  await type(field('input[name=email]'), ' me@example.com ');
  const form = dialog();
  await act(async () => {
    form.dispatchEvent(new window.Event('submit', { bubbles: true, cancelable: true }));
    form.dispatchEvent(new window.Event('submit', { bubbles: true, cancelable: true }));
  });
  assert.equal(calls.length, 1);
  assert.match(calls[0].id, /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/);
  assert.deepEqual(
    { ...calls[0], id: undefined },
    {
      id: undefined,
      kind: 'suggestion',
      message: 'Add a dark mode',
      replyTo: 'me@example.com',
    }
  );
  assert.equal(button('Sending…').disabled, true);
  assert.equal(field('[data-settings-nested-close]').disabled, true);
  await act(async () => pending.resolve({ id: calls[0].id, status: 'accepted' }));
  assert.match(dialog().textContent, /Feedback received/);
  assert.match(field('[role="status"]').textContent, /Feedback received/);
  assert.doesNotMatch(dialog().textContent, /delivered|emailed/i);
  await act(async () => button('Close').click());
  assert.equal(dialog(), null);
  assert.equal(document.activeElement, opener);
});

test('failure keeps the draft and id for retry; an edit gets a new id; success rotates the id', async (t) => {
  const calls = [];
  let fail = true;
  const { opener } = await setup(t, async (input) => {
    calls.push(input);
    if (fail) throw new Error('secret server detail');
    return { id: input.id, status: 'accepted' };
  });
  await openDialog(opener);
  await type(field('textarea'), 'Something broke');
  await type(field('input[name=email]'), 'me@example.com');
  await act(async () => button('Send feedback').click());
  assert.match(dialog().textContent, /could not be sent/);
  assert.doesNotMatch(dialog().textContent, /secret server detail/);
  assert.equal(field('textarea').value, 'Something broke');
  assert.equal(field('input[name=email]').value, 'me@example.com');
  await act(async () => button('Send feedback').click());
  assert.equal(calls[1].id, calls[0].id);
  await type(field('textarea'), 'Something broke badly');
  await act(async () => button('Send feedback').click());
  assert.notEqual(calls[2].id, calls[0].id);
  fail = false;
  await act(async () => button('Send feedback').click());
  assert.equal(calls[3].id, calls[2].id);
  assert.match(dialog().textContent, /Feedback received/);
});

const PNG = Uint8Array.from(
  Buffer.from(
    'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==',
    'base64'
  )
);
const png = (name = 'a.png', bytes = PNG, type = 'image/png') =>
  Object.assign(new window.File([bytes], name, { type }), { bytes });

/** A FileReader whose reads complete only when the test says so. */
function controlReader(t) {
  const Real = globalThis.FileReader;
  const queue = [];
  globalThis.FileReader = class {
    readAsDataURL(file) {
      this.file = file;
      queue.push(this);
    }
  };
  t.after(() => {
    globalThis.FileReader = Real;
  });
  const settle = async (fn) => {
    const batch = queue.splice(0);
    await act(async () => batch.forEach(fn));
  };
  return {
    get pending() {
      return queue.length;
    },
    finish: () =>
      settle((r) => {
        r.result = `data:${r.file.type};base64,${Buffer.from(r.file.bytes).toString('base64')}`;
        r.onload();
      }),
    fail: () =>
      settle((r) => {
        r.error = new Error('unreadable');
        r.onerror();
      }),
  };
}

async function choose(files) {
  const input = field('input[type=file]');
  Object.defineProperty(input, 'files', { configurable: true, value: files });
  await act(async () => {
    input.dispatchEvent(new window.Event('change', { bubbles: true }));
  });
}
const names = () => [...dialog().querySelectorAll('.settings-feedback-image-name')].map((n) => n.textContent);

test('images: draft survives failure, retry keeps id, image edits rotate it, sending disables edits', async (t) => {
  const reader = controlReader(t);
  const calls = [];
  const gate = Promise.withResolvers();
  let mode = 'fail';
  const { opener } = await setup(t, (input) => {
    calls.push(input);
    if (mode === 'hold') return gate.promise;
    if (mode === 'fail') return Promise.reject(new Error('x'));
    return Promise.resolve({ id: input.id, status: 'accepted' });
  });
  await openDialog(opener);
  await type(field('textarea'), 'msg');
  await type(field('input[name=email]'), 'me@example.com');
  await choose([png('a.png')]);
  await reader.finish();
  await act(async () => button('Send feedback').click());
  assert.match(dialog().textContent, /could not be sent/);
  assert.deepEqual(names(), ['a.png']);
  await act(async () => button('Send feedback').click());
  assert.equal(calls[1].id, calls[0].id);
  await choose([png('b.png')]);
  await reader.finish();
  await act(async () => button('Send feedback').click());
  assert.notEqual(calls[2].id, calls[1].id);
  await act(async () => field('button[aria-label="Remove b.png"]').click());
  mode = 'hold';
  await act(async () => button('Send feedback').click());
  assert.notEqual(calls[3].id, calls[2].id);
  assert.equal(button('Add images').disabled, true);
  assert.equal(field('button[aria-label="Remove a.png"]').disabled, true);
  await act(async () => gate.resolve({ id: calls[3].id, status: 'accepted' }));
  assert.match(dialog().textContent, /Feedback received/);
});
