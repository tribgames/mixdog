// The transcript's default type (design/mockups/transcript-default-theme), read from the real stylesheets: reply
// headings, code blocks and the user bubble take the shipped values, reply code follows the Code size setting at every
// value, and Markdown outside a message (release notes in Settings) keeps the previous heading ladder.
import assert from 'node:assert/strict';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { build } from './test-support/cached-build.mjs';
import puppeteer from 'puppeteer-core';
import { launchPuppeteerBrowser } from '../../../../src/runtime/shared/browser-launch.mjs';

const MARKDOWN = `<h1>One</h1><h2>Two</h2><h3>Three</h3><h4>Four</h4><p>Text <strong>bold</strong></p>
  <div class="markdown-code"><header><span>tsx</span></header><pre><code>const a = 1;</code></pre></div>`;

const PAGE = `<!doctype html><html><body>
  <main class="workspace" style="width:1000px">
    <section class="conversation"><div class="transcript"><div class="thread">
      <article class="message user"><div class="message-body" id="bubble"><p>Prompt</p></div></article>
      <article class="message assistant" id="reply"><div class="message-body"><div class="markdown">${MARKDOWN}</div></div></article>
    </div></div>
    <div class="composer-region"><form class="composer"><div class="composer-input-row"><textarea id="typing"></textarea></div></form></div>
    </section>
  </main>
  <div class="studio-composer"><div class="studio-composer-bar"><textarea id="studio-typing"></textarea></div></div>
  <article class="settings-changelog" id="notes"><div class="markdown">${MARKDOWN}</div></article>
</body></html>`;

test('transcript type: reply ladder, code blocks, bubbles and the composers; release notes keep their ladder', async (t) => {
  const resolveDir = fileURLToPath(new URL('.', import.meta.url));
  const [script, styles] = await Promise.all([
    build({
      stdin: {
        resolveDir,
        loader: 'ts',
        contents: `import { applyFontSettings, DEFAULT_FONT_SETTINGS } from './appearance/font-settings';
          window.applyCodeSize = (codeSize) => applyFontSettings({ ...DEFAULT_FONT_SETTINGS, codeSize });`,
      },
      bundle: true,
      write: false,
      format: 'iife',
    }),
    build({
      stdin: {
        resolveDir,
        loader: 'css',
        contents:
          '@import "./font-faces.css"; @import "./ui/tokens.css"; @import "./styles.css"; @import "./desktop.css";',
      },
      outfile: 'transcript-typography.css',
      bundle: true,
      write: false,
      loader: { '.woff': 'dataurl', '.woff2': 'dataurl', '.ttf': 'dataurl', '.svg': 'dataurl' },
    }),
  ]);
  const browser = await launchPuppeteerBrowser(puppeteer, {
    ...(process.env.CHROME_PATH ? { executablePath: process.env.CHROME_PATH } : { channel: 'chrome' }),
    headless: true,
  });
  t.after(() => browser.close());
  const page = await browser.newPage();
  await page.setViewport({ width: 1200, height: 900 });
  await page.setContent(PAGE);
  await page.addStyleTag({ content: styles.outputFiles[0].text });
  await page.addScriptTag({ content: script.outputFiles[0].text });
  const read = () =>
    page.evaluate(() => {
      const style = (selector) => getComputedStyle(document.querySelector(selector));
      const heading = (scope, tag) => {
        const s = style(`${scope} .markdown ${tag}`);
        return [s.fontSize, s.fontWeight, s.lineHeight];
      };
      const ladder = (scope) => Object.fromEntries(['h1', 'h2', 'h3', 'h4'].map((tag) => [tag, heading(scope, tag)]));
      return {
        reply: ladder('#reply'),
        notes: ladder('#notes'),
        text: [style('#reply .markdown p').fontSize, style('#reply .markdown p').lineHeight],
        strong: style('#reply .markdown strong').fontWeight,
        code: [style('#reply .markdown pre').padding, style('#reply .markdown pre').fontSize],
        bubble: style('#bubble').backgroundColor,
        typing: style('#typing').fontSize,
        studioTyping: style('#studio-typing').fontSize,
      };
    });

  const dark = await read();
  assert.deepEqual(dark.reply, {
    h1: ['22.5px', '600', '28px'],
    h2: ['18.75px', '600', '24px'],
    h3: ['16.875px', '600', '24px'],
    h4: ['15px', '600', '24px'],
  });
  assert.deepEqual(
    dark.notes,
    {
      h1: ['17px', '650', '24px'],
      h2: ['16px', '650', '24px'],
      h3: ['15px', '650', '24px'],
      h4: ['15px', '600', '24px'],
    },
    'Markdown outside a message keeps the previous ladder'
  );
  assert.deepEqual(dark.text, ['15px', '26px']);
  assert.equal(dark.strong, '600');
  assert.deepEqual(dark.code, ['14px', '13px'], 'code: 14px padding, the Code size default of 13px');
  // 5% of the #e9e9e9 ink over the #111113 sheet.
  assert.equal(dark.bubble, 'color(srgb 0.10902 0.10902 0.116471)');
  assert.deepEqual([dark.typing, dark.studioTyping], ['15px', '15px'], 'both composers type at the reply size');

  // Reply code renders the Code size setting's pixels at every value, the default included.
  for (const codeSize of [16, 13]) {
    await page.evaluate((size) => window.applyCodeSize(size), codeSize);
    const size = Number.parseFloat((await read()).code[1]);
    assert.ok(Math.abs(size - codeSize) < 0.01, `Code size ${codeSize}px renders ${size}px`);
  }

  await page.evaluate(() => document.documentElement.setAttribute('data-mixdog-mobile-tabs', ''));
  // 5% of the ink over the phone's #111111 sheet.
  assert.equal((await read()).bubble, 'color(srgb 0.10902 0.10902 0.10902)');
});
