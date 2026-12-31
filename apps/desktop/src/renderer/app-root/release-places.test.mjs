import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { checkBanners } from '../../../../../scripts/check-changelog-locales.mjs';
import { installTestDom } from '../test-support/test-dom.mjs';

const { window, document } = installTestDom(null, { expose: ['navigator', 'Element', 'HTMLElement', 'Node'] });
window.matchMedia ??= () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
const { createRoot } = await import('react-dom/client');
const { default: i18next } = await import('../i18n.ts');
const { useReleasePlaces } = await import('./release-places.ts');

test.after(() => window.close());

const NOT_POSTS = ['blog:', 'blog:Upper', 'blog:a/../../b', 'blog:a--b', 'blog:https://example.com', 'post:a'];

test('a post opens in the default browser, in Korean for an app in Korean, else in English; no other form does', async (t) => {
  const opened = [];
  window.mixdogDesktop = { openExternal: async (url) => void opened.push(url) };
  let wayTo;
  function Probe() {
    wayTo = useReleasePlaces({}, () => {});
    return null;
  }
  const root = createRoot(document.body.appendChild(document.createElement('div')));
  t.after(async () => {
    await act(async () => root.unmount());
    await i18next.changeLanguage('en');
  });
  await act(async () => root.render(React.createElement(Probe)));
  for (const language of ['ko', 'ja', 'en']) {
    await i18next.changeLanguage(language);
    wayTo('blog:orchestration-models')();
  }
  assert.deepEqual(opened, [
    'https://mixdog.ai/ko/blog/orchestration-models/',
    'https://mixdog.ai/blog/orchestration-models/',
    'https://mixdog.ai/blog/orchestration-models/',
  ]);
  for (const open of NOT_POSTS) assert.equal(wayTo(open), null, open);
});

test('the changelog check takes a post and names a form the app would not open', () => {
  const check = (open) =>
    checkBanners(
      `# Changelog\n\n## Unreleased\n\n<!-- release banner\ntitle: A post\ntext: What it is about.\nopen: ${open}\n-->\n\n- Notes.\n`,
      { includeUnreleased: true, readPicture: () => undefined }
    );
  assert.deepEqual(check('blog:orchestration-models'), []);
  for (const open of NOT_POSTS) assert.match(check(open).join('\n'), /item 1: unknown shortcut .*blog:<slug>/, open);
});
