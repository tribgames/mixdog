import assert from 'node:assert/strict';
import test from 'node:test';
import { installHeightMotion } from './test-support/height-motion.mjs';
import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: [
    'navigator',
    'Element',
    'HTMLElement',
    'Node',
    'window',
    'sessionStorage',
    'MouseEvent',
    'Event',
    'CustomEvent',
  ],
});
window.mixdogDesktop = {};

const sizes = await import('./transcript-virtual-cache.ts');
const cards = await import('./visualize-card-model.ts');
const tweaks = await import('./visualize-tweaks-store.ts');
const places = await import('./agent-activity-model.ts');
const disclosures = await import('./transcript-tool-ui.tsx');
const pages = await import('./visualize-page-memory.ts');
const work = await import('./working-line.ts');
const { totalBudgetedChars, enforceRendererCacheBudget } = await import('./renderer-cache-budget.ts');
const { runIdleReclaim } = await import('./idle-reclaim.ts');
await import('./visualize-store.ts');

const rows = (session, count) =>
  Array.from({ length: count }, (_, index) => ({
    key: `${session}:row-${index}`,
    index,
    start: index * 60,
    end: (index + 1) * 60,
    size: 60,
  }));

test('row sizes: a bounded number over every conversation, counted in the budget, gone at the idle reclaim', () => {
  const before = totalBudgetedChars();
  for (let session = 0; session < 16; session += 1) {
    for (const width of [500, 700, 900]) {
      sizes.rememberTranscriptVirtualMeasurements(`s${session}`, rows(`s${session}`, 2_000), width);
    }
  }
  assert.ok(sizes.transcriptVirtualCacheStats().rows <= 20_000, 'not 16 × 3 × 2,000');
  assert.equal(sizes.readTranscriptVirtualSnapshot('s15', 900).measurements.length, 2_000, 'the last one is whole');
  assert.ok(totalBudgetedChars() - before > 20_000 * 32);

  sizes.rememberTranscriptVirtualMeasurements('long', rows('long', 30_000), 900);
  const long = sizes.readTranscriptVirtualSnapshot('long', 900).measurements;
  assert.equal(long.length, 20_000);
  assert.equal(long.at(-1).index, 29_999, 'a conversation opens at its end');

  enforceRendererCacheBudget(0);
  assert.equal(sizes.transcriptVirtualCacheStats().rows, 0);
  sizes.rememberTranscriptVirtualMeasurements('s1', rows('s1', 10), 900);
  runIdleReclaim();
  assert.deepEqual(sizes.transcriptVirtualCacheStats(), { sessions: 0, rows: 0 });
});

test('visualize cards: the conversations and versions remembered are bounded; idle keeps none nobody shows', () => {
  for (let session = 0; session < 200; session += 1) {
    const calls = Array.from({ length: 30 }, (_, index) => ({
      id: `c${index}`,
      callId: `c${index}`,
      tabId: `t${index}`,
    }));
    cards.noteVisualizeCards(`v${session}`, calls);
    for (const call of calls) cards.visualizeCardOwnVersion(`v${session}`, call, 2, true);
  }
  const held = cards.visualizeCardMemoryStats();
  assert.equal(held.sessions, 64);
  assert.ok(held.versions <= 64 * 30 && held.versions <= 2_000);
  assert.equal(cards.visualizeCardOwnVersion('v199', { id: 'c1', tabId: 't1' }, 0, false), 2, 'the newest is known');
  runIdleReclaim();
  assert.deepEqual(cards.visualizeCardMemoryStats(), { sessions: 0, versions: 0, titles: 0, turns: 0 });
});

test('visualize controls: bounded declarations and values; idle drops the declarations, never a value', () => {
  const block = JSON.stringify([{ id: 'size', type: 'range', var: '--size', min: 10, max: 20, step: 2, default: 14 }]);
  tweaks.setVisualizeTweakDefs('k', 't0', 0, block);
  const [size] = tweaks.visualizePaneTweaks('k', 't0', 0);
  for (let tab = 0; tab < 400; tab += 1) {
    tweaks.setVisualizeTweakDefs('k', `t${tab}`, 0, block);
    tweaks.setVisualizeTweakValue('k', `t${tab}`, 0, 0, size, '18');
  }
  assert.deepEqual(tweaks.visualizeTweakStats(), { defs: 64, values: 256 });
  runIdleReclaim();
  assert.deepEqual(tweaks.visualizeTweakStats(), { defs: 0, values: 256 });
  assert.deepEqual(tweaks.visualizeTweakValues('k', 't399', 0, 0), { size: '18' });
  tweaks.resetVisualizeTweakStore();
});

test('agent places: a bounded number of conversations, each whole or gone', () => {
  const agent = (n) => ({ tag: `worker${n}`, agent: 'worker', sessionId: `run-${n}` });
  for (let owner = 0; owner < 200; owner += 1) {
    places.noteSessionClears(`o${owner}`, 0);
    for (let n = 0; n < 5; n += 1) places.agentPlace(`o${owner}`, agent(n));
    places.agentKindPlace(`o${owner}`, 'worker');
  }
  const held = places.agentPlaceStats();
  assert.deepEqual(held, { owners: 64, places: 64 * 5, kinds: 64, clears: 64 });
  runIdleReclaim();
  assert.deepEqual(places.agentPlaceStats(), held, 'an order cannot be made again');
});

test('opened tool rows of a conversation that was left go at the idle reclaim; a mounted one keeps its own', async (t) => {
  const { default: React, act } = await import('react');
  const { createRoot } = await import('react-dom/client');
  const { useConversationTranscriptIdentity } = await import('./use-conversation-transcript-identity.ts');
  globalThis.IS_REACT_ACT_ENVIRONMENT = true;
  const node = document.createElement('div');
  document.body.append(node);
  const motion = installHeightMotion(window, () => undefined, { reduced: true });
  const root = createRoot(node);
  t.after(async () => {
    await act(async () => root.unmount());
    motion.restore();
  });
  const item = { id: 'call', kind: 'tool', name: 'shell', args: { command: 'ls' }, result: 'a\nb', status: 'done' };
  const Conversation = ({ id }) => {
    useConversationTranscriptIdentity({
      transcriptSessionKey: id,
      transcriptPending: false,
      timelineMounted: { current: true },
      suppressDraftSubmitPaintHandoff: { current: false },
    });
    return React.createElement(disclosures.ToolActivityGroup, { items: [item], disclosureScope: id });
  };
  const show = (ids) =>
    act(async () => root.render(ids.map((id) => React.createElement(Conversation, { key: id, id }))));
  await show(['left', 'kept']);
  for (const header of node.querySelectorAll('.tool-activity-header')) await act(async () => header.click());
  assert.equal(disclosures.toolDisclosureCount(), 2);
  for (const id of ['left', 'kept']) work.setOpenedWork(id, 'turn');
  await show(['kept']);
  runIdleReclaim();
  assert.equal(disclosures.toolDisclosureCount(), 1);
  assert.deepEqual(['left', 'kept'].map(work.openedWorkOf), ['', 'turn'], 'and the turn whose work stood open there');
});

test('visualize pages: their number and the characters of what the user filled in are bounded', () => {
  pages.resetVisualizePageMemory();
  const key = (n) => pages.visualizePageKey('p', `t${n}`, 0, { target: 'a.html' });
  for (let n = 0; n < 200; n += 1) pages.rememberVisualizePage(key(n), { y: n });
  assert.equal(pages.visualizePageMemoryStats().pages, 64);
  assert.equal(pages.visualizePageRecord(key(199)).y, 199);
  const text = 'x'.repeat(4_000);
  const fields = Array.from({ length: 64 }, (_, index) => ({ selector: `#f${index}`, value: text }));
  for (let n = 0; n < 40; n += 1) pages.rememberVisualizePage(key(n), { fields });
  assert.ok(pages.visualizePageMemoryStats().chars <= 512 * 1024 + 64 * 200);
  assert.equal(pages.visualizePageRecord(key(39)).fields.length, 64);
  const before = pages.visualizePageMemoryStats();
  runIdleReclaim();
  assert.deepEqual(pages.visualizePageMemoryStats(), before, 'nothing of the user’s goes at the idle reclaim');
  pages.resetVisualizePageMemory();
});

test('return pictures: at most 16, trimmed with the cache budget, only of pages still open', () => {
  pages.resetVisualizePageMemory();
  const key = (n) => pages.visualizePageKey('r', `t${n}`, 0, { target: 'a.html' });
  const picture = `data:image/webp;base64,${'A'.repeat(50_000)}`;
  const before = totalBudgetedChars();
  for (let n = 0; n < 40; n += 1) {
    pages.rememberVisualizePage(key(n), {});
    pages.rememberVisualizePagePicture(key(n), picture);
  }
  assert.equal(pages.visualizePageMemoryStats().pictures, 16);
  assert.ok(totalBudgetedChars() - before < 17 * 50_200);
  assert.equal(pages.visualizePagePicture(key(39)), picture);
  pages.rememberVisualizePagePicture(key(99), picture);
  assert.equal(
    pages.visualizePagePicture(key(99)),
    undefined,
    'a picture that arrives after its tab closed is dropped'
  );
  enforceRendererCacheBudget(0);
  assert.equal(pages.visualizePageMemoryStats().pictures, 0);
  pages.resetVisualizePageMemory();
});
