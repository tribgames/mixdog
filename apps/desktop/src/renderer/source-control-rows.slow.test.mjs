// The changed-files rows in real Chrome: whose press a point is, and what a button that is off says of itself.
import assert from 'node:assert/strict';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { build } from './test-support/cached-build.mjs';
import { freshPage } from './test-support/shared-chrome.mjs';

const PAGE = `
  import "./process-shim";
  import { createRoot } from "react-dom/client";
  import { ChangedFilesHeader } from "./source-control-changes-header";
  import { SourceControlFileRow } from "./source-control-file-row";
  import { TooltipLayer } from "./TooltipLayer";

  const files = ["src/a.ts", "src/b.ts", "src/c.ts"].map((path) => ({ path, index: " ", worktree: "M" }));
  const none = () => {};
  createRoot(document.getElementById("root")).render(
    <>
      <div className="dock-scm-view-stage" style={{ width: 360, height: 400 }}>
        <ChangedFilesHeader
          files={files} unlistedCount={0} busy="" includedVisible={1} includableVisible={3} checkAllLabel="All files"
          stashReason="Nothing to stash." popStashReason="" viewSortOpen={false}
          onSetAllIncluded={none} onDiscardAll={none} onStash={none} onPopStash={none} onToggleViewSort={none}
        />
        <div className="dock-scm-scroll">
          {files.map((file) => (
            <SourceControlFileRow
              key={file.path} file={file} included selected={false} busy={false} contextMenuProps={{}}
              onSetIncluded={none} onToggleSelected={none} onOpenChange={none} onOpenFile={none} onResolve={none}
              onDiscard={none}
            />
          ))}
        </div>
      </div>
      <TooltipLayer />
    </>
  );
`;

let assets;
const load = () => {
  const resolveDir = fileURLToPath(new URL('.', import.meta.url));
  const loader = { '.jpg': 'dataurl', '.png': 'dataurl', '.svg': 'dataurl', '.woff': 'dataurl', '.woff2': 'dataurl' };
  assets ??= Promise.all([
    build({
      stdin: {
        resolveDir,
        loader: 'css',
        contents: '@import "./ui/tokens.css"; @import "./styles.css"; @import "./desktop.css";',
      },
      outfile: 'source-control-rows.css',
      bundle: true,
      write: false,
      loader: { ...loader, '.ttf': 'dataurl' },
    }),
    build({
      stdin: { resolveDir, loader: 'tsx', contents: PAGE },
      outfile: 'source-control-rows.js',
      bundle: true,
      write: false,
      format: 'iife',
      jsx: 'automatic',
      loader,
      define: { 'process.env.NODE_ENV': '"production"', 'import.meta.url': '"http://mixdog.test/assets/index.js"' },
    }),
  ]).then((results) => results.flatMap((result) => result.outputFiles));
  return assets;
};

async function show(t, phone) {
  const files = await load();
  const page = await freshPage(t);
  const errors = [];
  page.on('pageerror', (error) => errors.push(error.message));
  t.after(() => assert.deepEqual(errors, []));
  await page.setViewport({ width: phone ? 390 : 900, height: 800, isMobile: phone, hasTouch: phone });
  await page.setContent(
    `<!doctype html><html${phone ? ' data-mixdog-mobile-tabs' : ''}><head><meta name="viewport" content="width=device-width"></head><body><div id="root"></div></body></html>`
  );
  for (const file of files.filter(({ path }) => path.endsWith('.css'))) await page.addStyleTag({ content: file.text });
  await page.addScriptTag({ content: files.find(({ path }) => path.endsWith('.js')).text });
  await page.waitForSelector('.dock-scm-file:nth-child(3)');
  return page;
}

test('on a phone a press in a row belongs to that row, and its controls take a finger’s 40 px or the whole row', async (t) => {
  const page = await show(t, true);
  const strays = await page.evaluate(() => {
    const bands = [document.querySelector('.dock-scm-check-all'), ...document.querySelectorAll('.dock-scm-file')];
    const stray = [];
    for (const band of bands) {
      const { top, bottom } = band.getBoundingClientRect();
      for (const control of band.querySelectorAll('.mx-icon-button, .mx-checkbox')) {
        const box = control.getBoundingClientRect();
        const x = box.left + box.width / 2;
        let reach = 0;
        for (let y = top - 6; y < bottom + 6; y += 1) {
          const hit = document.elementFromPoint(x, y);
          if (y >= top && y < bottom) reach += Number(control.contains(hit));
          else if (band.contains(hit)) stray.push(`${control.ariaLabel} reaches ${Math.round(y - top)}`);
        }
        if (reach < Math.min(40, bottom - top)) stray.push(`${control.ariaLabel} takes ${reach}`);
      }
    }
    return stray;
  });
  assert.deepEqual(strays, []);
});

test('a button that is off tells why under the pointer', async (t) => {
  const page = await show(t, false);
  const stash = await page.$eval('.dock-scm-list-actions button:disabled', (button) => {
    const box = button.getBoundingClientRect();
    return { x: box.left + box.width / 2, y: box.top + box.height / 2 };
  });
  await page.mouse.move(stash.x - 60, stash.y + 80);
  await page.mouse.move(stash.x, stash.y, { steps: 3 });
  await page.waitForSelector('[role="tooltip"]', { timeout: 3000 });
  assert.equal(await page.$eval('[role="tooltip"]', (tip) => tip.textContent), 'Nothing to stash.');
});
