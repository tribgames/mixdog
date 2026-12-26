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
const { NetworkProxyGroup, preloadNetworkProxy, routeDescription } = await import('./network-proxy-settings.tsx');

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

test('the page opens on the settings read before it, so the groups below stay where they are', async () => {
  reset({ route: route({ via: 'system', proxy: 'proxy.corp.local:8080' }) });
  const bridge = window.mixdogDesktop;
  window.mixdogDesktop = { invokeCapability: bridge.invokeCapability };
  const root = createRoot(document.getElementById('root'));
  try {
    await preloadNetworkProxy();
    act(() => root.render(React.createElement(NetworkProxyGroup, { active: true })));
    assert.match(desc('Proxy'), /proxy\.corp\.local:8080/, 'in the first commit');
    await settle();
    await choose('off');
    await settle();
    await act(async () => root.render(null));
    act(() => root.render(React.createElement(NetworkProxyGroup, { active: true })));
    assert.equal(select().textContent, LABELS.off, 'a later visit opens on what was saved');
    await settle();
  } finally {
    await act(async () => root.unmount());
    window.mixdogDesktop = bridge;
  }
});

test('system mode shows one proxy row naming the route in effect, with the three choices', async () => {
  reset({ route: route({ via: 'system', proxy: 'proxy.corp.local:8080' }) });
  await mounted(async () => {
    assert.equal(select().textContent, LABELS.system);
    await act(async () => select().click());
    assert.deepEqual(
      options().map((option) => option.textContent),
      Object.values(LABELS)
    );
    await act(async () => select().click());
    assert.match(desc('Proxy'), /Windows proxy proxy\.corp\.local:8080/);
    assert.equal(row('Proxy address'), undefined, 'the manual rows stay hidden');
    assert.equal(row('Exceptions'), undefined);
    assert.ok(row('Check connection'));
  });
});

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

test('exceptions saved before any address keep the chosen Manual rows open', async () => {
  reset({});
  await mounted(async () => {
    await choose('manual');
    await type(input('Exceptions'), 'localhost, *.corp.local');
    await blur(input('Exceptions'));
    await settle();
    assert.deepEqual(calls.at(-1), ['setNetworkProxy', [{ exceptions: 'localhost, *.corp.local' }]]);
    assert.equal(host.mode, 'system', 'the saved mode is unchanged until an address is saved');
    assert.equal(select().textContent, LABELS.manual);
    assert.ok(input('Proxy address'), 'the address row is still there to fill in');
    assert.equal(input('Exceptions').value, 'localhost, *.corp.local');
  });
});

test('off names what it ignores, and leaving manual hides its rows', async () => {
  reset({
    mode: 'manual',
    url: 'http://proxy.company.com:8080',
    route: route({ via: 'manual', proxy: 'proxy.company.com:8080' }),
  });
  await mounted(async () => {
    assert.ok(input('Proxy address'));
    host.route = route({ via: 'off', ignored: { system: true, env: ['HTTPS_PROXY'] } });
    await choose('off');
    await settle();
    assert.deepEqual(calls.at(-1), ['setNetworkProxy', [{ mode: 'off' }]]);
    assert.match(desc('Proxy'), /Connecting directly, without a proxy\. Ignoring Windows proxy and HTTPS_PROXY\./);
    assert.equal(row('Proxy address'), undefined);
  });
});

test('routeDescription distinguishes a proxy variable, a direct route, and a manual exception', () => {
  assert.match(routeDescription('system', route({ via: 'env', proxy: 'p:1', envVar: 'ALL_PROXY' })), /p:1.*ALL_PROXY/);
  assert.match(routeDescription('system', route({ noProxyAll: true })), /NO_PROXY.*\*/);
  assert.match(routeDescription('system', route()), /current destination connects directly/i);
  assert.match(routeDescription('manual', route({ via: 'direct' })), /matches an exception.*direct/);
  assert.match(routeDescription('manual', route({ error: 'no-address' })), /Enter a proxy address/);
});

test('the connection check shows its result and latency in the row, and a failure offers another try', async () => {
  reset({ route: route({ via: 'system', proxy: 'proxy.corp.local:8080' }) });
  await mounted(async () => {
    assert.match(desc('Check connection'), /Tries to connect to api\.openai\.com/);
    const button = row('Check connection').querySelector('button');
    nextCheck = {
      ok: true,
      ms: 182,
      origin: 'https://api.openai.com',
      status: 401,
      route: route({ via: 'system', proxy: 'proxy.corp.local:8080' }),
    };
    await act(async () => button.click());
    await settle();
    assert.match(desc('Check connection'), /Connected\. It took 182ms to reach api\.openai\.com through the proxy\./);

    nextCheck = {
      ok: false,
      ms: 9,
      origin: 'https://api.openai.com',
      code: 'ECONNREFUSED',
      route: route({ via: 'manual', proxy: 'proxy.corp.local:8080' }),
    };
    await act(async () => button.click());
    await settle();
    assert.match(desc('Check connection'), /api\.openai\.com through proxy\.corp\.local:8080 \(ECONNREFUSED\)/);
    assert.equal(button.textContent, 'Check again');
    assert.deepEqual(calls.at(-1), ['testNetworkProxy', []]);
  });
});
