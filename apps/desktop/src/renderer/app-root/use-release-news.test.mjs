import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from '../test-support/test-dom.mjs';

const { window, document } = installTestDom(null, {
  expose: ['navigator', 'Element', 'HTMLElement', 'Node', 'Event', 'CustomEvent', 'KeyboardEvent', 'MutationObserver'],
  globals: { getComputedStyle: (...asked) => window.getComputedStyle(...asked) },
});
window.matchMedia ??= () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
const NOTES = `## v7.1.0 - 2026-10-12

<!-- release banner
title: A post
text: What it is about.
open: blog:orchestration-models
-->

- Notes.
`;
const page = {
  version: '',
  changelog: { en: `data:text/javascript,${encodeURIComponent(`export default ${JSON.stringify(NOTES)};`)}` },
  pictures: { 'release-default.png': 'assets/changelog/release-default.png' },
};
globalThis.mixdogAppMeta = page;
const { createRoot } = await import('react-dom/client');
const { SEEN_VERSION_KEY } = await import('../settings/whats-new.ts');
const { useReleaseNews } = await import('./use-release-news.tsx');

test.after(() => window.close());

const ADDRESS = 'https://mixdog.ai/blog/orchestration-models/';
const inPopup = (label) =>
  [...document.querySelectorAll('button')].find(
    (button) => button.textContent === label || button.getAttribute('aria-label') === label
  );
/** The version last seen, and whether the popup stands. */
const state = () => [
  window.localStorage.getItem(SEEN_VERSION_KEY),
  Boolean(document.querySelector('.release-news')) && !document.querySelector('[data-leaving]'),
];

/** The popup of `version`, after the update from 7.0.0. */
async function launch(t, version, openExternal) {
  page.version = version;
  window.localStorage.setItem(SEEN_VERSION_KEY, '7.0.0');
  const noted = [];
  window.mixdogDesktop = { openExternal, noteShownOnce: async (...fact) => void noted.push(fact) };
  function Probe() {
    return useReleaseNews({
      panelOpen: true,
      openPanel() {},
      place: '',
      settingsOpen: false,
      onboardingActive: false,
      openSettings() {},
      cancelSettingsOpen() {},
      ways: {},
      focusComposer() {},
    }).popups;
  }
  const root = createRoot(document.body.appendChild(document.createElement('div')));
  t.after(() => act(async () => root.unmount()));
  await act(async () => root.render(React.createElement(Probe)));
  const up = () => inPopup('Read the post');
  for (let i = 0; i < 400 && !up(); i += 1) await act(async () => new Promise((resolve) => setTimeout(resolve, 5)));
  return noted;
}

test('a post opens within the click, once, and the popup leaves as seen', async (t) => {
  const opened = [];
  const noted = await launch(t, '7.1.0', async (url) => void opened.push(url));
  let within;
  await act(async () => {
    inPopup('Read the post').click();
    within = [...opened];
  });
  await act(async () => inPopup('Read the post')?.click());
  assert.deepEqual([within, opened, state()], [[ADDRESS], [ADDRESS], ['7.1.0', false]]);
  assert.deepEqual(noted, [['releaseSeen', '7.1.0']]);
});
