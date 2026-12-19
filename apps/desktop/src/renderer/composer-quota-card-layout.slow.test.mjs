import assert from 'node:assert/strict';
import test, { after } from 'node:test';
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
  import { setTimeFormat } from './time-format-preference';
  window.setTimeFormat = setTimeFormat;
  window.resumeLabels = (time) => [t('Resume at {{time}}', { time }), t('Resume')];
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
  window.mountCard = ({ resumeNow, ...card }) => {
    if (root) root.unmount();
    root = createRoot(document.getElementById('root'));
    flushSync(() => root.render(
      <div className="conversation">
        <div className="composer-region">
          <ComposerQuotaCard card={{ ...card, onToggleResume() {}, onResume: resumeNow ? () => {} : undefined }} />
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
    const head = card.querySelector('.composer-quota-card-head');
    const heading = card.querySelector('.composer-quota-card-title');
    const reset = card.querySelector('.composer-quota-card-reset');
    const resetSep = card.querySelector('.composer-quota-card-reset-sep');
    if (icon.bottom <= heading.getBoundingClientRect().top + 0.5) cut.push('icon on a line of its own');
    const row = card.querySelector('.composer-quota-card-text');
    const headBox = head.getBoundingClientRect();
    const resetBox = reset ? reset.getBoundingClientRect() : null;
    const cardStyle = getComputedStyle(card);
    const cardInnerWidth =
      card.clientWidth - (Number.parseFloat(cardStyle.paddingLeft) || 0) - (Number.parseFloat(cardStyle.paddingRight) || 0);
    return {
      title: heading.textContent,
      cut,
      // The title's whole width, and how much of the conversation's width is not the text block's (a title fits alone
      // at titleWidth + chrome).
      titleWidth: heading.scrollWidth,
      chrome: document.querySelector('.conversation').clientWidth - row.clientWidth,
      cardInnerChrome: document.querySelector('.conversation').clientWidth - cardInnerWidth,
      resetWrapped: Boolean(resetBox && resetBox.height > 0 && resetBox.top >= headBox.bottom - 0.5),
      resetAttr: card.dataset.resetWrapped ?? null,
      resetSepDisplay: resetSep ? getComputedStyle(resetSep).display : null,
      resetLeftDelta: resetBox ? Math.abs(resetBox.left - headBox.left) : 0,
      resetSepWidth: resetSep ? resetSep.getBoundingClientRect().width : 0,
      headResetWidth: resetBox ? resetBox.right - headBox.left : 0,
    };
  };
  // The conversation's width in px, or null for the window's.
  window.setConversationWidth = (width) => {
    document.querySelector('.conversation').style.width = width === null ? '' : width + 'px';
  };
  window.setUiScale = (scale) => {
    if (scale === null) document.documentElement.style.removeProperty('--mx-ui-scale');
    else document.documentElement.style.setProperty('--mx-ui-scale', String(scale));
  };
  // Counts attribute flips on the quota card over several animation frames to catch layout oscillation.
  window.watchStability = (frames = 6) =>
    new Promise((resolve) => {
      const card = document.querySelector('.composer-quota-card');
      let flips = 0;
      const observer = new MutationObserver(() => {
        flips += 1;
      });
      observer.observe(card, { attributes: true, attributeFilter: ['data-reset-wrapped'] });
      let left = frames;
      const next = () => {
        if (left-- > 0) {
          requestAnimationFrame(next);
          return;
        }
        observer.disconnect();
        resolve({ flips, card: window.readCard() });
      };
      requestAnimationFrame(next);
    });
`;

// One bundle and one Chrome for the file; each test gets its own page.
let shared = null;
after(async () => {
  if (shared) await (await shared).browser.close();
});

async function openFixture(t, { phone = false } = {}) {
  shared ??= (async () => {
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
    return { bundle, styles, browser };
  })();
  const { bundle, styles, browser } = await shared;
  const page = await browser.newPage();
  t.after(() => page.close());
  const errors = [];
  page.on('pageerror', (error) => errors.push(error.stack.split('\n').slice(0, 4).join(' <- ')));
  await page.setContent(
    `<!doctype html><html${phone ? ' data-mixdog-mobile-tabs' : ''}><body style="margin:0"><div id="root"></div></body></html>`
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

test('phone quota states share a single compact row with a full touch target in every language', async (t) => {
  const page = await openFixture(t, { phone: true });
  await page.evaluate(() => {
    const now = new Date(2026, 9, 12, 13, 0).getTime();
    Date.now = () => now;
    document.getElementById('root').style.paddingTop = '8px';
  });
  const problems = [];
  for (const width of [320, 360, 412]) {
    await page.setViewport({ width, height: 800 });
    for (const language of LANGUAGES) {
      const issues = await page.evaluate(async (language) => {
        await window.setLanguage(language);
        const resetAt = Date.now() + 24 * 60_000;
        const issues = [];
        const textRange = (node) => {
          const range = document.createRange();
          range.selectNodeContents(node);
          return range;
        };
        const oneLine = (node) => {
          const rects = [...textRange(node).getClientRects()];
          return rects.length > 0 && rects.every((rect) => rect.top < rects[0].bottom && rect.bottom > rects[0].top);
        };
        for (const [name, state] of [
          ['schedule', {}],
          ['next day', { resetAt: resetAt + 86_400_000 }],
          ['cancel', { reserved: true }],
          ['later', { reserved: true, resumeAt: resetAt + 86_400_000 }],
          ['resume', { resumeNow: true }],
          ['account', { resumeNow: true, accountChanged: true }],
          ['cap', { hold: { kind: 'cap', percent: 80 }, resetAt: resetAt + 86_400_000 }],
          ['pinned', { hold: { kind: 'pinnedLimit' } }],
          ['12h reservation', { reserved: true, resumeAt: new Date(2026, 11, 28, 20, 48).getTime() }],
          ['12h cap', { hold: { kind: 'cap', percent: 80 }, resetAt: new Date(2026, 11, 28, 20, 48).getTime() }],
        ]) {
          const twelve = name.startsWith('12h');
          window.setTimeFormat(twelve ? '12h' : 'system');
          window.mountCard({ resetAt, otherAccount: false, reserved: false, busy: false, ...state });
          await document.fonts.ready;
          const { cut } = window.readCard();
          const card = document.querySelector('.composer-quota-card');
          const action = card.querySelector('button');
          const button = action.getBoundingClientRect();
          const block = card.querySelector('.composer-quota-card-text').getBoundingClientRect();
          const title = card.querySelector('.composer-quota-card-title');
          const icon = card.querySelector('.composer-quota-card-icon').getBoundingClientRect();
          const box = card.getBoundingClientRect();
          const style = getComputedStyle(card);
          const left = box.left + Number.parseFloat(style.paddingLeft);
          const right = box.right - Number.parseFloat(style.paddingRight);
          if (Math.abs(icon.left - left) > 0.5) cut.push('warning icon drifted from left inset');
          if (
            Math.abs(button.right - right) > 0.5 ||
            button.left < block.right ||
            Math.abs(button.top + button.height / 2 - icon.top - icon.height / 2) > 0.5 ||
            Math.abs(button.top + button.height / 2 - block.top - block.height / 2) > 0.5
          ) {
            cut.push('action not alongside the text at the right edge');
          }
          if (box.height !== 42 || button.height !== 30) cut.push(`card/action heights ${box.height}/${button.height}`);
          const center = button.top + button.height / 2;
          for (const dy of [-21.5, 21.5]) {
            const hit = document.elementFromPoint(button.left + button.width / 2, center + dy);
            if (!action.contains(hit)) cut.push(`action misses touch at ${dy}`);
          }
          if (!action.textContent.trim() || !oneLine(action.lastChild)) cut.push('action label not one line');
          if (!oneLine(title) || card.querySelector('.composer-quota-card-reset')) cut.push('status not one line');
          if (!state.resumeNow) {
            const time = twelve
              ? `12/28 ${new Date(2026, 11, 28, 20, 48).toLocaleTimeString(language, {
                  hour: '2-digit',
                  minute: '2-digit',
                  hourCycle: 'h12',
                })}`
              : state.resetAt || state.resumeAt
                ? '10/13 13:24'
                : '13:24';
            if (!title.textContent.includes(time) && !action.textContent.includes(time)) cut.push('missing time');
            if (!state.reserved && !window.resumeLabels(time).includes(action.textContent))
              cut.push('missing resume action');
          }
          if (state.hold?.kind === 'cap' && !title.textContent.includes('80')) cut.push('missing cap');
          if (cut.length) issues.push(`${name}: ${cut.join(', ')}`);
        }
        return issues;
      }, language);
      for (const issue of issues) problems.push(`${language} ${width}px ${issue}`);
    }
  }
  assert.deepEqual(problems, []);
});

test('the usage-cap banner fits a 320px desktop composer in every language, its title short only when the whole one has no room', async (t) => {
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
      // The narrow composer has no line that holds a whole title with its reset and resume in any language.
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
    if (widened.resetWrapped) problems.push(`${language} widened: reset stayed wrapped`);
    if (widened.resetSepDisplay === 'none') problems.push(`${language} widened: reset separator stayed hidden`);
  }
  assert.deepEqual(problems, []);
});

test('the reset separator hides whenever the countdown wraps on narrow widths and returns without oscillating', async (t) => {
  const page = await openFixture(t);
  const resetAt = Date.now() + (26 * 60 + 15) * 60_000;
  const pinnedCard = {
    hold: { kind: 'pinnedLimit' },
    resetAt,
    otherAccount: false,
    reserved: false,
    busy: false,
  };
  const capCard = {
    hold: { kind: 'cap', percent: 80 },
    resetAt,
    otherAccount: false,
    reserved: false,
    busy: false,
  };
  const problems = [];
  const wrappedByWidth = { 320: new Set(), 360: new Set() };

  for (const language of LANGUAGES) {
    await page.evaluate((next) => window.setLanguage(next), language);

    // Wide desktop: reset stays on line 1 with the leading separator visible, then shrinks into the
    // exact boundary where hiding `· ` alone would otherwise pull reset back up onto line 1 and oscillate.
    await page.setViewport({ width: 1200, height: 800 });
    await page.evaluate((next) => window.mountCard(next), pinnedCard);
    const wide = await settled(page);
    if (wide.resetWrapped) problems.push(`${language} 1200px: reset wrapped on wide viewport`);
    if (wide.resetSepDisplay === 'none') problems.push(`${language} 1200px: reset separator hidden on wide viewport`);
    if (wide.resetSepWidth <= 0) problems.push(`${language} 1200px: reset separator had zero width`);

    const inlineWidth = wide.cardInnerChrome + wide.headResetWidth;
    const dangerWidth = Math.floor(inlineWidth - wide.resetSepWidth / 2);
    await page.evaluate((next) => window.setConversationWidth(next), dangerWidth);
    await settled(page);
    const { flips: dangerFlips, card: danger } = await page.evaluate(() => window.watchStability(6));
    for (const part of danger.cut) problems.push(`${language} boundary ${dangerWidth}px: ${part}`);
    if (dangerFlips > 0) problems.push(`${language} boundary ${dangerWidth}px: oscillated (${dangerFlips} flips)`);
    if (!danger.resetWrapped) problems.push(`${language} boundary ${dangerWidth}px: reset pulled back onto line 1`);
    if (danger.resetSepDisplay !== 'none') {
      problems.push(
        `${language} boundary ${dangerWidth}px: separator visible while wrapped (${danger.resetSepDisplay})`
      );
    }
    if (danger.resetLeftDelta > 0.5) {
      problems.push(`${language} boundary ${dangerWidth}px: wrapped reset misaligned by ${danger.resetLeftDelta}px`);
    }

    // Widening back restores line 1 and the visible `· ` separator.
    await page.evaluate(() => window.setConversationWidth(null));
    const restored = await settled(page);
    if (restored.resetWrapped) problems.push(`${language} restored: reset stayed wrapped`);
    if (restored.resetAttr !== null) problems.push(`${language} restored: data-reset-wrapped stayed set`);
    if (restored.resetSepDisplay === 'none') problems.push(`${language} restored: separator stayed hidden`);

    for (const [label, card] of [
      ['pinned', pinnedCard],
      ['cap', capCard],
    ]) {
      for (const width of [320, 360]) {
        await page.setViewport({ width, height: 800 });
        await page.evaluate((next) => window.mountCard(next), card);
        await settled(page);
        const { flips, card: shown } = await page.evaluate(() => window.watchStability(6));
        for (const part of shown.cut) {
          if (label === 'pinned' && part === 'composer-quota-card-title cut') continue;
          problems.push(`${language} ${label} ${width}px: ${part}`);
        }
        if (flips > 0) problems.push(`${language} ${label} ${width}px: oscillated (${flips} flips)`);
        if (shown.resetWrapped) {
          wrappedByWidth[width].add(language);
          if (shown.resetSepDisplay !== 'none') {
            problems.push(`${language} ${label} ${width}px: wrapped reset kept separator (${shown.resetSepDisplay})`);
          }
          if (shown.resetAttr !== 'true') {
            problems.push(`${language} ${label} ${width}px: missing data-reset-wrapped`);
          }
          if (shown.resetLeftDelta > 0.5) {
            problems.push(`${language} ${label} ${width}px: wrapped reset misaligned by ${shown.resetLeftDelta}px`);
          }
        } else {
          if (label === 'pinned' && width < inlineWidth - 1) {
            problems.push(
              `${language} ${label} ${width}px: failed to wrap below measured inline width (${Math.ceil(inlineWidth)}px)`
            );
          }
          if (shown.resetSepDisplay === 'none') {
            problems.push(`${language} ${label} ${width}px: unwrapped reset hid separator`);
          }
        }
      }
    }
  }

  assert.ok(wrappedByWidth[320].size > 0, 'at least one language wraps at 320px');
  assert.ok(wrappedByWidth[360].size > 0, 'at least one language wraps at 360px');
  assert.deepEqual(problems, []);
});

test('the reset separator restores at the exact first fitting width regardless of approach direction', async (t) => {
  const page = await openFixture(t);
  const pinnedCard = {
    hold: { kind: 'pinnedLimit' },
    resetAt: Date.now() + (26 * 60 + 15) * 60_000,
    otherAccount: false,
    reserved: false,
    busy: false,
  };
  const problems = [];

  for (const language of LANGUAGES) {
    await page.evaluate((next) => window.setLanguage(next), language);
    await page.setViewport({ width: 1200, height: 800 });
    await page.evaluate((next) => window.mountCard(next), pinnedCard);
    const wide = await settled(page);
    const estimate = Math.round(wide.cardInnerChrome + wide.headResetWidth);

    // Locate the exact integer conversation width where inline (from 1200px) first transitions to wrapped.
    let fitWidth = null;
    for (let w = estimate + 4; w >= estimate - 4; w--) {
      await page.evaluate(() => window.setConversationWidth(null));
      await settled(page);
      await page.evaluate((next) => window.setConversationWidth(next), w);
      const probe = await settled(page);
      if (probe.resetWrapped) {
        fitWidth = w + 1;
        break;
      }
    }
    if (fitWidth === null) {
      problems.push(`${language}: could not find wrap boundary near ${estimate}px`);
      continue;
    }

    // Arriving at fitWidth - 1 from wide wraps cleanly without oscillating, and widening by 1px restores inline.
    await page.evaluate(() => window.setConversationWidth(null));
    await settled(page);
    await page.evaluate((next) => window.setConversationWidth(next), fitWidth - 1);
    await settled(page);
    const { flips: wrapFlips, card: atWrap } = await page.evaluate(() => window.watchStability(6));
    if (wrapFlips > 0) problems.push(`${language} wide->${fitWidth - 1}px: oscillated (${wrapFlips} flips)`);
    if (!atWrap.resetWrapped || atWrap.resetSepDisplay !== 'none') {
      problems.push(`${language} wide->${fitWidth - 1}px: expected wrapped with hidden separator`);
    }

    await page.evaluate((next) => window.setConversationWidth(next), fitWidth);
    await settled(page);
    const { flips: fitFlips, card: atFit } = await page.evaluate(() => window.watchStability(6));
    if (fitFlips > 0) problems.push(`${language} ${fitWidth - 1}->${fitWidth}px: oscillated (${fitFlips} flips)`);
    if (atFit.resetWrapped || atFit.resetAttr !== null || atFit.resetSepDisplay === 'none') {
      problems.push(`${language} ${fitWidth - 1}->${fitWidth}px: stayed wrapped at first fitting width`);
    }

    // Arriving from 320px straight to fitWidth - 1 stays wrapped without oscillating, then fitWidth restores inline.
    await page.evaluate((next) => window.setConversationWidth(next), 320);
    await settled(page);
    await page.evaluate((next) => window.setConversationWidth(next), fitWidth - 1);
    await settled(page);
    const { flips: upWrapFlips, card: upAtWrap } = await page.evaluate(() => window.watchStability(6));
    if (upWrapFlips > 0) problems.push(`${language} 320->${fitWidth - 1}px: oscillated (${upWrapFlips} flips)`);
    if (!upAtWrap.resetWrapped || upAtWrap.resetSepDisplay !== 'none') {
      problems.push(`${language} 320->${fitWidth - 1}px: expected wrapped with hidden separator`);
    }

    await page.evaluate((next) => window.setConversationWidth(next), fitWidth);
    await settled(page);
    const { flips: upFitFlips, card: upAtFit } = await page.evaluate(() => window.watchStability(6));
    if (upFitFlips > 0)
      problems.push(`${language} 320->${fitWidth - 1}->${fitWidth}px: oscillated (${upFitFlips} flips)`);
    if (upAtFit.resetWrapped || upAtFit.resetAttr !== null || upAtFit.resetSepDisplay === 'none') {
      problems.push(`${language} 320->${fitWidth - 1}->${fitWidth}px: stayed wrapped at first fitting width`);
    }

    await page.evaluate(() => window.setConversationWidth(null));
  }

  assert.deepEqual(problems, []);
});

test('the reset separator re-measures cleanly after UI scale changes while wrapped', async (t) => {
  const page = await openFixture(t);
  const pinnedCard = {
    hold: { kind: 'pinnedLimit' },
    resetAt: Date.now() + (26 * 60 + 15) * 60_000,
    otherAccount: false,
    reserved: false,
    busy: false,
  };

  await page.evaluate(() => window.setLanguage('en'));
  await page.setViewport({ width: 1200, height: 800 });

  // Scenario 1: narrow to 460px at 125% UI scale (wraps), reset to 100%, then widen to 465px.
  await page.evaluate(() => window.setUiScale(1.25));
  await page.evaluate((next) => window.mountCard(next), pinnedCard);
  await settled(page);
  await page.evaluate(() => window.setConversationWidth(460));
  const scaledWrapped = await settled(page);
  assert.equal(scaledWrapped.resetWrapped, true, 'wraps at 460px under 125% UI scale');
  assert.equal(scaledWrapped.resetSepDisplay, 'none', 'hides separator while wrapped at 125% UI scale');

  await page.evaluate(() => window.setUiScale(null));
  await settled(page);
  await page.evaluate(() => window.setConversationWidth(465));
  await settled(page);
  const { flips: afterResetFlips, card: afterReset } = await page.evaluate(() => window.watchStability(6));
  assert.equal(afterResetFlips, 0, 'does not oscillate after resetting UI scale');
  assert.equal(afterReset.resetWrapped, false, 'unwraps at 465px after resetting UI scale to 100%');
  assert.equal(afterReset.resetAttr, null, 'clears data-reset-wrapped at 465px');
  assert.notEqual(afterReset.resetSepDisplay, 'none', 'restores separator at 465px');

  // Compare with a fresh mount at 465px under 100% UI scale.
  await page.evaluate((next) => window.mountCard(next), pinnedCard);
  await page.evaluate(() => window.setConversationWidth(465));
  const freshAt465 = await settled(page);
  assert.equal(freshAt465.resetWrapped, false, 'fresh mount at 465px is inline');
  assert.equal(afterReset.resetWrapped, freshAt465.resetWrapped);
  assert.equal(afterReset.resetSepDisplay, freshAt465.resetSepDisplay);

  // Scenario 2: reset UI scale from 125% to 100% while still wrapped at 360px, then widen to 100%'s first fit width.
  await page.evaluate(() => window.setConversationWidth(null));
  await page.evaluate((next) => window.mountCard(next), pinnedCard);
  const wide100 = await settled(page);
  const est100 = Math.round(wide100.cardInnerChrome + wide100.headResetWidth);
  let fit100 = null;
  for (let w = est100 + 4; w >= est100 - 4; w--) {
    await page.evaluate(() => window.setConversationWidth(null));
    await settled(page);
    await page.evaluate((next) => window.setConversationWidth(next), w);
    const probe = await settled(page);
    if (probe.resetWrapped) {
      fit100 = w + 1;
      break;
    }
  }
  assert.notEqual(fit100, null, 'found 100% UI scale exact wrap boundary');

  await page.evaluate(() => window.setConversationWidth(null));
  await page.evaluate(() => window.setUiScale(1.25));
  await page.evaluate((next) => window.mountCard(next), pinnedCard);
  await settled(page);
  await page.evaluate(() => window.setConversationWidth(360));
  const at360Scaled = await settled(page);
  assert.equal(at360Scaled.resetWrapped, true, 'wraps at 360px under 125% UI scale');

  await page.evaluate(() => window.setUiScale(null));
  await settled(page);
  const { flips: stillWrappedFlips, card: at360Unscaled } = await page.evaluate(() => window.watchStability(6));
  assert.equal(stillWrappedFlips, 0, 'does not oscillate after resetting UI scale at 360px');
  assert.equal(at360Unscaled.resetWrapped, true, 'stays wrapped at 360px under 100% UI scale');
  assert.equal(at360Unscaled.resetSepDisplay, 'none', 'keeps separator hidden at 360px');

  await page.evaluate((next) => window.setConversationWidth(next), fit100);
  await settled(page);
  const { flips: fit100Flips, card: atFit100 } = await page.evaluate(() => window.watchStability(6));
  assert.equal(fit100Flips, 0, 'does not oscillate at 100% first fitting width');
  assert.equal(atFit100.resetWrapped, false, 'restores inline at exact 100% first fitting width');
  assert.notEqual(atFit100.resetSepDisplay, 'none', 'restores separator at exact 100% first fitting width');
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
