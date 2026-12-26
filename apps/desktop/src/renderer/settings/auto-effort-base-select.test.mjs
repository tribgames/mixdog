import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from '../test-support/test-dom.mjs';

const { dom } = installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/', pretendToBeVisual: true },
  expose: ['HTMLElement', 'Element', 'Node', 'MouseEvent', 'PointerEvent', 'Event', 'KeyboardEvent'],
  actEnvironment: false,
});
globalThis.getComputedStyle = dom.window.getComputedStyle.bind(dom.window);
globalThis.React = React;
globalThis.IS_REACT_ACT_ENVIRONMENT = true;
Object.defineProperty(globalThis, 'navigator', { configurable: true, value: { userAgent: 'Windows' } });
window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
window.mixdogDesktop = { setTitleBarDimmed() {}, rendererDiagnostic() {} };

const { createRoot } = await import('react-dom/client');
const { BuiltInFeaturesPanel } = await import('./built-in-features-panel.tsx');
const { t: translate, default: i18n } = await import('../i18n.ts');
const { DESKTOP_TOAST_EVENT } = await import('../desktop-toasts.tsx');
const { ipcErrorEnvelope, ipcErrorFromEnvelope } = await import('../../shared/coded-error.ts');
const { SUPPORTED_UI_LANGUAGES } = await import('../../shared/ui-language.ts');

const api = { invokeCapability: async () => ({ value: {} }) };
const select = () => document.querySelector(`button[aria-label="${translate('Auto reasoning base')}"]`);

function mountRoot(t) {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  return root;
}

async function openAutoEffort(t, run, autoEffort, base) {
  const root = mountRoot(t);
  const render = (autoEffortBase) =>
    act(async () =>
      root.render(
        React.createElement(BuiltInFeaturesPanel, {
          api,
          data: { toolModules: { autoEffort, ...(autoEffortBase ? { autoEffortBase } : {}) } },
          snapshot: {},
          pending: '',
          run,
        })
      )
    );
  await render(base);
  await act(async () => document.querySelector('[data-built-in-feature="autoEffort"]').click());
  return render;
}

test('the Auto reasoning detail reads the base (default High) and saves a pick through setAutoEffortBase', async (t) => {
  const calls = [];
  const run = async (name, args) => {
    calls.push([name, args]);
    return {};
  };
  const render = await openAutoEffort(t, run, { installed: true, enabled: true, supported: true });
  assert.equal(select().textContent, translate('High'));
  await render('medium');
  assert.equal(select().textContent, translate('Medium'));
  await act(async () => select().click());
  const items = [...document.querySelectorAll('[role="option"]')];
  assert.deepEqual(
    items.map((node) => node.textContent),
    ['Low', 'Medium', 'High'].map((label) => translate(label))
  );
  await act(async () => items[0].click());
  assert.deepEqual(
    calls.filter(([name]) => name === 'setAutoEffortBase'),
    [['setAutoEffortBase', ['low']]]
  );
});

test('the Auto reasoning base is offered only once the feature is installed on a supported host', async (t) => {
  await openAutoEffort(t, async () => ({}), { installed: false, enabled: false, supported: true });
  assert.ok(document.querySelector('[data-feature-id="autoEffort"]'));
  assert.equal(select(), null);
});

test('an installed Auto reasoning on an unsupported host offers no base', async (t) => {
  await openAutoEffort(t, async () => ({}), { installed: true, enabled: false, supported: false });
  assert.ok(document.querySelector('[data-feature-id="autoEffort"]'));
  assert.equal(select(), null);
});

const builtIn = {
  kind: 'local',
  source: 'model',
  route: null,
  address: 'https://api.typesafe.ai',
  model: 'jev-latest',
  keySaved: false,
  failed: false,
};
const FAILURE = 'The last judgment failed, so the message was sent at the base effort.';

/** The open detail over a host that keeps the judge choice, and the calls it was sent. */
async function openJudge(
  t,
  judge,
  autoEffort = { installed: true, enabled: true, supported: true },
  answer = () => undefined
) {
  const calls = [];
  const root = mountRoot(t);
  const render = (autoEffortJudge) =>
    act(async () =>
      root.render(
        React.createElement(BuiltInFeaturesPanel, {
          api,
          data: { toolModules: { autoEffort, autoEffortBase: 'high', autoEffortJudge } },
          snapshot: {},
          pending: '',
          run: async (name, args) => {
            calls.push([name, args]);
            answer();
            return {};
          },
        })
      )
    );
  await render(judge);
  await act(async () => document.querySelector('[data-built-in-feature="autoEffort"]').click());
  return { calls, render };
}

const rows = () => [...document.querySelectorAll('[data-extension-item]')].map((row) => row.dataset.extensionItem);
const labelled = (tag, label) => document.querySelector(`${tag}[aria-label="${translate(label)}"]`);
const button = (label) =>
  [...document.querySelectorAll('.auto-effort-judge-field button')].find(
    (node) => node.textContent === translate(label)
  );

async function pick(label, option) {
  await act(async () => labelled('button', label).click());
  const item = [...document.querySelectorAll('[role="option"]')].find((node) => node.textContent === translate(option));
  await act(async () => item.click());
}

async function type(input, value) {
  await act(async () => {
    Object.getOwnPropertyDescriptor(dom.window.HTMLInputElement.prototype, 'value').set.call(input, value);
    input.dispatchEvent(new Event('input', { bubbles: true }));
  });
}

test('the built-in judge shows its row alone, and an external one is chosen where Auto cannot run without it', async (t) => {
  const { calls } = await openJudge(t, builtIn, { installed: false, enabled: false, supported: false });
  assert.deepEqual(rows(), [translate('Auto reasoning base'), translate('Judge model')]);
  assert.equal(labelled('button', 'Judge model').textContent, translate('Default model'));
  await pick('Judge model', 'External model');
  assert.deepEqual(calls, [['setAutoEffortJudge', [{ kind: 'external' }]]]);
});

test('an API judge edits its address, model and key, and a saved key is never shown', async (t) => {
  const judge = { ...builtIn, kind: 'external', source: 'api' };
  const { calls, render } = await openJudge(t, judge);
  assert.deepEqual(
    rows().slice(2),
    ['Connection method', 'Address', 'Model', 'API key'].map((label) => translate(label))
  );
  const facts = document.querySelectorAll('.extensions-dialog-facts dt');
  assert.deepEqual(
    [...facts].map((node) => node.textContent),
    [translate('Supported models')]
  );

  const address = labelled('input', 'Address');
  await act(async () => address.focus());
  await type(address, ' https://judge.test ');
  await act(async () => address.blur());
  const key = labelled('input', 'API key');
  assert.equal(key.type, 'password');
  assert.equal(button('Save').disabled, true);
  await type(key, 'sk-1');
  await act(async () => button('Save').click());
  assert.deepEqual(calls, [
    ['setAutoEffortJudge', [{ address: 'https://judge.test' }]],
    ['setAutoEffortJudge', [{ address: builtIn.address }, 'sk-1']],
  ]);

  await render({ ...judge, keySaved: true });
  assert.equal(labelled('input', 'Saved API key').disabled, true);
  await act(async () => button('Replace').click());
  assert.equal(document.activeElement, labelled('input', 'API key'));
  await act(async () => labelled('input', 'API key').blur());
  assert.ok(labelled('input', 'Saved API key'), 'an empty field left goes back to the saved key');
});

test('the model picker of a connected judge has a width of its own, like the other judge fields', async (t) => {
  const style = document.createElement('style');
  style.textContent = readFileSync(new URL('../desktop/extension-dialog.css', import.meta.url), 'utf8');
  document.head.append(style);
  t.after(() => style.remove());
  const width = (label, tag) => getComputedStyle(labelled(tag, label).closest('.extensions-item-trailing > *')).width;
  const { render } = await openJudge(t, { ...builtIn, kind: 'external', source: 'api' });
  const field = width('Address', 'input');
  assert.match(field, /^\d+px$/);
  await render({ ...builtIn, kind: 'external' });
  assert.equal(width('Model', 'button'), field);
});

// `contextBridge` hands the page the message alone.
const refusal = (code, words) =>
  new Error(ipcErrorFromEnvelope(structuredClone(ipcErrorEnvelope(Object.assign(new Error(words), { code })))).message);

test('a refused address says why under its field, in the language of the app, and keeps what was typed', async (t) => {
  const toasts = [];
  const onToast = (event) => toasts.push(event.detail);
  window.addEventListener(DESKTOP_TOAST_EVENT, onToast);
  t.after(() => window.removeEventListener(DESKTOP_TOAST_EVENT, onToast));
  const catalog = JSON.parse(readFileSync(new URL('../locales/ko.json', import.meta.url), 'utf8'));
  i18n.addResourceBundle('ko', 'translation', catalog);
  await act(async () => i18n.changeLanguage('ko'));
  t.after(() => act(async () => i18n.changeLanguage('en')));
  let failure = null;
  await openJudge(t, { ...builtIn, kind: 'external', source: 'api' }, undefined, () => {
    if (failure) throw failure;
  });
  const row = () => labelled('input', 'Address').closest('.extensions-item');
  const fault = () => row().querySelector('.extensions-item-fault')?.textContent;
  const save = async (value) => {
    await act(async () => labelled('input', 'Address').focus());
    await type(labelled('input', 'Address'), value);
    await act(async () => labelled('input', 'Address').blur());
  };
  for (const [code, words] of [
    [
      'JUDGE_ADDRESS_INVALID',
      '주소는 http:// 또는 https://로 시작해야 하며, 사용자 이름, 쿼리, 프래그먼트를 넣을 수 없습니다.',
    ],
    ['JUDGE_ADDRESS_INSECURE', 'Mixdog이 실행되는 컴퓨터의 주소가 아니면 https를 사용해야 합니다.'],
  ]) {
    failure = refusal(code, 'The judge address is wrong.');
    await save('judge.test');
    assert.equal(fault(), words);
    assert.equal(labelled('input', 'Address').value, 'judge.test');
    assert.equal(labelled('input', 'API key').disabled, true, 'no key is taken for an address that is not saved');
    await type(labelled('input', 'Address'), 'https://judge');
    assert.equal(fault(), undefined, 'the reason goes once the address is edited');
  }
  assert.deepEqual(toasts, []);

  failure = new Error('disk full');
  await save('https://judge.test');
  assert.equal(fault(), undefined);
  assert.deepEqual(
    toasts.map(({ text }) => text),
    ['disk full']
  );
  failure = null;
  await save('https://judge.test');
  assert.equal(labelled('input', 'Address').value, builtIn.address, 'a saved address is the one the host holds');
});

test('the reasons of a refused address are in every language', () => {
  for (const { value } of SUPPORTED_UI_LANGUAGES) {
    if (value === 'en') continue;
    const catalog = JSON.parse(readFileSync(new URL(`../locales/${value}.json`, import.meta.url), 'utf8'));
    for (const text of [
      'The address must start with http:// or https:// and have no user name, query or fragment.',
      'The address must use https unless it is that of the computer Mixdog runs on.',
    ]) {
      assert.ok(catalog[text] && catalog[text] !== text, `${value}: ${text}`);
    }
  }
});

test('a failed external judgment is said in one line, and never for the built-in judge', async (t) => {
  const { render } = await openJudge(t, { ...builtIn, kind: 'external', source: 'api', failed: true });
  const fault = () => document.querySelector('.extensions-item-fault');
  assert.equal(fault().textContent, translate(FAILURE));
  assert.equal(fault().getAttribute('role'), 'status');
  await render({ ...builtIn, kind: 'external', source: 'api', failed: true, failedCode: 'keyMissing' });
  assert.equal(fault().textContent, translate('The API key is missing, so messages are sent at the base effort.'));
  await render({ ...builtIn, failed: true });
  assert.equal(fault(), null);
});
