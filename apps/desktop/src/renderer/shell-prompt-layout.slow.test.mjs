// The card of a command that asks, in real Chrome with the app's sheets: at a pane's and a phone's width nothing leaves it.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import puppeteer from 'puppeteer-core';
import { build } from './test-support/cached-build.mjs';

const css = (path) => readFileSync(new URL(path, import.meta.url), 'utf8');
const STYLES = [
  (css('./font-faces.css').match(/@property[^}]*\}/g) ?? []).join('\n'),
  ...[
    './styles.css',
    './desktop/01-tokens.css',
    './desktop/02-base.css',
    './desktop/07-mobile-chrome.css',
    './ui/tokens.css',
    './desktop/15-composer.css',
    './desktop/15-approval-prompt.css',
    './desktop/16-overlays.css',
  ].map(css),
].join('\n');

const PAGE = `
  import React from 'react';
  import { flushSync } from 'react-dom';
  import { createRoot } from 'react-dom/client';
  import i18next from 'i18next';
  import german from './locales/de.json';
  import korean from './locales/ko.json';
  import { ComposerDock } from './ComposerDock.tsx';
  import { ShellPromptCard } from './ShellPromptCard.tsx';
  import { TooltipLayer } from './TooltipLayer.tsx';
  const h = React.createElement;
  const api = {};
  // No \`sections\`: a window without the section source gets no section store (a function there is read as a source).
  window.mixdogDesktop = new Proxy(api, {
    get: (_, name) => {
      if (name === 'sections' || name === 'provideShellPromptSecret') return api[name];
      return /^(subscribe|on[A-Z])/.test(String(name)) ? () => () => {} : async () => [];
    },
  });
  const LONG = 'C:\\\\Project\\\\' + 'DeeplyNestedFolderName\\\\'.repeat(10);
  const base = { threadId: 'sess', taskId: 't', command: 'npm init', cwd: 'C:\\\\Work', interactive: true, canRunInteractively: false, askedAt: 1 };
  const SCENES = {
    yesNo: [{ kind: 'yesNo', question: 'Move them to the archive? [y/n]', command: '.\\\\tidy.ps1 -Older 180' }, ['report-march.xlsx', 'report-april.xlsx', 'Found 2 files older than 180 days.']],
    password: [{ kind: 'password', question: 'Administrator password:', command: '.\\\\backup.ps1' }, ['Backing up to \\\\\\\\nas\\\\backup']],
    code: [{ kind: 'code', question: 'Enter the 6-digit code:' }, ['Signed in.', 'A code was sent to your phone.']],
    text: [{ kind: 'text', question: 'package name: (work)', command: 'node ' + LONG + 'setup.js && node ' + LONG + 'finish.js', cwd: LONG }, Array.from({ length: 5 }, (_, i) => 'line ' + i + ' ' + LONG)],
    list: [{ kind: 'text', question: 'Select a template:' }, ['Templates', '1) Empty project', '2) Web application', '3) Library', '4) Command line tool']],
    ordinary: [{ kind: 'yesNo', question: 'Proceed [Y,N]?', interactive: false, canRunInteractively: true, command: 'choice /m Proceed' }, []],
  };
  const root = createRoot(document.getElementById('root'));
  window.__scenes = Object.keys(SCENES);
  window.__render = async ({ scene, language, secrets }) => {
    api.provideShellPromptSecret = secrets ? async () => ({ outcome: 'accepted' }) : undefined;
    i18next.addResourceBundle('de', 'translation', german);
    i18next.addResourceBundle('ko', 'translation', korean);
    await i18next.changeLanguage(language);
    const [asks, output] = SCENES[scene];
    const prompt = { ...base, promptId: scene, ...asks };
    flushSync(() => root.render(h('section', { className: 'conversation', style: { display: 'flex', flexDirection: 'column', width: '100%', height: '100vh', position: 'relative' } },
      h('div', { className: 'transcript-shell', style: { flex: '1 1 0', minHeight: 0 } }),
      h(ComposerDock, {
        sessionId: 'sess', reviewSessionId: 'sess', goalSubmissionId: '', showProjectSelector: false,
        reviewItems: [], reviewActive: true, reviewBusy: false, reviewCwd: '',
        approval: h(ShellPromptCard, { key: [scene, language, secrets].join(), prompt, output, hostSessionId: 'sess', queue: '1/2' }),
        children: h('form', { className: 'composer', style: { height: '96px' } }),
      }), h(TooltipLayer))));
    // At rest once every animation that ends was finished and two frames have delivered the dock's fit steps since.
    for (;;) {
      await new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done)));
      const running = document.getAnimations().filter((it) => it.effect && Number.isFinite(it.effect.getComputedTiming().endTime) && !['finished', 'idle'].includes(it.playState));
      if (!running.length) return;
      for (const it of running) it.finish();
    }
  };
  window.__measure = () => {
    const box = (node) => {
      if (!node) return null;
      const { left, right, top, bottom, width, height } = node.getBoundingClientRect();
      return { left, right, top, bottom, width, height };
    };
    const prompt = document.querySelector('.approval-prompt');
    const one = (selector) => box(prompt.querySelector(selector));
    const card = box(prompt);
    const quiet = prompt.querySelector('.approval-quiet');
    return {
      card,
      island: box(document.querySelector('.composer-island-slot')),
      outside: [...prompt.querySelectorAll('*')].filter((node) => {
        const r = box(node);
        return r.width > 1 && !node.closest('.approval-detail') && (r.left < card.left - 0.5 || r.right > card.right + 0.5);
      }).map((node) => node.className?.baseVal ?? node.className),
      overflow: prompt.scrollWidth - prompt.clientWidth,
      quietLines: Math.round(box(quiet).height / Number.parseFloat(getComputedStyle(quiet).lineHeight)),
      words: one('.approval-words'),
      question: one('.approval-text'),
      foot: one('.composer-island-panel-foot'),
      field: one('.approval-control'),
      input: one('.approval-control input'),
      lock: one('.approval-lock'),
      labelsFit: [...prompt.querySelectorAll('.approval-button')].every((node) => node.scrollWidth <= node.clientWidth + 0.5),
      buttons: [...prompt.querySelectorAll('.approval-button')].map(box),
    };
  };
`;

async function pageScript() {
  const bundle = await build({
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
    stdin: { contents: PAGE, resolveDir: fileURLToPath(new URL('.', import.meta.url)), loader: 'tsx' },
    outfile: 'shell-prompt-layout.js',
    bundle: true,
    write: false,
    format: 'iife',
    jsx: 'automatic',
    logLevel: 'silent',
    loader: { '.woff': 'dataurl', '.woff2': 'dataurl', '.ttf': 'dataurl', '.svg': 'dataurl' },
  });
  return bundle.outputFiles.find((file) => file.path.endsWith('.js')).text;
}

/** Every question at `width`, in three languages and both themes. `APPROVAL_SHOTS` names a folder for a picture of each. */
async function eachScene({ phone, width, height, secrets }, check) {
  const [script, browser] = await Promise.all([
    pageScript(),
    puppeteer.launch({
      ...(process.env.CHROME_PATH ? { executablePath: process.env.CHROME_PATH } : { channel: 'chrome' }),
      headless: true,
    }),
  ]);
  try {
    const tab = await browser.newPage();
    await tab.setViewport({ width, height, hasTouch: phone });
    await tab.setContent(`<!doctype html><html${phone ? ' data-mixdog-mobile-tabs' : ''}><head><style>
      body { margin: 0; font-family: sans-serif; background: var(--mx-bg-base); }
      ${STYLES}
      #root { height: 100vh; }
      .composer-region { --pane-column: 800px; --pane-inset: 16px; display: flex; flex-direction: column; max-height: 100%; }
    </style></head><body><div id="root"></div></body></html>`);
    await tab.addScriptTag({ content: script });
    for (const scene of await tab.evaluate(() => window.__scenes))
      for (const [language, theme] of [
        ['ko', 'dark'],
        ['ko', 'light'],
        ['de', 'dark'],
      ]) {
        await tab.evaluate((name) => document.documentElement.setAttribute('data-mixdog-theme', name), theme);
        await tab.evaluate((shown) => window.__render(shown), { scene, language, secrets });
        if (process.env.APPROVAL_SHOTS)
          await tab.screenshot({
            path: `${process.env.APPROVAL_SHOTS}/shell-${scene}-${width}-${language}-${theme}.png`,
          });
        const m = await tab.evaluate(() => window.__measure());
        const at = `${scene} ${width} ${language} ${JSON.stringify(m)}`;
        assert.deepEqual(m.outside, [], `${at}: nothing leaves the card`);
        assert.ok(m.overflow <= 0 && m.labelsFit, `${at}: nothing is cut`);
        assert.ok(m.quietLines <= 2, `${at}: a long command stays quiet`);
        assert.ok(m.buttons.at(-1).bottom <= height && m.island.top >= -0.5, `${at}: the buttons stay in view`);
        const asked = m.field ?? m.question;
        assert.ok(
          asked.bottom <= m.foot.top + 0.5,
          `${at}: the question and its field stand over the buttons, in view`
        );
        if (m.words && m.field)
          assert.ok(
            Math.abs(m.field.left - m.words.left) <= 1 && Math.abs(m.field.right - m.words.right) <= 1,
            `${at}: the field is as wide as the output over it`
          );
        if (m.lock)
          assert.ok(m.lock.left >= m.input.right - 0.5 && m.lock.right <= m.field.right, `${at}: beside the text`);
        await check(m, at, scene, tab);
      }
  } finally {
    await browser.close();
  }
}

for (const width of [1160, 360])
  test(`a command's question in a pane ${width} wide: field, lock and buttons hold`, () =>
    eachScene({ phone: false, width, height: 740, secrets: true }, (m, at, scene) => {
      assert.equal(Boolean(m.lock), ['password', 'code', 'text', 'list'].includes(scene), at);
    }));

test('on a phone the field and the buttons are a finger tall, a secret has no field, and a tap shows the whole command', () =>
  eachScene({ phone: true, width: 390, height: 844, secrets: false }, async (m, at, scene, tab) => {
    assert.equal(m.lock, null, at);
    assert.equal(Boolean(m.field), ['text', 'list'].includes(scene), at);
    for (const target of [...m.buttons, ...(m.field ? [m.field] : [])]) assert.ok(target.height >= 40, at);
    await tab.tap('.approval-quiet');
    await tab.waitForFunction(() => document.querySelector('.mx-tooltip')?.style.visibility === '');
    const tip = await tab.evaluate(() => {
      const node = document.querySelector('.mx-tooltip');
      for (const it of node.getAnimations()) it.finish();
      const { left, right, top, bottom } = node.getBoundingClientRect();
      const whole = node.textContent === document.querySelector('.approval-quiet').textContent;
      return { whole, left, right, top, bottom };
    });
    if (process.env.APPROVAL_SHOTS)
      await tab.screenshot({ path: `${process.env.APPROVAL_SHOTS}/shell-${scene}-tapped.png` });
    assert.ok(tip.whole, at);
    assert.ok(tip.left >= 0 && tip.right <= 390 && tip.top >= 0 && tip.bottom <= 844, `${at} ${JSON.stringify(tip)}`);
    await tab.touchscreen.tap(1, 1);
  }));
