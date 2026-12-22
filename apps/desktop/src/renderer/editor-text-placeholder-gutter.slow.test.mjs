import assert from 'node:assert/strict';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { build } from './test-support/cached-build.mjs';
import { freshPage } from './test-support/shared-chrome.mjs';

test('the text cover puts the code where Monaco does: after a line-number column of a whole number of px', async (t) => {
  const bundle = await build({
    stdin: {
      resolveDir: fileURLToPath(new URL('.', import.meta.url)),
      loader: 'tsx',
      contents: `
        import './desktop/26-editor.css';
        import { createRoot } from 'react-dom/client';
        import { flushSync } from 'react-dom';
        import { EditorTextPlaceholder } from './editor-text-placeholder.tsx';
        const root = createRoot(document.getElementById('root'));
        window.show = (side, fontSize) => {
          const settings = { fontFamily: 'Consolas, monospace', fontSize, lineHeight: 0, tabSize: 2 };
          flushSync(() => root.render(
            <EditorTextPlaceholder relPath="a.ts" side={side} content={{ lines: ['x', 'y'], lineCount: 2, settings }} />));
          const gutter = document.querySelector('.editor-text-placeholder-gutter');
          const ruler = gutter.cloneNode();
          ruler.style.cssText = 'position:absolute;width:auto;padding:0';
          ruler.textContent = '0'.repeat(side ? 3 : 5);
          gutter.parentElement.append(ruler);
          const style = getComputedStyle(gutter);
          const digits = ruler.getBoundingClientRect().width;
          ruler.remove();
          return {
            column: gutter.getBoundingClientRect().width - parseFloat(style.paddingLeft) - parseFloat(style.paddingRight),
            digits,
          };
        };`,
    },
    outdir: 'out',
    bundle: true,
    write: false,
    format: 'iife',
    jsx: 'automatic',
    define: { 'process.env.NODE_ENV': '"production"' },
    loader: { '.woff': 'empty', '.woff2': 'empty', '.ttf': 'empty', '.svg': 'empty' },
  });
  const text = (end) => bundle.outputFiles.find((file) => file.path.endsWith(end)).text;
  const page = await freshPage(t);
  await page.setContent(`<style>${text('.css')}</style><div id="root" style="width:600px;height:300px"></div>`);
  await page.addScriptTag({ content: text('.js') });
  for (const side of [true, false]) {
    for (const fontSize of [12, 13, 15]) {
      const { column, digits } = await page.evaluate((...args) => window.show(...args), side, fontSize);
      assert.equal(column, Math.round(digits), `side ${side}, ${fontSize}px: ${digits} px of digits`);
    }
  }
});
