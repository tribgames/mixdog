import assert from 'node:assert/strict';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { build } from './test-support/cached-build.mjs';
import puppeteer from 'puppeteer-core';
import { launchPuppeteerBrowser } from '../../../../src/runtime/shared/browser-launch.mjs';

const resolveDir = fileURLToPath(new URL('.', import.meta.url));
const loader = { '.woff': 'dataurl', '.woff2': 'dataurl', '.ttf': 'dataurl', '.svg': 'dataurl' };
const LANGUAGES = ['en', 'ko', 'de', 'ru', 'es', 'fr', 'it', 'ja', 'pt-BR', 'vi', 'zh-CN', 'zh-TW'];

// The banner in the composer region as the dock lays it out, in a language the test picks.
const HARNESS = `
  import { flushSync } from 'react-dom';
  import { createRoot } from 'react-dom/client';
  import i18next, { t } from './i18n.ts';
  import { ComposerQuotaCard } from './ComposerQuotaCard';
  import ko from './locales/ko.json';
  import de from './locales/de.json';
  import ru from './locales/ru.json';
  import es from './locales/es.json';
  import fr from './locales/fr.json';
  import it from './locales/it.json';
  import ja from './locales/ja.json';
  import ptBR from './locales/pt-BR.json';
  import vi from './locales/vi.json';
  import zhCN from './locales/zh-CN.json';
  import zhTW from './locales/zh-TW.json';

  const CATALOGS = { ko, de, ru, es, fr, it, ja, 'pt-BR': ptBR, vi, 'zh-CN': zhCN, 'zh-TW': zhTW };
  window.setLanguage = async (language) => {
    if (language !== 'en') i18next.addResourceBundle(language, 'translation', CATALOGS[language], true, true);
    await i18next.changeLanguage(language);
  };
  window.capTitles = (percent) => ({
    full: t('Reached the usage cap you set ({{percent}}%)', { percent }),
    short: t('Usage cap ({{percent}}%) reached', { percent }),
  });
  let root = null;
  window.mountCard = (card) => {
    if (root) root.unmount();
    root = createRoot(document.getElementById('root'));
    flushSync(() => root.render(
      <div className="conversation">
        <div className="composer-region">
          <ComposerQuotaCard card={{ ...card, onToggleResume() {} }} />
          <form className="composer" />
        </div>
      </div>
    ));
  };
  // What the banner shows, and every part that does not stand whole inside it and the composer's width.
  window.readCard = () => {
    const card = document.querySelector('.composer-quota-card');
    const region = document.querySelector('.composer').getBoundingClientRect();
    const box = card.getBoundingClientRect();
    const cut = [];
    if (box.left < region.left - 0.5 || box.right > region.right + 0.5) cut.push('banner past the composer');
    const parts = [...card.querySelectorAll('.composer-quota-card-icon, .composer-quota-card-title, .composer-quota-card-reset, .composer-quota-card-resume')];
    const boxes = parts.map((part) => part.getBoundingClientRect());
    parts.forEach((part, index) => {
      const name = part.getAttribute('class').split(' ').at(-1);
      const rect = boxes[index];
      if (rect.left < box.left - 0.5 || rect.right > box.right + 0.5 || rect.bottom > box.bottom + 0.5) cut.push(name + ' past the banner');
      if (!(part instanceof SVGElement) && part.scrollWidth > part.clientWidth) cut.push(name + ' cut');
      for (const other of boxes.slice(index + 1)) {
        const apart = other.left >= rect.right - 0.5 || other.right <= rect.left + 0.5 || other.top >= rect.bottom - 0.5 || other.bottom <= rect.top + 0.5;
        if (!apart) cut.push(name + ' overlapped');
      }
    });
    const icon = card.querySelector('.composer-quota-card-icon').getBoundingClientRect();
    const heading = card.querySelector('.composer-quota-card-title');
    if (icon.bottom <= heading.getBoundingClientRect().top + 0.5) cut.push('icon on a line of its own');
    const row = card.querySelector('.composer-quota-card-text');
    return {
      title: heading.textContent,
      cut,
      // The title's whole width, and how much of the conversation's width is not the text block's (a title fits alone
      // at titleWidth + chrome).
      titleWidth: heading.scrollWidth,
      chrome: document.querySelector('.conversation').clientWidth - row.clientWidth,
    };
  };
  // The conversation's width in px, or null for the window's.
  window.setConversationWidth = (width) => {
    document.querySelector('.conversation').style.width = width === null ? '' : width + 'px';
  };
`;

async function openFixture(t) {
  const [bundle, styles] = await Promise.all([
    build({
      stdin: { resolveDir, loader: 'tsx', contents: HARNESS },
      outfile: 'composer-quota-card-layout.js',
      bundle: true,
      write: false,
      format: 'iife',
      jsx: 'automatic',
      define: { 'process.env.NODE_ENV': '"production"', 'import.meta.url': '"http://localhost/renderer/"' },
      loader,
      plugins: [
        {
          name: 'worker-stub',
          setup(builder) {
            builder.onResolve({ filter: /\?worker$/ }, (args) => ({ path: args.path, namespace: 'worker-stub' }));
            builder.onLoad({ filter: /.*/, namespace: 'worker-stub' }, () => ({
              contents: 'export default class {};',
              loader: 'js',
            }));
          },
        },
      ],
    }),
    build({
      stdin: {
        resolveDir,
        loader: 'css',
        contents:
          '@import "./font-faces.css"; @import "./ui/tokens.css"; @import "./styles.css"; @import "./desktop.css";',
      },
      outfile: 'composer-quota-card-layout.css',
      bundle: true,
      write: false,
      loader,
    }),
  ]);
  const browser = await launchPuppeteerBrowser(puppeteer, {
    ...(process.env.CHROME_PATH ? { executablePath: process.env.CHROME_PATH } : { channel: 'chrome' }),
    headless: true,
  });
  t.after(() => browser.close());
  const page = await browser.newPage();
  const errors = [];
  page.on('pageerror', (error) => errors.push(error.stack.split('\n').slice(0, 4).join(' <- ')));
  await page.setContent(
    '<!doctype html><html data-mixdog-mobile-tabs=""><body style="margin:0"><div id="root"></div></body></html>'
  );
  const css = bundle.outputFiles.find((file) => file.path.endsWith('.css'));
  if (css) await page.addStyleTag({ content: css.text });
  await page.addStyleTag({ content: styles.outputFiles[0].text });
  await page.addScriptTag({ content: 'window.process = { env: {}, platform: "win32", argv: [], versions: {} };' });
  await page.addScriptTag({ content: bundle.outputFiles.find((file) => file.path.endsWith('.js')).text });
  await page.evaluate(() => document.fonts.ready);
  assert.deepEqual(errors, [], 'the fixture loads');
  return page;
}

/** The banner after its measures settle: the row is observed, and a title swap measures again. */
const settled = (page) =>
  page.evaluate(
    () =>
      new Promise((resolve) => {
        let frames = 4;
        const next = () => (frames-- ? requestAnimationFrame(next) : resolve(window.readCard()));
        requestAnimationFrame(next);
      })
  );

test('the usage-cap banner fits a 320px phone composer in every language, its title short only when the whole one has no room', async (t) => {
  const page = await openFixture(t);
  // A reset a day away reads the longest: a dated time on the button and days in the countdown.
  const card = {
    hold: { kind: 'cap', percent: 80 },
    resetAt: Date.now() + (26 * 60 + 15) * 60_000,
    otherAccount: false,
    reserved: false,
    busy: false,
  };
  const problems = [];
  for (const language of LANGUAGES) {
    await page.evaluate((next) => window.setLanguage(next), language);
    const titles = await page.evaluate(() => window.capTitles(80));
    for (const width of [320, 1200]) {
      await page.setViewport({ width, height: 800 });
      await page.evaluate((next) => window.mountCard(next), card);
      const shown = await settled(page);
      for (const part of shown.cut) problems.push(`${language} ${width}px: ${part}`);
      // A phone's composer has no line that holds a whole title with its reset and resume in any language.
      const expected = width === 1200 ? titles.full : titles.short;
      if (shown.title !== expected) problems.push(`${language} ${width}px: "${shown.title}", not "${expected}"`);
    }
    // Narrowed in place, then widened again: the row's own measure chooses each time.
    await page.setViewport({ width: 320, height: 800 });
    const narrowed = await settled(page);
    await page.setViewport({ width: 1200, height: 800 });
    const widened = await settled(page);
    if (narrowed.cut.length) problems.push(`${language} narrowed: ${narrowed.cut.join(', ')}`);
    if (narrowed.title !== titles.short) problems.push(`${language} narrowed: "${narrowed.title}"`);
    if (widened.title !== titles.full) problems.push(`${language} widened: "${widened.title}"`);
  }
  assert.deepEqual(problems, []);
});

test('a usage-cap banner with no known reset keeps its icon beside the title where the whole title fits only alone', async (t) => {
  const page = await openFixture(t);
  // No reset: no countdown and no Resume, the title and its icon have the line to themselves.
  const card = { hold: { kind: 'cap', percent: 80 }, resetAt: null, otherAccount: false, reserved: false, busy: false };
  const problems = [];
  for (const language of LANGUAGES) {
    await page.evaluate((next) => window.setLanguage(next), language);
    const titles = await page.evaluate(() => window.capTitles(80));
    await page.setViewport({ width: 1200, height: 800 });
    await page.evaluate((next) => window.mountCard(next), card);
    const wide = await settled(page);
    if (wide.title !== titles.full) problems.push(`${language} 1200px: "${wide.title}"`);
    // The conversation narrowed (a split pane) so the whole title fits alone with the guidance's gap (6px) after it,
    // but not beside its icon (16px and an 8px gap).
    const width = wide.titleWidth + wide.chrome + 10;
    await page.evaluate((next) => window.setConversationWidth(next), width);
    const tight = await settled(page);
    for (const part of tight.cut) problems.push(`${language} ${width}px: ${part}`);
    if (tight.title !== titles.short) problems.push(`${language} ${width}px: "${tight.title}", not "${titles.short}"`);
    await page.evaluate(() => window.setConversationWidth(null));
    const widened = await settled(page);
    if (widened.title !== titles.full) problems.push(`${language} widened: "${widened.title}"`);
  }
  assert.deepEqual(problems, []);
});
