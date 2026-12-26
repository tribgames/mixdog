import assert from 'node:assert/strict';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { build } from './test-support/cached-build.mjs';
import { freshPage } from './test-support/shared-chrome.mjs';

const HARNESS = `
  import { useRef } from 'react';
  import { createRoot } from 'react-dom/client';
  import { flushSync } from 'react-dom';
  import { PromptNav } from './prompt-nav';
  import { setHistoryPositions } from '../../../../packages/protocol-client/src/rows';

  const none = () => {};
  const promptRows = (count) => Array.from({ length: count }, (_, i) => ({
    _tag: 'UserMessage', key: 'u' + i, turnKey: 't' + i, attachedUser: false,
    item: setHistoryPositions({ kind: 'user', typed: true, text: 'Prompt number ' + (i + 1) }, 'p' + i, 'p' + i),
  }));
  function Pane({ id, width, height, prompts, inset, dock }) {
    const viewport = useRef(null);
    return <section className="conversation" id={id} style={{ flex: 'none', width, height }}>
      <div className="transcript-shell">
        <div className="transcript" ref={viewport}>
          <div className="thread"><div className="transcript-virtual-space">
            <div className="transcript-virtual-row-content" data-tag="AssistantPart" data-index="1"
              style={{ paddingLeft: inset }}>Reply</div>
          </div></div>
        </div>
        <PromptNav rows={promptRows(prompts)} viewport={viewport} sessionKey={id} sessionId="" liveEnd
          pauseFollow={none} toEnd={none} />
        <button type="button" className="jump-to-latest" aria-hidden="false">Latest</button>
      </div>
      <div className="composer-region" style={{ boxSizing: 'border-box', height: dock }} />
    </section>;
  }
  const root = createRoot(document.getElementById('root'));
  window.showPanes = (panes, direction) => {
    document.getElementById('root').style.flexDirection = direction;
    flushSync(() => root.render(panes.map((pane) => <Pane key={pane.id} {...pane} />)));
  };
  window.readPane = (id) => {
    const pane = document.getElementById(id);
    const box = (selector) => {
      const { top, bottom, left, right } = pane.querySelector(selector).getBoundingClientRect();
      return { top, bottom, left, right };
    };
    const nav = pane.querySelector('.prompt-nav');
    const layer = (element, pseudo) => Number(getComputedStyle(element, pseudo).zIndex);
    return {
      rail: box('.prompt-nav-rail'),
      list: box('.prompt-nav-list'),
      shell: box('.transcript-shell'),
      dock: box('.composer-region'),
      gutter: nav.dataset.gutter,
      overFade: layer(nav) > layer(pane.querySelector('.transcript-shell'), '::after'),
      // What a press in the middle of each row, and in front of the jump-to-latest chip, reaches.
      covered: [...pane.querySelectorAll('.prompt-nav-row')].flatMap((row) => {
        const { top, bottom, left, right } = row.getBoundingClientRect();
        const chip = pane.querySelector('.jump-to-latest').getBoundingClientRect();
        const xs = [(left + right) / 2, (chip.left + chip.right) / 2].filter((x) => x > left && x < right);
        return xs.every((x) => row.contains(document.elementFromPoint(x, (top + bottom) / 2))) ? [] : [row.textContent];
      }),
    };
  };
`;

let assets;
async function openPage(t) {
  const resolveDir = fileURLToPath(new URL('.', import.meta.url));
  assets ??= Promise.all([
    build({
      stdin: { resolveDir, loader: 'tsx', contents: HARNESS },
      outfile: 'prompt-nav-layout.js',
      bundle: true,
      write: false,
      format: 'iife',
      jsx: 'automatic',
      define: { 'process.env.NODE_ENV': '"production"' },
    }),
    build({
      stdin: {
        resolveDir,
        loader: 'css',
        contents:
          '@import "./font-faces.css"; @import "./ui/tokens.css"; @import "./styles.css"; @import "./desktop.css";',
      },
      outfile: 'prompt-nav-layout.css',
      bundle: true,
      write: false,
    }),
  ]);
  const [bundle, styles] = await assets;
  const page = await freshPage(t);
  await page.setContent('<!doctype html><html><head></head><body><div id="root"></div></body></html>');
  await page.addStyleTag({ content: styles.outputFiles[0].text });
  await page.addStyleTag({ content: bundle.outputFiles.find((file) => file.path.endsWith('.css')).text });
  await page.addStyleTag({ content: '#root { position: fixed; inset: 0; display: flex; }' });
  // A runner without a mouse would be taken for a touch reader, who has no rail.
  await page.evaluate(() => {
    window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
  });
  await page.addScriptTag({ content: bundle.outputFiles.find((file) => file.path.endsWith('.js')).text });
  return page;
}

const PANE = { id: 'pane', width: 1127, height: 781, prompts: 40, inset: 44, dock: 130 };

async function show(page, panes, direction = 'row') {
  await page.evaluate((panes, direction) => window.showPanes(panes, direction), panes, direction);
}

async function read(page, pane) {
  await show(page, [{ ...PANE, ...pane }]);
  return page.evaluate(() => window.readPane('pane'));
}

const centreOf = ({ rail }) => (rail.top + rail.bottom) / 2;

function assertRailFits(label, { rail, shell, dock }) {
  assert.ok(rail.top >= shell.top, `${label}: the rail starts under the header (${rail.top} >= ${shell.top})`);
  assert.ok(rail.bottom <= dock.top, `${label}: the rail ends above the composer (${rail.bottom} <= ${dock.top})`);
}

/** Points at the rail's first dot; the list opens. */
async function openList(page, id = 'pane') {
  const { rail } = await page.evaluate((id) => window.readPane(id), id);
  const x = (rail.left + rail.right) / 2;
  await page.mouse.move(x, rail.top + 6);
  await page.mouse.move(x, rail.top + 2);
  await page.waitForFunction(
    (id) => getComputedStyle(document.getElementById(id).querySelector('.prompt-nav-list')).opacity === '1',
    {},
    id
  );
}

test('the rail stands at one height whatever the side panel shows, however wide it is, and while the composer grows', async (t) => {
  const page = await openPage(t);
  await page.setViewport({ width: 1280, height: 900 });
  // The dock beside each panel page: the info page takes the island and the composer's line into itself.
  const panels = {
    closed: { width: 1127, dock: 130 },
    info: { width: 819, dock: 56 },
    visualization: { width: 483, dock: 130 },
    'browser, as wide as the info page': { width: 819, dock: 130 },
    files: { width: 803, dock: 142 },
  };
  const members = { 'one more line': 20, 'a queued message': 44, 'an attachment': 72, 'an approval card': 220 };
  for (const height of [781, 700]) {
    for (const prompts of [2, 7, 40]) {
      const centres = {};
      for (const [panel, pane] of Object.entries(panels)) {
        const resting = await read(page, { ...pane, height, prompts });
        assertRailFits(panel, resting);
        centres[panel] = centreOf(resting);
        for (const [member, added] of Object.entries(members)) {
          const grown = await read(page, { ...pane, height, prompts, dock: pane.dock + added });
          assertRailFits(`${panel}, ${member}`, grown);
          centres[`${panel}, ${member}`] = centreOf(grown);
        }
      }
      const [first] = Object.values(centres);
      assert.deepEqual(
        Object.entries(centres).filter(([, centre]) => Math.abs(centre - first) >= 0.5),
        [],
        `${height}px pane, ${prompts} prompts: the rail is centred at ${first} in every one`
      );
    }
  }
});

test('a dock past the rail lifts it just clear, and its open list stays whole', async (t) => {
  const page = await openPage(t);
  await page.setViewport({ width: 1280, height: 900 });
  for (const width of [483, 1127]) {
    for (const dock of [56, 130, 350, 420, 490]) {
      const label = `${width}px pane, ${dock}px dock`;
      assertRailFits(label, await read(page, { width, dock }));
      await openList(page);
      const { list, shell, rail, covered, overFade } = await page.evaluate(() => window.readPane('pane'));
      assert.ok(
        list.top >= shell.top && list.bottom <= shell.bottom,
        `${label}: the list is inside the transcript (${list.top}..${list.bottom} in ${shell.top}..${shell.bottom})`
      );
      assert.ok(list.top <= rail.top && list.bottom >= rail.bottom, `${label}: the list stands beside the whole rail`);
      assert.deepEqual(covered, [], `${label}: nothing covers a row of the list`);
      assert.ok(overFade, `${label}: the list is over the transcript's fades`);
      await page.mouse.move(width - 20, 40);
    }
  }
});

test('each split pane keeps the rail in its own height', async (t) => {
  const page = await openPage(t);
  await page.setViewport({ width: 1280, height: 900 });
  const stacked = (dock) => [
    { ...PANE, id: 'upper', height: 460, dock: 130 },
    { ...PANE, id: 'lower', height: 340, dock },
  ];
  const panes = () => page.evaluate(() => ['upper', 'lower'].map((id) => window.readPane(id)));
  await show(page, stacked(130), 'column');
  const [upper, lower] = await panes();
  assertRailFits('upper', upper);
  assertRailFits('lower', lower);
  await show(page, stacked(56), 'column');
  const after = await panes();
  assert.deepEqual(after[0].rail, upper.rail, 'the other pane’s composer moves nothing here');
  assert.deepEqual(after[1].rail, lower.rail);
});

test('a narrow gutter keeps the edge strip, at the same height', async (t) => {
  const page = await openPage(t);
  await page.setViewport({ width: 1280, height: 900 });
  const wide = await read(page, {});
  await show(page, []);
  const narrow = await read(page, { inset: 28 });
  assert.equal(wide.gutter, 'wide');
  assert.equal(narrow.gutter, 'narrow');
  assert.deepEqual([wide.rail.right - wide.rail.left, narrow.rail.right - narrow.rail.left], [36, 24]);
  assert.deepEqual([narrow.rail.top, narrow.rail.bottom], [wide.rail.top, wide.rail.bottom]);
});
