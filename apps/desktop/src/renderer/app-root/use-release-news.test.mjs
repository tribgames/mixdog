import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from '../test-support/test-dom.mjs';

const { window, document } = installTestDom(null, {
  expose: ['navigator', 'Element', 'HTMLElement', 'Node', 'Event', 'CustomEvent', 'KeyboardEvent', 'MutationObserver'],
  globals: { getComputedStyle: (...asked) => window.getComputedStyle(...asked) },
});
window.matchMedia ??= () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
const NOTES = `## v7.2.0 - 2026-10-19

<!-- release banner
title: The statistics
text: What they are about.
open: site:stats
-->

- Notes.

## v7.1.0 - 2026-10-12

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

const inPopup = (label) =>
  [...document.querySelectorAll('button')].find(
    (button) => button.textContent === label || button.getAttribute('aria-label') === label
  );
/** The version last seen, and whether the popup stands. */
const state = () => [
  window.localStorage.getItem(SEEN_VERSION_KEY),
  Boolean(document.querySelector('.release-news')) && !document.querySelector('[data-leaving]'),
];

/** The popup of `version`, after the update from 7.0.0, whose button says `label`. */
async function launch(t, version, label, openExternal) {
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
  const up = () => inPopup(label);
  for (let i = 0; i < 400 && !up(); i += 1) await act(async () => new Promise((resolve) => setTimeout(resolve, 5)));
  return noted;
}

for (const [what, version, label, address] of [
  ['a post', '7.1.0', 'Read the post', 'https://mixdog.ai/blog/orchestration-models/'],
  ['the statistics page', '7.2.0', 'Go there', 'https://mixdog.ai/stats/'],
])
  test(`${what} opens within the click, once, and the popup leaves as seen`, async (t) => {
    const opened = [];
    const noted = await launch(t, version, label, async (url) => void opened.push(url));
    let within;
    await act(async () => {
      inPopup(label).click();
      within = [...opened];
    });
    await act(async () => inPopup(label)?.click());
    assert.deepEqual([within, opened, state()], [[address], [address], [version, false]]);
    assert.deepEqual(noted, [['releaseSeen', version]]);
  });
