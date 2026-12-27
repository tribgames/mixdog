import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from '../test-support/test-dom.mjs';

import { getUsageDashboardSnapshot, refreshUsageDashboard } from '../usage-dashboard-store.ts';
import { useOAuthUsageRefresh } from './use-oauth-usage-refresh.ts';
import { OAuthControl } from './provider-panel.tsx';

globalThis.IS_REACT_ACT_ENVIRONMENT = true;

function dashboard(account) {
  return { rows: [{ id: 'openai-oauth', account, authenticated: true }] };
}

function harness(t) {
  const { dom } = installTestDom(null, {
    html: '<!doctype html><html><body><main></main></body></html>',
    jsdom: {
      url: 'https://mixdog.test/',
    },
    expose: ['HTMLElement'],
    actEnvironment: false,
  });
  const root = createRoot(document.querySelector('main'));
  t.after(async () => {
    await act(async () => root.unmount());
    dom.window.close();
  });
  return async (element) => act(async () => root.render(element));
}

function Probe(props) {
  useOAuthUsageRefresh(props.api, props.flowId, props.state);
  return null;
}

test('OAuth refresh supersedes in-flight usage from before reauthentication', async (t) => {
  const render = harness(t);
  const old = Promise.withResolvers();
  const fresh = Promise.withResolvers();
  let calls = 0;
  const api = {
    invokeCapability() {
      calls += 1;
      return calls === 1 ? old.promise : fresh.promise;
    },
  };
  const oldRequest = refreshUsageDashboard(api, { force: true });
  await render(React.createElement(Probe, { api, flowId: 'new-login', state: 'complete' }));
  assert.equal(calls, 2);
  await act(async () => fresh.resolve({ value: dashboard('new') }));
  old.resolve({ value: dashboard('old') });
  await oldRequest;
  assert.equal(getUsageDashboardSnapshot().dashboard.rows[0].account, 'new');
  const stored = JSON.parse(window.localStorage.getItem('mixdog.desktop.sidebar-usage.v1'));
  assert.equal(stored.rows[0].account, 'new');
});

test('OAuthControl completes without waiting for usage, and usage failure does not become auth failure', async (t) => {
  const render = harness(t);
  const usage = Promise.withResolvers();
  let rejectUsage;
  const failed = new Promise((_, reject) => {
    rejectUsage = reject;
  });
  let calls = 0;
  let completed = 0;
  const api = {
    invokeCapability() {
      calls += 1;
      return usage.promise.then(() => failed);
    },
  };
  const run = async (capability) => {
    if (capability === 'beginOAuthProviderLogin') return { flowId: 'login', state: 'complete' };
    if (capability === 'getProviderSetup') return { oauth: [] };
    throw new Error(`Unexpected capability: ${capability}`);
  };
  await render(
    React.createElement(OAuthControl, {
      api,
      provider: { id: 'openai-oauth', authenticated: true },
      disabled: false,
      run,
      onComplete: () => {
        completed += 1;
      },
    })
  );
  await act(async () => document.querySelector('button').click());
  assert.equal(calls, 1);
  assert.equal(completed, 1);
  assert.equal(document.querySelector('[role="dialog"]'), null);
  await act(async () => {
    usage.resolve();
    rejectUsage(new Error('Usage unavailable'));
  });
  assert.equal(completed, 1);
  assert.equal(calls, 1);
  assert.equal(document.querySelector('[role="alert"]'), null);
});
