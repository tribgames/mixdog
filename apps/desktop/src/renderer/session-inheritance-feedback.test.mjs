import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { JSDOM } from 'jsdom';
import i18n from './i18n.ts';
import { ContextUsageIndicator } from './transcript-status.tsx';
import { DESKTOP_TOAST_EVENT } from './desktop-toasts.tsx';
const koCatalog = JSON.parse(readFileSync(new URL('./locales/ko.json', import.meta.url), 'utf8'));
i18n.addResourceBundle('ko', 'translation', koCatalog, true, true);

async function startCompaction(t) {
  const dom = new JSDOM('<div id="root"></div>', { url: 'http://localhost/' });
  const globals = ['window', 'document', 'navigator', 'IS_REACT_ACT_ENVIRONMENT'];
  const previous = globals.map((key) => [key, Object.getOwnPropertyDescriptor(globalThis, key)]);
  for (const key of globals) {
    Object.defineProperty(globalThis, key, {
      configurable: true,
      writable: true,
      value: key === 'IS_REACT_ACT_ENVIRONMENT' ? true : dom.window[key],
    });
  }
  const root = createRoot(document.getElementById('root'));
  t.after(async () => {
    await act(async () => root.unmount());
    dom.window.close();
    for (const [key, descriptor] of previous) {
      if (descriptor) Object.defineProperty(globalThis, key, descriptor);
      else delete globalThis[key];
    }
  });
  const notices = [];
  window.addEventListener(DESKTOP_TOAST_EVENT, (event) => notices.push(event.detail));
  let resolve;
  let reject;
  const pending = new Promise((yes, no) => {
    resolve = yes;
    reject = no;
  });
  const calls = [];
  window.mixdogDesktop = {
    invokeCapability: (request) => {
      calls.push(request.capability);
      return pending;
    },
  };
  const snapshot = {
    sessionId: 'source',
    provider: 'openai-oauth',
    model: 'gpt-6-astra',
    items: [
      {
        kind: 'assistant',
        provider: 'openai-oauth',
        modelId: 'gpt-6-astra',
      },
    ],
  };
  const render = (open, current = snapshot) =>
    root.render(
      React.createElement(ContextUsageIndicator, {
        snapshot: current,
        open,
        onOpenChange() {},
      })
    );
  const label = 'Compact context';
  await act(async () => render(true));
  const button = [...document.querySelectorAll('button')].find((node) => node.textContent === label);
  assert.ok(button);
  const idleMarkup = button.innerHTML;
  await act(async () => {
    button.click();
    button.click();
  });
  return { render, snapshot, calls, notices, resolve, reject, label, button, idleMarkup };
}

test('compact blocks re-entry without extra progress UI while it runs', async (t) => {
  const run = await startCompaction(t);
  const { render, snapshot, calls } = run;
  assert.equal(run.button.disabled, true);
  assert.equal(run.button.innerHTML, run.idleMarkup);
  assert.deepEqual(calls, ['compact']);
  await act(async () => render(false));
  assert.equal(document.querySelector('[role="status"]'), null);
  assert.doesNotMatch(document.body.textContent, /Inheriting|Compacting/);
  await act(async () =>
    render(true, {
      ...snapshot,
      items: [
        {
          kind: 'assistant',
          provider: 'anthropic-oauth',
          modelId: 'claude-fable-5-1',
        },
      ],
    })
  );
  const otherButton = document.querySelector('.context-action');
  assert.equal(otherButton.disabled, true);
  await act(async () => otherButton.click());
  assert.deepEqual(calls, ['compact']);
});

test('compact failure reports the error and re-enables the button', async (t) => {
  const { render, notices, reject, label } = await startCompaction(t);
  await act(async () => render(true));
  await act(async () => reject(new Error('Carry failed')));
  assert.equal(document.querySelector('[role="status"]'), null);
  assert.equal(notices.at(-1).tone, 'error');
  assert.match(notices.at(-1).text, /Carry failed/);
  await act(async () => render(true));
  assert.ok([...document.querySelectorAll('button')].some((node) => node.textContent === label && !node.disabled));
});
