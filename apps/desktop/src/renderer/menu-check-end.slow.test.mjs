import assert from 'node:assert/strict';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { build } from './test-support/cached-build.mjs';
import { freshPage } from './test-support/shared-chrome.mjs';

const resolveDir = fileURLToPath(new URL('.', import.meta.url));
const loader = { '.woff': 'dataurl', '.woff2': 'dataurl', '.ttf': 'dataurl', '.svg': 'dataurl' };

const HARNESS = `
  import { flushSync } from 'react-dom';
  import { createRoot } from 'react-dom/client';
  import { DockOverflowMenu } from './pane-dock-chrome';
  const long = 'Compare this version with the one the session showed before it, side by side';
  const items = [
    { id: 'long', label: long, detail: '15:12', checked: true, onSelect() {} },
    { id: 'short', label: 'v2', detail: '15:02', checked: false, onSelect() {} },
    { id: 'more', label: long, detail: '4', submenu: [{ id: 'one', label: 'v1', onSelect() {} }], onSelect() {} },
  ];
  flushSync(() => createRoot(document.getElementById('root')).render(<DockOverflowMenu items={items} />));
  window.rows = () => {
    const menu = document.querySelector('.dock-header-menu').getBoundingClientRect();
    return [...document.querySelectorAll('.dock-header-menu > button')].map((row) => {
      const box = (part) => {
        const rect = row.querySelector(part)?.getBoundingClientRect();
        return rect && { left: rect.left, right: rect.right, width: rect.width };
      };
      const label = row.querySelector('.dock-header-menu-label');
      return {
        end: menu.right,
        cut: label.scrollWidth > label.clientWidth && getComputedStyle(label).textOverflow,
        label: box('.dock-header-menu-label'),
        detail: box('.dock-header-menu-detail'),
        mark: box('.mx-menu-check') ?? box('.dock-header-menu-chevron'),
      };
    });
  };
`;

test('in a narrow pane a dock ⋯ menu cuts a long label: its detail and its check or arrow stay on the row', async (t) => {
  const [bundle, styles] = await Promise.all([
    build({
      stdin: { resolveDir, loader: 'tsx', contents: HARNESS },
      outfile: 'menu-check-end.js',
      bundle: true,
      write: false,
      format: 'iife',
      jsx: 'automatic',
      define: { 'process.env.NODE_ENV': '"production"', 'import.meta.url': '"http://localhost/renderer/"' },
      loader,
    }),
    build({
      stdin: {
        resolveDir,
        loader: 'css',
        contents:
          '@import "./font-faces.css"; @import "./ui/tokens.css"; @import "./styles.css"; @import "./desktop.css"; @import "./tab-strip.css";',
      },
      outfile: 'menu-check-end.css',
      bundle: true,
      write: false,
      loader,
    }),
  ]);
  const page = await freshPage(t);
  await page.setViewport({ width: 280, height: 400 });
  await page.setContent(
    '<!doctype html><html><body style="margin:0"><div id="root" style="display:flex;justify-content:flex-end"></div></body></html>'
  );
  await page.addStyleTag({ content: styles.outputFiles[0].text });
  await page.addScriptTag({ content: 'window.process = { env: {}, platform: "win32", argv: [], versions: {} };' });
  await page.addScriptTag({ content: bundle.outputFiles.find((file) => file.path.endsWith('.js')).text });
  await page.click('.dock-header-more');
  const rows = await page.evaluate(() => window.rows());
  const [long, short, more] = rows;
  for (const row of rows) {
    assert.ok(row.mark.right <= row.end - 8, `the mark inside the row: ${JSON.stringify(row)}`);
    assert.ok(row.detail.right <= row.mark.left && row.label.right <= row.detail.left, JSON.stringify(row));
  }
  assert.deepEqual([long.cut, short.cut, more.cut], ['ellipsis', false, 'ellipsis']);
  assert.equal(long.mark.right, short.mark.right, 'the checks in one column');
  assert.equal(long.detail.right, short.detail.right, 'and the details');
});
