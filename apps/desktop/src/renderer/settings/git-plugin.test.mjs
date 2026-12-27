import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from '../test-support/test-dom.mjs';

installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: ['HTMLElement', 'CustomEvent', 'navigator'],
});
window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
window.HTMLElement.prototype.attachEvent = () => {};
window.HTMLElement.prototype.detachEvent = () => {};
window.mixdogDesktop = { setTitleBarDimmed() {}, rendererDiagnostic() {} };
const { BuiltInFeaturesPanel } = await import('./built-in-features-panel.tsx');

test('Git & GitHub detail retains the saved account without identity writes', async () => {
  const changes = [];
  const api = {
    readSettings: async () => ({}),
    gitCliStatus: async () => ({ installed: true, version: '2.50' }),
    githubCliStatus: async () => ({ installed: true, authenticated: true, login: 'owner', version: '2.81' }),
    githubCliAccount: async () => ({ login: 'owner', name: 'Saved Owner', email: 'saved@example.com' }),
    gitGlobalConfig: async () => ({ name: 'Manual identity', email: 'manual@example.com' }),
    setGitGlobalConfig: async (...args) => {
      changes.push(args);
    },
    githubCliLoginStart: async () => {
      changes.push('login');
    },
  };
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  try {
    await act(async () =>
      root.render(
        React.createElement(BuiltInFeaturesPanel, {
          api,
          data: { toolModules: { git: { installed: true, enabled: true } }, skills: { skills: [] } },
          snapshot: null,
          pending: '',
          run: async () => ({}),
          initialFeature: 'git',
        })
      )
    );
    const dialog = document.querySelector('[data-feature-id="git"]');
    assert.ok(dialog);
    assert.match(dialog.textContent, /Git & GitHub/);
    assert.match(dialog.textContent, /saved@example.com/);
    assert.deepEqual(changes, []);
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

test('Git card on a gh-only machine shows a working switch (not Install) and the localized local-git reason note', async () => {
  const api = {
    readSettings: async () => ({}),
    invokeCapability: async () => ({ value: {} }),
    gitCliStatus: async () => ({ installed: false }),
    githubCliStatus: async () => ({ installed: true, authenticated: true, login: 'owner', version: '2.81' }),
    githubCliAccount: async () => ({ login: 'owner', name: 'Saved Owner', email: 'saved@example.com' }),
    gitGlobalConfig: async () => ({ name: 'Saved Owner', email: 'saved@example.com' }),
  };
  const calls = [];
  const run = async (capability, args, _key, _refresh, _silent, errorMode) => {
    calls.push({ capability, args, errorMode });
    const nextEnabled = args[1];
    return {
      git: {
        installed: true,
        enabled: nextEnabled,
        localGitAvailable: false,
        localGitUnavailableCode: 'notFound',
        localGitUnavailableReason: 'Git executable was not found on PATH; the local git tool is unavailable.',
      },
    };
  };
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  const initialData = {
    toolModules: {
      git: {
        installed: true,
        enabled: true,
        localGitAvailable: false,
        localGitUnavailableCode: 'notFound',
        localGitUnavailableReason: 'Git executable was not found on PATH; the local git tool is unavailable.',
      },
    },
    skills: { skills: [] },
  };
  try {
    // List view: card follows saved preference instead of saying "Not installed".
    await act(async () =>
      root.render(
        React.createElement(BuiltInFeaturesPanel, {
          api,
          data: initialData,
          snapshot: null,
          pending: '',
          run,
        })
      )
    );
    const row = document.querySelector('[data-built-in-feature="git"]');
    assert.ok(row);
    assert.doesNotMatch(row.textContent, /Not installed/);

    // Open detail view: shows a working switch (not Install) and the localized note.
    await act(async () => {
      row.click();
    });
    const dialog = document.querySelector('[data-feature-id="git"]');
    assert.ok(dialog);
    const toggle = dialog.querySelector('input[type="checkbox"]');
    assert.ok(toggle, 'gh-only card must render the switch, not Install');
    assert.equal(toggle.checked, true);
    assert.equal(dialog.querySelector('button[aria-label="Install Git & GitHub"]'), null);
    assert.match(dialog.textContent, /Git was not found on PATH\. Local Git and worktrees are unavailable\./);
    assert.doesNotMatch(dialog.textContent, /The setting could not be saved/);

    // Turning Git & GitHub off works on a gh-only machine.
    await act(async () => {
      toggle.click();
    });
    assert.equal(calls.length, 1);
    assert.equal(calls[0].capability, 'setBuiltinToolEnabled');
    assert.deepEqual(calls[0].args, ['git', false]);
    assert.equal(calls[0].errorMode, 'throw');
    assert.equal(dialog.querySelector('input[type="checkbox"]').checked, false);
    assert.match(row.textContent, /Disabled/);
    // Off, the card reads Disabled and drops the missing-Git note.
    assert.doesNotMatch(dialog.textContent, /Git was not found on PATH/);
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});
