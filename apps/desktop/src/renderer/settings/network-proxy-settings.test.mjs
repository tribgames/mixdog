// Settings → System → Network proxy: the row states of the approved mockup
// (design/mockups/proxy-settings/clean.html).
import test from 'node:test';
import assert from 'node:assert/strict';
import React, { act } from 'react';
import { installTestDom } from '../test-support/test-dom.mjs';

installTestDom(null, {
  expose: ['navigator', 'HTMLElement', 'Node', 'Event', 'CustomEvent'],
  globals: {
    ResizeObserver: class {
      observe() {}
      disconnect() {}
    },
  },
});
window.matchMedia ??= () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
window.HTMLElement.prototype.scrollIntoView ??= () => {};

const DEFAULT_EXCEPTIONS = 'localhost, 127.0.0.1, ::1';
const route = (over = {}) => ({
  via: 'direct',
  proxy: null,
  envVar: null,
  ignored: { system: false, env: [] },
  noProxyAll: false,
  platform: 'windows',
  error: null,
  ...over,
});
let host;
let calls;
let nextCheck;
function reset(settings) {
  host = {
    mode: 'system',
    url: '',
    exceptions: DEFAULT_EXCEPTIONS,
    origin: 'https://api.openai.com',
    route: route(),
    ...settings,
  };
  calls = [];
  nextCheck = { ok: true, ms: 182, origin: 'https://api.openai.com', status: 401, route: route() };
}
reset({});
// Every answer the host gave; `settle` waits for them.
const answers = [];
window.mixdogDesktop = {
  invokeCapability: (request) => {
    const answer = answerCapability(request);
    answers.push(answer);
    return answer;
  },
};
async function answerCapability({ capability, args }) {
  calls.push([capability, args]);
  if (capability === 'getNetworkProxy') return { value: structuredClone(host) };
  if (capability === 'testNetworkProxy') return { value: nextCheck };
  // The runtime refuses an address without a scheme and stores nothing.
  const patch = args[0];
  if (patch.url !== undefined && !/^https?:\/\/[^\s]+$/.test(patch.url)) {
    throw new Error("Error invoking remote method 'invokeCapability': Error: networkProxy.url is not a proxy address.");
  }
  host = {
    ...host,
    ...patch,
    route: patch.mode === 'manual' ? route({ via: 'manual', proxy: 'proxy.company.com:8080' }) : host.route,
  };
  return { value: structuredClone(host) };
}
const { createRoot } = await import('react-dom/client');
const { rowTitled } = await import('../test-support/parts.mjs');
const { NetworkProxyGroup } = await import('./network-proxy-settings.tsx');

// The act commits what the answered reads and saves set.
const settle = () => act(async () => void (await Promise.allSettled(answers.splice(0))));
const select = () => document.querySelector('[role=combobox][aria-label="How the proxy is used"]');
const LABELS = { system: 'Use system settings', manual: 'Manual', off: 'Off' };
const options = () => [...document.querySelectorAll('[role=option]')];
const row = (title) => rowTitled(title) ?? undefined;
const desc = (title) => row(title)?.querySelector('.mixdog-settings__row-desc, .mx-field-note')?.textContent ?? '';
const input = (title) => row(title)?.querySelector('input');
const type = (el, text) =>
  act(async () => {
    Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value').set.call(el, text);
    el.dispatchEvent(new window.Event('input', { bubbles: true }));
  });
const blur = (el) =>
  act(async () => {
    el.focus();
    el.blur();
  });
const choose = async (value) => {
  await act(async () => select().click());
  await act(async () =>
    options()
      .find((option) => option.textContent === LABELS[value])
      .click()
  );
};

async function mounted(fn) {
  const root = createRoot(document.getElementById('root'));
  try {
    await act(async () => root.render(React.createElement(NetworkProxyGroup, { active: true })));
    await settle();
    await fn();
  } finally {
    await act(async () => root.unmount());
  }
}

test('manual mode shows the address and exception rows; a bad address is refused in its row and not saved', async () => {
  reset({});
  await mounted(async () => {
    await choose('manual');
    assert.equal(calls.filter(([name]) => name === 'setNetworkProxy').length, 0, 'no address yet: nothing is saved');
    assert.equal(input('Exceptions').value, DEFAULT_EXCEPTIONS, 'the exception field starts prefilled');
    assert.match(desc('Proxy address'), /http, https or socks5/);

    await type(input('Proxy address'), 'proxy.company.com 8080');
    await blur(input('Proxy address'));
    await settle();
    assert.equal(input('Proxy address').getAttribute('aria-invalid'), 'true');
    assert.match(desc('Proxy address'), /address is not valid\. Example: http:\/\/proxy\.company\.com:8080/);
    assert.equal(host.url, '', 'the runtime stored nothing');

    await type(input('Proxy address'), 'http://proxy.company.com:8080');
    await blur(input('Proxy address'));
    await settle();
    assert.equal(input('Proxy address').getAttribute('aria-invalid'), null);
    assert.deepEqual(calls.at(-1), ['setNetworkProxy', [{ mode: 'manual', url: 'http://proxy.company.com:8080' }]]);
    assert.match(desc('Proxy'), /uses the proxy below except for listed exceptions/i);

    await type(input('Exceptions'), 'localhost, *.company.local');
    await blur(input('Exceptions'));
    await settle();
    assert.deepEqual(calls.at(-1), ['setNetworkProxy', [{ exceptions: 'localhost, *.company.local' }]]);
  });
});
