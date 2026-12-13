import assert from 'node:assert/strict';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { build } from '../test-support/cached-build.mjs';
import puppeteer from 'puppeteer-core';

// The Context page's "Anthropic 캐시 유지" group description.
const DESCRIPTION = '이득일 때만 Claude 프롬프트 캐시를 유지합니다. 사용량이 조금 늘어납니다.';

test('Korean text in the settings sheet wraps between words, never inside one', async (t) => {
  const styles = await build({
    stdin: {
      resolveDir: fileURLToPath(new URL('..', import.meta.url)),
      loader: 'css',
      contents:
        '@import "./font-faces.css"; @import "./ui/tokens.css"; @import "./styles.css"; @import "./desktop.css"; @import "./settings/settings.css";',
    },
    outfile: 'settings-korean-wrap.css',
    bundle: true,
    write: false,
    loader: { '.woff': 'dataurl', '.woff2': 'dataurl', '.ttf': 'dataurl', '.svg': 'dataurl' },
  });
  const browser = await puppeteer.launch({
    ...(process.env.CHROME_PATH ? { executablePath: process.env.CHROME_PATH } : { channel: 'chrome' }),
    headless: true,
  });
  t.after(() => browser.close());
  const page = await browser.newPage();
  await page.setContent(
    `<!doctype html><html lang="ko"><body><div class="mixdog-settings"><section class="settings-group"><header><h3>Anthropic 캐시 유지</h3><p>${DESCRIPTION}</p></header></section></div></body></html>`
  );
  await page.addStyleTag({ content: styles.outputFiles[0].text });
  const splits = await page.evaluate(async () => {
    await document.fonts.ready;
    const paragraph = document.querySelector('.settings-group > header p');
    const text = paragraph.firstChild;
    const found = [];
    for (let width = 120; width <= 420; width += 4) {
      paragraph.style.width = `${width}px`;
      let lineTop = null;
      for (let index = 0; index < text.length; index += 1) {
        const range = document.createRange();
        range.setStart(text, index);
        range.setEnd(text, index + 1);
        const { top } = range.getBoundingClientRect();
        const newLine = lineTop !== null && top > lineTop + 1;
        if (newLine && text.data[index - 1] !== ' ' && text.data[index] !== ' ') {
          found.push(
            `${width}px: ${text.data.slice(Math.max(0, index - 4), index)}|${text.data.slice(index, index + 4)}`
          );
        }
        lineTop = top;
      }
    }
    return found;
  });
  assert.deepEqual(splits, []);
});
