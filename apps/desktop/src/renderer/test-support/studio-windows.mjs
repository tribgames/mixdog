import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { after } from 'node:test';
import { fileURLToPath } from 'node:url';
import { createStudioStarts } from '../../main/separate/studio-starts.ts';
import { testVirtualModules } from '../../../scripts/test-virtual-modules.mjs';
import { appStyles } from './app-styles.mjs';
import { build } from './cached-build.mjs';
import { pageAssets } from './page-assets.mjs';
import { sharedBrowser } from './shared-chrome.mjs';
import { clearOrigin, openBeside, openKeeper } from './warm-pages.mjs';

// Two real windows of one profile, each with the renderer's own modules; the core behind both is this file.
const HARNESS = `
  import { createRoot } from 'react-dom/client';
  import { flushSync } from 'react-dom';
  import { studioSurface } from './separate/studio-surface';
  import { StudioPane } from './StudioView';
  import { readStudioAssetReferences, readStudioRecent } from './studio-draft-cache';
  import { createStudioBoard } from './studio-boards';
  import { StudioRecentRow } from './studio-attach-menu';
  import { StudioWaySlots } from './studio-reference-ways';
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
  const WAY = { ways: [], way: 'm2v', rework: false, required: false, onPick() {} };
  const slots = { onAttach() {}, onOpenReference: async () => {}, onSlotMove() {}, onSlotRemove() {} };
  /** The pictures in a video way's slots, in the panel and in the composer, and as the files used lately. */
  window.showPlaces = (references) =>
    flushSync(() => root.render(
      <div style={{ flex: 'none', width: 280 }}>
        {['rail', 'composer'].map((place) => (
          <StudioWaySlots key={place} {...slots} choice={WAY} room={{ image: 6, video: 0, audio: 0 }} clips={[]}
            references={references} place={place} />
        ))}
        <StudioRecentRow items={references.map((item) => ({ kind: 'image', item }))} refusal={() => null}
          onPick={() => {}} onForget={() => {}} />
      </div>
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
      studioStarts: {
        start: (id, input) => window.hostStart(id, input),
        answer: (id) => window.hostAnswer(id),
        heard: (id) => void window.hostHeard(id),
      },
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
  ]).then(([{ outputFiles }, styles]) => {
    const script = outputFiles.find((file) => file.path.endsWith('.js')).text;
    return {
      script,
      install: pageAssets(script, ''),
      css: `${styles}\n${outputFiles.find((file) => file.path.endsWith('.css'))?.text ?? ''}`,
    };
  });
  return bundled;
};

/** The file's one profile: where its windows load from, and for each of the two a page whose process has compiled the app
 *  (openBeside). */
let profile;
after(async () => {
  const { server } = (await profile) ?? {};
  server?.closeAllConnections();
  server?.close();
});
const openProfile = () =>
  (profile ??= (async () => {
    const { css } = await bundle();
    const shell = `<!doctype html><html lang="en"><head><style>${css} html,body,#root{height:100%;margin:0}
    #root{display:flex} #root>*{flex:1;min-width:0}</style><script>${BRIDGE}</script></head>
    <body><div id="root"></div></body></html>`;
    const server = createServer((request, response) => {
      const media = request.url.startsWith('/media/');
      response.setHeader('content-type', media ? 'image/svg+xml' : 'text/html; charset=utf-8');
      response.end(media ? PICTURE : shell);
    });
    await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
    const origin = `http://localhost:${server.address().port}`;
    const context = await (await sharedBrowser()).createBrowserContext();
    return { server, origin, main: await openKeeper(context, origin), apart: await openKeeper(context, origin) };
  })());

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

export const asset = (id, createdAt, extra = {}) => ({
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

/** The core's store and runs, and the windows that hear of them. `beforeRun` holds each start, by its number, before
 *  its run exists, `answerStart` its answer after that. `kind`: what the lane makes and every
 *  work is. `modelOf`: the model the core runs instead of the one asked. */
export async function openCore(
  t,
  {
    works = 0,
    kind: madeKind = 'image',
    references = 3,
    beforeRun = async () => {},
    answerStart = async () => {},
    modelOf = (model) => model,
  } = {}
) {
  const { script, install } = await bundle();
  const { origin, ...keepers } = await openProfile();
  await clearOrigin(keepers.main, origin);
  const starts = [];
  const { promise: asked, resolve: heard } = Promise.withResolvers();
  const { promise: answered, resolve: hasAnswered } = Promise.withResolvers();
  const told = [];
  const boards = [];
  let assets = Array.from({ length: works }, (_, index) => asset(`work-${index}`, 1_000 - index, { kind: madeKind }));
  const runs = new Map();
  let revision = 0;
  const opened = [];
  t.after(() => Promise.all(opened.map((page) => page.isClosed() || page.close())));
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
    listMediaLanes: () => [
      {
        ...LANE,
        kinds: [madeKind],
        image: null,
        [madeKind]: { ...LANE.image, controls: { ...LANE.image.controls, maxReferences: references } },
      },
    ],
    getMediaDefault: (kind) => (kind === madeKind ? { lane: 'mock', model: 'plain' } : null),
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
      const number = starts.length;
      const id = `run-${number}`;
      await beforeRun(number);
      const { lane, kind, model, options, prompt } = request;
      const job = {
        id,
        status: 'running',
        kind,
        lane,
        model: modelOf(model),
        options,
        prompt,
        progress: 0,
        assetId: null,
        error: null,
      };
      job.startedAt = 2_000;
      await setRun(job);
      await answerStart(number);
      hasAnswered();
      return job;
    },
  };
  const studioStarts = createStudioStarts((input) => answers.startMediaJob(input));
  const openWindow = async ({ apart = false, width = 900, height = 700 } = {}) => {
    const page = await openBeside(apart ? keepers.apart : keepers.main);
    opened.push(page);
    page.setDefaultTimeout(10_000);
    page.on('pageerror', (error) => assert.fail(error.stack ?? error.message));
    await page.setViewport({ width, height });
    await page.setUserAgent(`${await page.browser().userAgent()} Electron/40.0.0`);
    await page.exposeFunction('hostSnapshot', () => ({ status: 'ready', entries: [...runs.values()] }));
    await page.exposeFunction('hostInvoke', async ({ capability, args = [] }) => ({
      ok: true,
      value: await answers[capability]?.(...args),
    }));
    await page.exposeFunction('hostStart', (id, input) => studioStarts.start(id, input));
    await page.exposeFunction('hostAnswer', (id) => studioStarts.answer(id));
    await page.exposeFunction('hostHeard', (id) => studioStarts.heard(id));
    await page.exposeFunction('hostTold', (note) => void told.push(note));
    await page.goto(`${origin}/shell${apart ? '?apart' : ''}`);
    await install(page);
    windows.add(page);
    return page;
  };
  return {
    script,
    starts,
    /** The first start came. */
    asked,
    /** The first start was answered. */
    answered,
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

export const collect = (page) => page.evaluate(() => window.collect());
/** The Studio leaves `from` for a separate window. */
export async function moveOut(core, from, handover, size) {
  const apart = await core.openWindow({ apart: true, ...size });
  await apart.evaluate((handover) => window.showSurface(handover), handover);
  await from.evaluate(() => window.showNothing());
  await standing(apart);
  return apart;
}
/** The separate window ends and its Studio stands in `main` again. */
export async function moveBack(core, apart, main) {
  const handover = await collect(apart);
  await main.evaluate((handover) => {
    window.restore(handover);
    window.showPane();
  }, handover);
  await core.end(apart);
  await standing(main);
}

export const PROMPT = '.studio-composer textarea';
export const standing = (page) =>
  page.waitForFunction(
    () =>
      document.querySelector('.studio-model-trigger')?.textContent.includes(' model') &&
      !document.querySelector('.studio-model-trigger').textContent.includes('Select')
  );
export const prompt = (page) => page.$eval(PROMPT, (field) => field.value);
export const modelShown = (page) => page.$eval('.studio-model-trigger', (button) => button.textContent.trim());
export const attached = (page) => page.$$eval('.studio-ref-open', (chips) => chips.length);
/** The tiles in sight become these: works and runs by id. */
export const tilesBecome = async (page, expected) => {
  const shown = () => page.$$eval('.studio-tile', (nodes) => nodes.map((node) => node.dataset.studioAssetId).join());
  const until = Date.now() + 10_000;
  while ((await shown()) !== expected.join() && Date.now() < until) await new Promise((next) => setTimeout(next, 20));
  assert.equal(await shown(), expected.join());
};
export const attach = async (page, name, color) => {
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
export const pickModel = async (page, label) => {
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
export const showMain = async (core) => {
  const main = await core.openWindow();
  await main.evaluate(() => window.showPane());
  await standing(main);
  return main;
};
export const generate = (page) => page.click('.studio-composer .send-button');
