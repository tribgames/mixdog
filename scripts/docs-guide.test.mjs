// @test-input ../docs/guide/
// @test-input ../src/defaults/skills/
// @test-input ../apps/desktop/src/renderer/app-workspace-shortcuts.ts
// @test-input ../apps/desktop/src/renderer/skill-presentation.ts
// @test-input ../apps/desktop/src/renderer/settings/capability-panels.tsx
// @test-input ../apps/desktop/src/renderer/settings/built-in-feature-registry.ts
// @test-input ../apps/desktop/src/renderer/locales/ko.json
// @test-input ../native/core/crates/mixdog-launch/src/help.txt
// @test-input ../benchmarks/terminal-bench-2.1/records/index.json
import assert from 'node:assert/strict';
import { existsSync, readdirSync, readFileSync } from 'node:fs';
import { test } from 'node:test';

import { fillLists, GUIDE_LANGUAGES, guidePages, readGuide } from './docs-guide.mjs';

const guide = (path) => new URL(`../docs/guide/${path}`, import.meta.url);
const pages = JSON.parse(readFileSync(guide('nav.json'), 'utf8')).flatMap((section) => section.pages);

// What both languages of a page share: the order of its parts, its pictures and its links.
const outline = (markdown) =>
  [...markdown.matchAll(/^(#{1,3}) |^(```|- |\d+\. |\||> )|\]\((?!#)([^)#\s]+)|<!-- (list:[\w-]+|filter|tabs)/gm)]
    .map(([, heading, block, link, mark]) => heading || block || link || mark)
    .map((part) => part.replace('https://mixdog.ai/ko/', 'https://mixdog.ai/'));

test('the lists of the user guide say what the app does (node scripts/docs-guide.mjs rewrites them)', () => {
  for (const lang of GUIDE_LANGUAGES) {
    for (const file of guidePages(lang)) {
      const page = readGuide(lang, file);
      assert.equal(page, fillLists(page, lang), `docs/guide/${lang}/${file}`);
    }
  }
});

test('every page of the user guide is listed, translated part by part, and links to files that exist', () => {
  for (const lang of GUIDE_LANGUAGES) {
    assert.deepEqual(guidePages(lang).sort(), pages.map((page) => `${page}.md`).sort(), lang);
  }
  const used = new Set();
  for (const page of pages) {
    const [english, korean] = GUIDE_LANGUAGES.map((lang) => outline(readGuide(lang, `${page}.md`)));
    assert.deepEqual(korean, english, page);
    for (const link of english.filter((part) => /\.(md|webp)$/.test(part) && !part.startsWith('https:'))) {
      assert.ok(existsSync(guide(`en/${link}`)), `${page}.md: ${link}`);
      used.add(link.replace('../images/', ''));
    }
  }
  assert.deepEqual(
    readdirSync(guide('images/')).filter((image) => !used.has(image)),
    [],
    'pictures no page shows'
  );
});
