import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { testVirtualModules } from '../../../scripts/test-virtual-modules.mjs';
import { appStyles } from '../test-support/app-styles.mjs';
import { build } from '../test-support/cached-build.mjs';
import { freshContext } from '../test-support/shared-chrome.mjs';

// Two real windows of one profile, each with the renderer's own modules; the core behind both is this file.
const HARNESS = `
  import { createRoot } from 'react-dom/client';
  import { flushSync } from 'react-dom';
  import { studioSurface } from './separate/studio-surface';
  import { StudioPane } from './StudioView';
  import { readStudioAssetReferences, readStudioRecent } from './studio-draft-cache';
  import { createStudioBoard } from './studio-boards';
  import { scopedFeedPush } from '../shared/core-lanes/scoped-sections';
  window.references = readStudioAssetReferences;
  window.recent = readStudioRecent;
  window.createBoard = (name) => createStudioBoard(window.mixdogDesktop, name);
  window.scopedFeedPush = scopedFeedPush;
  const root = createRoot(document.getElementById('root'));
  const PART = { kind: 'studio' };
  window.showPane = () => flushSync(() => root.render(<StudioPane tabKey="studio" />));
  window.showNothing = () => flushSync(() => root.render(null));
  window.showSurface = (handover) =>
    flushSync(() => root.render(
      <div className="app-shell separate-frame"><div className="desktop-body"><section className="main-panel">
        <studioSurface.Surface part={PART} handover={handover} onClose={() => { window.closed = true; }} />
      </section></div></div>
    ));
  window.collect = async () => JSON.parse(JSON.stringify(await studioSurface.collect(PART)));
  window.restore = (handover) => studioSurface.restore(PART, handover);
`;

/** The preload's bridge, standing before the renderer's modules load. */
const BRIDGE = `
  const listeners = new Set();
  window.corePush = (payload) => { for (const listener of [...listeners]) listener(payload); };
  window.mixdogDesktop = {
    bootContext: { bootId: 'boot' },
    sections: {
      core: async () => false,
      snapshot: () => window.hostSnapshot(),
      subscribe: (listener) => { listeners.add(listener); return () => listeners.delete(listener); },
      call: async (method, { feedId }) => {
        if (method === 'feed/subscribe')
          queueMicrotask(() => window.corePush(window.scopedFeedPush([], { feedId, event: 'snapshot' })));
        return { absent: false };
      },
    },
    invokeCapability: (request) => window.hostInvoke(request),
    mediaUrl: (id) => '/media/' + id,
    separate: {
      on: () => () => {},
      ...(location.search === '?apart' ? { self: { part: { kind: 'studio' }, tell: (note) => window.hostTold(note) } } : {}),
    },
  };
`;

const PICTURE = `<svg xmlns="http://www.w3.org/2000/svg" width="400" height="300"><rect width="400" height="300" fill="#396"/></svg>`;

let bundled;
const bundle = () => {
  const assets = { '.woff': 'empty', '.woff2': 'empty', '.ttf': 'empty', '.svg': 'dataurl', '.png': 'dataurl' };
  bundled ??= Promise.all([
    build({
      stdin: { resolveDir: fileURLToPath(new URL('..', import.meta.url)), loader: 'tsx', contents: HARNESS },
      bundle: true,
      write: false,
      logLevel: 'error',
      format: 'iife',
      jsx: 'automatic',
      outdir: 'studio-surface',
      define: { 'process.env.NODE_ENV': '"production"', 'import.meta.url': '"http://localhost/renderer/"' },
      banner: { js: 'var process = { platform: "win32", env: {}, argv: [], versions: {} };' },
      loader: { ...assets, '.jpg': 'dataurl', '.md': 'text', '.webm': 'empty' },
      external: ['electron'],
      plugins: [
        testVirtualModules,
        {
          name: 'no-lazy-chunks',
          setup(builder) {
            builder.onResolve({ filter: /\?(worker|raw)$/ }, (args) => ({ path: args.path, namespace: 'stub' }));
            builder.onLoad({ filter: /.*/, namespace: 'stub' }, () => ({
              contents: 'export default class {};',
              loader: 'js',
            }));
            builder.onResolve({ filter: /.*/ }, (args) =>
              args.kind === 'dynamic-import' ? { path: args.path, external: true } : null
            );
          },
        },
      ],
    }),
    appStyles(),
  ]).then(([{ outputFiles }, styles]) => ({
    script: outputFiles.find((file) => file.path.endsWith('.js')).text,
    css: `${styles}\n${outputFiles.find((file) => file.path.endsWith('.css'))?.text ?? ''}`,
  }));
  return bundled;
};

const LANE = {
  id: 'mock',
  label: 'Mock',
  authType: 'api',
  authProvider: 'mock',
  authenticated: true,
  kinds: ['image'],
  image: {
    defaultModel: 'plain',
    models: [
      { id: 'plain', label: 'Plain model' },
      { id: 'fine', label: 'Fine model', edits: { area: {}, retouch: {} } },
    ],
    controls: { aspectRatio: ['1:1', '16:9'], maxReferences: 3 },
  },
  video: null,
};

const asset = (id, createdAt, extra = {}) => ({
  id,
  kind: 'image',
  lane: 'mock',
  model: 'plain',
  prompt: `Work ${id}`,
  options: { aspectRatio: '4:3' },
  mime: 'image/svg+xml',
  bytes: 100,
  createdAt,
  ...extra,
});

/** The core's store and runs, and the windows that hear of them. `answerStart` holds each start until it resolves. */
async function openCore(t, { works = 0, answerStart = async () => {} } = {}) {
  const { script, css } = await bundle();
  const shell = `<!doctype html><html lang="en"><head><style>${css} html,body,#root{height:100%;margin:0}
    #root{display:flex} #root>*{flex:1;min-width:0}</style><script>${BRIDGE}</script></head>
    <body><div id="root"></div></body></html>`;
  const server = createServer((request, response) => {
    const media = request.url.startsWith('/media/');
    response.setHeader('content-type', media ? 'image/svg+xml' : 'text/html; charset=utf-8');
    response.end(media ? PICTURE : shell);
  });
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  t.after(() => {
    server.closeAllConnections();
    server.close();
  });
  const { port } = server.address();
  const starts = [];
  const { promise: asked, resolve: heard } = Promise.withResolvers();
  const told = [];
  const boards = [];
  let assets = Array.from({ length: works }, (_, index) => asset(`work-${index}`, 1_000 - index));
  const runs = new Map();
  let revision = 0;
  const context = await freshContext(t);
  const windows = new Set();
  const setRun = async (job) => {
    const entry = { section: 'mediaJobs', key: job.id, revision: ++revision, value: job };
    runs.set(job.id, entry);
    for (const page of windows)
      await page.evaluate((entry) => {
        window.corePush({ kind: 'sections', changes: [{ section: 'mediaJobs', key: entry.key, entry }] });
      }, entry);
  };
  const answers = {
    listMediaLanes: () => [LANE],
    getMediaDefault: (kind) => (kind === 'image' ? { lane: 'mock', model: 'plain' } : null),
    readMediaAsset: () => ({ base64: Buffer.from(PICTURE).toString('base64'), mime: 'image/svg+xml' }),
    listMediaAssets: ({ kind, boardId, offset = 0, limit = 60 } = {}) => {
      const rows = assets.filter((row) => row.kind === kind && (!boardId || row.boardId === boardId));
      return { assets: rows.slice(offset, offset + limit), total: rows.length };
    },
    listMediaBoards: () => ({ boards, total: assets.length }),
    listMediaJobs: () => [...runs.values()].map((entry) => entry.value),
    createMediaBoard: (name) => {
      const board = { id: `board-${boards.length + 1}`, name, createdAt: boards.length, count: 0 };
      boards.push(board);
      return board;
    },
    deleteMediaAsset: (id) => {
      assets = assets.filter((row) => row.id !== id);
      return { deleted: true };
    },
    startMediaJob: async (request) => {
      starts.push(request);
      heard();
      const id = `run-${starts.length}`;
      const { lane, kind, model, options, prompt } = request;
      const job = {
        id,
        status: 'running',
        kind,
        lane,
        model,
        options,
        prompt,
        progress: 0,
        assetId: null,
        error: null,
      };
      job.startedAt = 2_000;
      await setRun(job);
      await answerStart();
      return job;
    },
  };
  const openWindow = async ({ apart = false, width = 900, height = 700 } = {}) => {
    const page = await context.newPage();
    page.setDefaultTimeout(10_000);
    page.on('pageerror', (error) => assert.fail(error.stack ?? error.message));
    await page.setViewport({ width, height });
    await page.setUserAgent(`${await context.browser().userAgent()} Electron/40.0.0`);
    await page.exposeFunction('hostSnapshot', () => ({ status: 'ready', entries: [...runs.values()] }));
    await page.exposeFunction('hostInvoke', async ({ capability, args = [] }) => ({
      ok: true,
      value: await answers[capability]?.(...args),
    }));
    await page.exposeFunction('hostTold', (note) => void told.push(note));
    await page.goto(`http://localhost:${port}/shell${apart ? '?apart' : ''}`);
    await page.addScriptTag({ content: script });
    windows.add(page);
    return page;
  };
  return {
    starts,
    /** The first start came. */
    asked,
    told,
    boards,
    openWindow,
    end: (page) => {
      windows.delete(page);
      return page.close();
    },
    /** The run ends with one picture. */
    finish: async (id) => {
      const job = runs.get(id).value;
      assets = [asset(`${id}-made`, 3_000, { jobId: id, prompt: job.prompt, model: job.model }), ...assets];
      await setRun({ ...job, status: 'done', progress: 1, assetId: `${id}-made`, assetIds: [`${id}-made`] });
    },
  };
}

const collect = (page) => page.evaluate(() => window.collect());
/** The Studio leaves `from` for a separate window. */
async function moveOut(core, from, handover, size) {
  const apart = await core.openWindow({ apart: true, ...size });
  await apart.evaluate((handover) => window.showSurface(handover), handover);
  await from.evaluate(() => window.showNothing());
  await standing(apart);
  return apart;
}
/** The separate window ends and its Studio stands in `main` again. */
async function moveBack(core, apart, main) {
  const handover = await collect(apart);
  await main.evaluate((handover) => {
    window.restore(handover);
    window.showPane();
  }, handover);
  await core.end(apart);
  await standing(main);
}

const PROMPT = '.studio-composer textarea';
const standing = (page) =>
  page.waitForFunction(
    () =>
      document.querySelector('.studio-model-trigger')?.textContent.includes(' model') &&
      !document.querySelector('.studio-model-trigger').textContent.includes('Select')
  );
const prompt = (page) => page.$eval(PROMPT, (field) => field.value);
const modelShown = (page) => page.$eval('.studio-model-trigger', (button) => button.textContent.trim());
const attached = (page) => page.$$eval('.studio-ref-open', (chips) => chips.length);
/** The tiles in sight become these: works and runs by id. */
const tilesBecome = async (page, expected) => {
  const shown = () => page.$$eval('.studio-tile', (nodes) => nodes.map((node) => node.dataset.studioAssetId).join());
  const until = Date.now() + 10_000;
  while ((await shown()) !== expected.join() && Date.now() < until) await new Promise((next) => setTimeout(next, 20));
  assert.equal(await shown(), expected.join());
};
const attach = async (page, name, color) => {
  const before = await attached(page);
  await page.$eval(
    '.studio-root input[type="file"]',
    (input, name, color) => {
      const bytes = `<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"><rect width="8" height="8" fill="${color}"/></svg>`;
      const transfer = new DataTransfer();
      transfer.items.add(new File([bytes], name, { type: 'image/svg+xml' }));
      input.files = transfer.files;
      input.dispatchEvent(new Event('change', { bubbles: true }));
    },
    name,
    color
  );
  await page.waitForFunction((want) => document.querySelectorAll('.studio-ref-open').length === want, {}, before + 1);
};
const pickModel = async (page, label) => {
  await page.click('.studio-model-trigger');
  await page.waitForSelector('.model-catalog-panel');
  await page.evaluate((label) => {
    const rows = [...document.querySelectorAll('.model-catalog-panel button, .model-catalog-panel [role="option"]')];
    rows.find((row) => row.textContent.includes(label)).click();
  }, label);
  await page.waitForFunction(
    (label) => document.querySelector('.studio-model-trigger').textContent.includes(label),
    {},
    label
  );
};
const showMain = async (core) => {
  const main = await core.openWindow();
  await main.evaluate(() => window.showPane());
  await standing(main);
  return main;
};
const generate = (page) => page.click('.studio-composer .send-button');

test('a run goes on through the move out and back: asked for once, shown once, its picture kept with its inputs', async (t) => {
  let answer = () => {};
  const core = await openCore(t, {
    answerStart: () =>
      new Promise((resolve) => {
        answer = resolve;
      }),
  });
  const main = await showMain(core);
  await main.type(PROMPT, 'a red lantern');
  await attach(main, 'lantern.svg', 'red');
  await generate(main);
  await core.asked;

  // The start is unanswered as the Studio leaves; it answers while the state is gathered.
  const asked = collect(main);
  setTimeout(() => answer(), 150);
  const handover = await asked;
  assert.equal(handover.studio.jobs.length, 1);
  assert.equal(handover.studio.jobs[0].request.references.length, 1, 'the run can be asked for again as it was');
  assert.equal('url' in handover.studio.jobs[0].request.references[0], false, 'each picture crosses once');
  const apart = await moveOut(core, main, handover);
  await tilesBecome(apart, ['run-1']);

  await moveBack(core, apart, main);
  await tilesBecome(main, ['run-1']);
  await core.finish('run-1');
  await tilesBecome(main, ['run-1-made']);
  assert.equal(core.starts.length, 1);
  await main.waitForFunction(async () => (await window.references('run-1-made'))?.length === 1);
});

test('a start that answers after the Studio left still shows once where it stands, and its inputs with it', async (t) => {
  let answer = () => {};
  const core = await openCore(t, {
    answerStart: () =>
      new Promise((resolve) => {
        answer = resolve;
      }),
  });
  const main = await showMain(core);
  await main.type(PROMPT, 'a slow boat');
  await generate(main);
  await core.asked;
  const handover = await collect(main);
  const apart = await moveOut(core, main, handover);
  answer();
  await tilesBecome(apart, ['run-1']);
  await apart.waitForFunction(async () => (await window.collect()).studio.jobs[0]?.request?.prompt === 'a slow boat');
  await core.finish('run-1');
  await tilesBecome(apart, ['run-1-made']);
  assert.equal(core.starts.length, 1);
});

test('an unsent prompt, its files, the chosen model and the place in the gallery come through both moves', async (t) => {
  const core = await openCore(t, { works: 60 });
  const main = await showMain(core);
  await pickModel(main, 'Fine model');
  await main.type(PROMPT, 'not sent yet');
  await attach(main, 'one.svg', 'red');
  await attach(main, 'two.svg', 'blue');
  await main.waitForFunction(() => document.querySelectorAll('.studio-tile').length >= 20);
  const place = (page) =>
    page.$eval('.studio-results', (results) => {
      const top = results.getBoundingClientRect().top;
      const first = [...results.querySelectorAll('.studio-tile')].find(
        (tile) => tile.getBoundingClientRect().bottom > top
      );
      return { id: first.dataset.studioAssetId, offset: Math.round(first.getBoundingClientRect().top - top) };
    });
  await main.$eval('.studio-results', (results) => {
    results.scrollTop = 700;
  });
  const before = await place(main);
  assert.notEqual(before.id, 'work-0');

  const apart = await moveOut(core, main, await collect(main), { width: 920, height: 680 });
  const check = async (page) => {
    await page.waitForFunction((id) => document.querySelector(`[data-studio-asset-id="${id}"]`), {}, before.id);
    assert.equal(await prompt(page), 'not sent yet');
    assert.equal(await attached(page), 2);
    assert.match(await modelShown(page), /Fine model/, "the core's default does not take the choice's place");
  };
  await check(apart);
  assert.deepEqual(await place(apart), before);
  await apart.type(PROMPT, ', then more');
  await moveBack(core, apart, main);
  assert.equal(await prompt(main), 'not sent yet, then more');
  assert.equal(await attached(main), 2);
  assert.match(await modelShown(main), /Fine model/);
  assert.equal((await place(main)).id, before.id);
  assert.equal(core.starts.length, 0);
});

test('the opened picture and an edit in progress come along', async (t) => {
  const core = await openCore(t, { works: 3 });
  const main = await showMain(core);
  await main.waitForSelector('[data-studio-asset-id="work-1"] .studio-tile-open');
  await main.$eval('[data-studio-asset-id="work-1"] .studio-tile-open', (button) => button.click());
  await main.waitForSelector('.studio-detail-edit');
  await main.evaluate(() => {
    [...document.querySelectorAll('.studio-detail-edit')].find((button) => /area/i.test(button.textContent)).click();
  });
  const canvas = await main.waitForSelector('.studio-paint canvas');
  const box = await canvas.boundingBox();
  await main.mouse.move(box.x + 40, box.y + 40);
  await main.mouse.down();
  await main.mouse.move(box.x + 120, box.y + 80, { steps: 4 });
  await main.mouse.up();
  await main.type('.studio-paint-prompt', 'make it blue');
  const ink = (page) =>
    page.$eval('.studio-paint canvas', (canvas) => {
      const { data } = canvas.getContext('2d').getImageData(0, 0, canvas.width, canvas.height);
      return data.reduce((sum, value, index) => sum + (index % 4 === 3 && value ? 1 : 0), 0);
    });
  const painted = await ink(main);
  assert.ok(painted > 0);

  const apart = await moveOut(core, main, await collect(main));
  const check = async (page) => {
    await page.waitForFunction(() => !document.querySelector('.studio-paint-go')?.disabled);
    await page.waitForSelector('.studio-paint canvas');
    assert.equal(await page.$eval('.studio-paint-prompt', (field) => field.value), 'make it blue');
    assert.equal(await ink(page), painted);
  };
  await check(apart);
  await moveBack(core, apart, main);
  await check(main);
  await main.$eval('.studio-paint .studio-detail-close', (button) => button.click());
  await main.waitForSelector('.studio-detail:not(.studio-paint)');
  assert.equal(core.starts.length, 0);
});

test('two windows change the boards and the files used lately without losing what the other did', async (t) => {
  const core = await openCore(t, { works: 2 });
  const main = await showMain(core);
  const apart = await core.openWindow({ apart: true });
  await apart.evaluate(() => window.showSurface({}));
  await standing(apart);
  await tilesBecome(apart, ['work-0', 'work-1']);
  await Promise.all([
    main.evaluate(() => window.createBoard('Lanterns')),
    apart.evaluate(() => window.createBoard('Boats')),
  ]);
  await apart.waitForFunction(() => {
    const list = document.querySelector('.studio-window .sidebar')?.textContent ?? '';
    return list.includes('Lanterns') && list.includes('Boats');
  });
  await Promise.all([attach(main, 'one.svg', 'red'), attach(apart, 'two.svg', 'blue')]);
  await main.waitForFunction(async () => (await window.recent()).length === 2, { polling: 50 });
});

test('the window shows its list at the left at the full height, at its first size and its least', async (t) => {
  const core = await openCore(t, { works: 6 });
  for (const [width, height] of [
    [920, 680],
    [680, 520],
  ]) {
    const page = await core.openWindow({ apart: true, width, height });
    await page.evaluate(() => window.showSurface({}));
    await standing(page);
    await tilesBecome(page, ['work-0', 'work-1', 'work-2', 'work-3', 'work-4', 'work-5']);
    if (process.env.STUDIO_SHOTS) await page.screenshot({ path: `${process.env.STUDIO_SHOTS}/${width}.png` });
    const { list, pane, composer } = await page.evaluate(() => {
      const box = (selector) => document.querySelector(selector).getBoundingClientRect().toJSON();
      return {
        list: box('.studio-window .sidebar'),
        pane: box('.studio-window .pane-cell'),
        composer: box('.studio-composer'),
      };
    });
    assert.ok(list.left < 5 && list.height > height - 10, `the list fills the left: ${JSON.stringify(list)}`);
    assert.ok(pane.left >= list.right - 1 && pane.right <= width, `${width}: ${JSON.stringify({ list, pane })}`);
    assert.ok(composer.left >= pane.left && composer.right <= pane.right && composer.bottom <= height);
    await core.end(page);
  }
});
