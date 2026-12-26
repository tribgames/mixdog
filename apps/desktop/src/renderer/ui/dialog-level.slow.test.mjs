// Which of two popups is on top, in real Chrome: a dialog over the popover that opened it, and its own lists over the
// dialog.
import assert from 'node:assert/strict';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { build } from '../test-support/cached-build.mjs';
import { freshPage } from '../test-support/shared-chrome.mjs';

const PAGE = `
  import "../process-shim";
  import { useState } from "react";
  import { createPortal } from "react-dom";
  import { createRoot } from "react-dom/client";
  import { usePhoneSheet } from "../phone-sheet";
  import { Dialog } from "./dialog";
  import { Select } from "./select";

  function Popover({ onDelete }) {
    const sheet = usePhoneSheet(true, () => {});
    return createPortal(
      <div className="mx-menu" role="menu" data-phone-sheet={sheet ? "" : undefined} style={sheet ? undefined : { left: 440, top: 330 }}>
        {/* A tap leaves the focus on the page. */}
        <button id="delete" type="button" onMouseDown={(event) => sheet && event.preventDefault()} onClick={onDelete}>
          Delete history
        </button>
        <p style={{ height: 480, width: 340 }}>Branches</p>
      </div>,
      document.body
    );
  }

  function App() {
    const [popover, setPopover] = useState(true);
    const [asking, setAsking] = useState(false);
    const [model, setModel] = useState("a");
    const options = ["a", "b", "c"].map((value) => ({ value, label: "Model " + value }));
    window.lone = () => (setPopover(false), setAsking(true));
    return (
      <>
        {popover && <Popover onDelete={() => setAsking(true)} />}
        {asking && (
          <Dialog
            size="question"
            title="Delete history?"
            onClose={() => setAsking(false)}
            main={{ label: "Delete", danger: true, onClick: () => setAsking(false) }}
          >
            <Select label="Model" value={model} options={options} onChange={setModel} />
          </Dialog>
        )}
      </>
    );
  }
  createRoot(document.getElementById("root")).render(<App />);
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
        contents: '@import "./tokens.css"; @import "../styles.css"; @import "../desktop.css";',
      },
      outfile: 'dialog-level.css',
      bundle: true,
      write: false,
      loader: { ...loader, '.ttf': 'dataurl' },
    }),
    build({
      stdin: { resolveDir, loader: 'tsx', contents: PAGE },
      outfile: 'dialog-level.js',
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
  await page.emulateMediaFeatures([{ name: 'prefers-reduced-motion', value: 'reduce' }]);
  await page.setViewport({ width: phone ? 390 : 1200, height: 800, isMobile: phone, hasTouch: phone });
  await page.setContent(
    `<!doctype html><html${phone ? ' data-mixdog-mobile-tabs' : ''}><head><meta name="viewport" content="width=device-width"></head><body><div id="root"></div></body></html>`
  );
  for (const file of files.filter(({ path }) => path.endsWith('.css'))) await page.addStyleTag({ content: file.text });
  await page.addScriptTag({ content: files.find(({ path }) => path.endsWith('.js')).text });
  await page.waitForSelector('#delete');
  await atRest(page);
  return page;
}

const atRest = (page) =>
  page.evaluate(() => Promise.allSettled(document.getAnimations().map((running) => running.finished)));

/** Whether nothing is painted over the middle of `selector`. */
const onTop = async (page, selector) => {
  await atRest(page);
  return page.$eval(selector, (node) => {
    // What an open dialog holds back takes no press, so the page would not name it, though it is seen.
    const held = [...document.querySelectorAll('[inert]')];
    for (const part of held) part.inert = false;
    const box = node.getBoundingClientRect();
    const hit = document.elementFromPoint(box.left + box.width / 2, box.top + box.height / 2);
    for (const part of held) part.inert = true;
    return node.contains(hit);
  });
};

const CONFIRM = '.mx-dialog-foot .is-danger';
const OPTION = '.mx-menu [role="option"]:last-of-type';

for (const phone of [true, false]) {
  const where = phone ? 'on a phone' : 'on the desktop';

  test(`${where} a dialog opened from a popover that stays open is above it, and its lists are above the dialog`, async (t) => {
    const page = await show(t, phone);
    await page.click('#delete');
    await page.waitForSelector(CONFIRM);
    assert.equal(await onTop(page, CONFIRM), true, 'the confirming button is seen');
    await page.click('.mx-dialog-card [role="combobox"]');
    await page.waitForSelector(OPTION);
    assert.equal(await onTop(page, OPTION), true, 'an option of its list is seen');
    await page.click(OPTION);
    await page.click(CONFIRM);
    assert.equal(await page.$('.mx-dialog-card'), null);
  });

  test(`${where} a dialog with nothing under it keeps the level of every dialog`, async (t) => {
    const page = await show(t, phone);
    await page.evaluate(() => window.lone());
    await page.waitForSelector(CONFIRM);
    const level = await page.$eval('.mx-dialog-layer', (layer) => [layer.style.zIndex, getComputedStyle(layer).zIndex]);
    assert.deepEqual(level, ['', '940']);
  });
}
