// When a turn's changes card and preview card come into its row. Both are drawn from the turn's own record (`turndone.changes`
// or its write/visualize calls) in the frame its end is drawn in, with its footer; what the core and the panel answer later
// only fills them in, in place. Neither a changes read nor the visualize panel blocks session reveal.
import assert from 'node:assert/strict';
import test from 'node:test';
import { act } from 'react';
import { DESKTOP_TOAST_EVENT } from './desktop-toasts.tsx';
import { enforceRendererCacheBudget } from './renderer-cache-budget.ts';
import { easedAt, installHeightMotion } from './test-support/height-motion.mjs';
import { mountTranscriptPane } from './test-support/transcript-pane.mjs';
import { resetVisualizeCardMemory } from './visualize-card-model.ts';
import {
  applyVisualizeEvent,
  isVisualizeStateRehydrating,
  releaseVisualizeSession,
  resetVisualizePanelMemory,
  resyncVisualizeStates,
  subscribe,
} from './visualize-store.ts';

const ROOT = 'C:/Project/app';
const earlierTurn = [
  { kind: 'user', id: 'u0', checkpointId: 'cp0', text: 'Make page', at: 500 },
  {
    kind: 'tool',
    id: 'vis0',
    name: 'visualize',
    args: { action: 'open', input: { targets: [`${ROOT}/site/page.html`], label: 'Earlier' } },
    result: `Showing ${ROOT}/site/page.html (html) in the side panel as tab v0.`,
    status: 'done',
    startedAt: 600,
    completedAt: 700,
  },
  { kind: 'assistant', id: 'a0', text: 'Opened [site/page.html](site/page.html).', at: 800 },
  {
    kind: 'turndone',
    id: 'd0',
    status: 'done',
    verb: 'Completed',
    checkpointId: 'cp0',
    finalAssistantId: 'a0',
    at: 850,
  },
];
const prompt = { kind: 'user', id: 'u1', checkpointId: 'cp1', text: 'Build the page', at: 1_000 };
const openOf = (extra = {}) => ({
  kind: 'tool',
  id: 'vis1',
  name: 'visualize',
  args: { action: 'open', input: { targets: ['site/a.html'], label: 'Page' } },
  result: 'Showing site/a.html (html) in the side panel as tab v1.',
  status: 'done',
  startedAt: 1_100,
  completedAt: 1_200,
  ...extra,
});
/** A `write` of the turn: its own rows name the file, so its changes card is drawn before the core's read answers. */
const edit = (id, path, at) => ({
  kind: 'tool',
  id,
  name: 'write',
  args: { path, content: 'one\ntwo\nthree\n' },
  result: 'ok',
  status: 'done',
  startedAt: at,
  completedAt: at + 50,
});
const reply = { kind: 'assistant', id: 'a1', text: 'The page is built.', at: 1_500 };
const end = {
  kind: 'turndone',
  id: 'd1',
  status: 'done',
  verb: 'Completed',
  checkpointId: 'cp1',
  finalAssistantId: 'a1',
  at: 1_550,
};
const file = (path) => ({ path, status: 'M', additions: 2, deletions: 1, state: 'applied', revertable: true });
const tab = (id, target) => ({ id, label: id, revision: 1, panes: [{ kind: 'html', target, url: '' }] });
/** A panel whose tabs show site/page.html (an earlier turn's) and the turn's own site/a.html. */
const panel = (sessionId) => ({
  sessionId,
  tabs: [tab('v0', `${ROOT}/site/page.html`), tab('v1', 'site/a.html')],
  active: 'v1',
});

async function mountPane(t, options) {
  resetVisualizeCardMemory();
  resetVisualizePanelMemory();
  resyncVisualizeStates([]);
  t.after(() =>
    act(() => {
      for (const id of ['s1', 'owner']) releaseVisualizeSession(id);
      resetVisualizeCardMemory();
      resyncVisualizeStates([]);
      resetVisualizePanelMemory();
    })
  );
  return mountTranscriptPane(t, options);
}

/** The session's visualize state, let go while it was off screen: the host is asked for it again when it is read. */
async function evicted(view, sessionId, read) {
  await act(async () => applyVisualizeEvent({ sessionId, state: panel(sessionId) }));
  enforceRendererCacheBudget(0);
  assert.equal(isVisualizeStateRehydrating(sessionId), true, 'the state is let go');
  view.dom.window.mixdogDesktop.visualizeState = read;
}

/** Resolves once `ready()` holds, told by the store. */
const storeSays = (ready) =>
  new Promise((resolve) => {
    const off = subscribe(() => {
      if (!ready()) return;
      off();
      resolve();
    });
  });

/** What the reader sees of the turn now: its band, and on its reply row the footer, cards, and tile open/closed states. */
function seen(view) {
  const row = view.document.querySelector('[data-row-key="s1:a1"]');
  const tiles = [...(row?.querySelectorAll('.transcript-visualize-tile') ?? [])];
  return {
    band: view.rows.some((candidate) => candidate._tag === 'Thinking'),
    footer: Boolean(row?.querySelector('.response-footer')),
    changes: row?.querySelector('.turn-changes-card')?.dataset.fileCount ?? null,
    tiles: tiles.length,
    tileStates: tiles.map((tile) => tile.dataset.visualizeCard),
  };
}
const held = (view) => Boolean(view.document.querySelector('[data-row-key="s1:a1"] [data-transcript-pending="read"]'));

/** Every frame seen on entering a conversation: never held on a changes read, and every frame draws the row as it stays. */
function assertEnteredWhole(frames, rest, label) {
  for (const [at, frame] of frames.entries()) {
    assert.equal(frame.held, false, `${label}: frame ${at} is never held on a changes read`);
    assert.deepEqual(frame.seen, rest, `${label}: frame ${at} draws the row as it stays`);
  }
}

/** The frames from a turn's end on, all seen: each one draws its end whole, as it stays. */
function assertEndDrawnOnce(frames, rest, label) {
  frames.forEach((frame, at) => {
    assert.deepEqual(frame, rest, `${label}: frame ${at}`);
  });
}

test("a return to a session whose visualize state was let go: every frame seen draws the turn's preview and changes cards as they stay", async (t) => {
  const view = await mountPane(t);
  view.files = (cp) => (cp === 'cp1' ? [file('src/a.ts'), file('site/page.html')] : []);
  let answer;
  await evicted(view, 's1', () => new Promise((resolve) => (answer = resolve)));
  const linkedReply = { ...reply, text: 'Updated [the page](site/page.html) and src/a.ts.' };
  const sealedEnd = {
    ...end,
    changes: {
      root: ROOT,
      files: [
        { path: 'site/page.html', status: 'M', additions: 2, deletions: 1, state: 'applied' },
        { path: 'src/a.ts', status: 'M', additions: 2, deletions: 1, state: 'applied' },
      ],
    },
  };
  const items = [
    prompt,
    openOf(),
    edit('e1', 'src/a.ts', 1_300),
    edit('e2', 'site/page.html', 1_350),
    linkedReply,
    sealedEnd,
  ];
  const frames = [];
  const frame = () => frames.push({ held: held(view), seen: seen(view) });
  view.renderSync({ items, busy: false });
  frame();
  await view.settleReads();
  frame();
  const hydrated = storeSays(() => !isVisualizeStateRehydrating('s1'));
  await act(async () => {
    answer([panel('s1')]);
    await hydrated;
  });
  frame();
  await view.settleReads();
  frame();
  assertEnteredWhole(
    frames,
    { band: false, footer: true, changes: '1', tiles: 2, tileStates: ['open', 'open'] },
    'return'
  );
});

test('a return to a session with no visualize opens is shown with its cards while the panel state read stays out', async (t) => {
  const view = await mountPane(t);
  view.files = (cp) => (cp === 'cp1' ? [file('src/a.ts'), file('site/page.html')] : []);
  await evicted(view, 's1', () => new Promise(() => {}));
  const linkedReply = { ...reply, text: 'Updated [the page](site/page.html) and src/a.ts.' };
  const sealedEnd = {
    ...end,
    changes: {
      root: ROOT,
      files: [
        { path: 'site/page.html', status: 'M', additions: 2, deletions: 1, state: 'applied' },
        { path: 'src/a.ts', status: 'M', additions: 2, deletions: 1, state: 'applied' },
      ],
    },
  };
  const items = [prompt, edit('e1', 'src/a.ts', 1_300), edit('e2', 'site/page.html', 1_350), linkedReply, sealedEnd];
  const frames = [];
  const frame = () => frames.push({ held: held(view), seen: seen(view) });
  view.renderSync({ items, busy: false });
  frame();
  await view.settleReads();
  frame();
  assert.equal(isVisualizeStateRehydrating('s1'), true, 'the read is still out');
  assertEnteredWhole(frames, { band: false, footer: true, changes: '1', tiles: 1, tileStates: ['open'] }, 'no opens');
});

test('a failed panel state read and its timed retry leave the drawn cards as they are (never closed while unknown)', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const view = await mountPane(t);
  view.files = (cp) => (cp === 'cp1' ? [file('src/a.ts'), file('site/page.html')] : []);
  const reads = [];
  await evicted(view, 's1', () => {
    reads.push(reads.length);
    // The first read fails; the retry stays out.
    return reads.length === 1 ? Promise.reject(new Error('ipc failure')) : new Promise(() => {});
  });
  const linkedReply = { ...reply, text: 'Updated [the page](site/page.html) and src/a.ts.' };
  const sealedEnd = {
    ...end,
    changes: {
      root: ROOT,
      files: [
        { path: 'site/page.html', status: 'M', additions: 2, deletions: 1, state: 'applied' },
        { path: 'src/a.ts', status: 'M', additions: 2, deletions: 1, state: 'applied' },
      ],
    },
  };
  const items = [
    prompt,
    openOf(),
    edit('e1', 'src/a.ts', 1_300),
    edit('e2', 'site/page.html', 1_350),
    linkedReply,
    sealedEnd,
  ];
  const frames = [];
  const frame = () => frames.push({ held: held(view), seen: seen(view) });
  const failed = storeSays(() => !isVisualizeStateRehydrating('s1'));
  view.renderSync({ items, busy: false });
  frame();
  await view.settleReads();
  frame();
  await act(async () => {
    await failed;
  });
  frame();
  const retried = storeSays(() => isVisualizeStateRehydrating('s1'));
  await act(async () => {
    t.mock.timers.tick(1_500);
    await retried;
  });
  frame();
  assert.equal(reads.length, 2, 'the retry asked again');
  assertEnteredWhole(
    frames,
    { band: false, footer: true, changes: '1', tiles: 2, tileStates: ['open', 'open'] },
    'failed hydrate keeps unknown tiles open'
  );
});

test('a tile clicked while the panel state read and its retry both failed: the side panel says it could not open, and nothing is reopened', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const view = await mountPane(t);
  const reads = [];
  await evicted(view, 's1', () => {
    reads.push(reads.length);
    return Promise.reject(new Error('ipc failure'));
  });
  const commands = [];
  view.dom.window.mixdogDesktop.visualizeCommand = async (command) => void commands.push(command);
  const failed = storeSays(() => reads.length === 1 && !isVisualizeStateRehydrating('s1'));
  view.renderSync({ items: [prompt, openOf(), reply, end], busy: false });
  await act(async () => {
    await failed;
  });
  const retryFailed = storeSays(() => reads.length === 2 && !isVisualizeStateRehydrating('s1'));
  await act(async () => {
    t.mock.timers.tick(1_500);
    await retryFailed;
  });
  const tile = view.document.querySelector(
    '[data-row-key="s1:a1"] .transcript-visualize-tile[data-visualize-tab="v1"]'
  );
  assert.ok(tile, 'the tile is drawn');
  const toasts = [];
  const onToast = (event) => toasts.push(event.detail);
  view.dom.window.addEventListener(DESKTOP_TOAST_EVENT, onToast);
  t.after(() => view.dom.window.removeEventListener(DESKTOP_TOAST_EVENT, onToast));
  await act(async () => {
    tile.click();
    // The click's own read fails at once: one task later everything it set off has run.
    await new Promise((resolve) => setImmediate(resolve));
  });
  assert.equal(reads.length, 3, 'the click asked for the panel state again');
  assert.deepEqual(
    toasts.map(({ scope, text }) => ({ scope, text })),
    [{ scope: 'visualize', text: "Couldn't open Page." }]
  );
  assert.deepEqual(
    commands.filter((command) => command.action === 'reopen'),
    [],
    'no reopen while the panel state is unknown'
  );
});

test('prepending an older turn that linked site/page.html never swaps a later sealed turn’s changes card for a preview', async (t) => {
  const view = await mountPane(t);
  view.files = (cp) => (cp === 'cp1' ? [file('src/a.ts'), file('site/page.html')] : []);
  const sealedEnd = {
    ...end,
    changes: {
      root: ROOT,
      files: [
        { path: 'site/page.html', status: 'M', additions: 2, deletions: 1, state: 'applied' },
        { path: 'src/a.ts', status: 'M', additions: 2, deletions: 1, state: 'applied' },
      ],
    },
  };
  const turnOnly = [prompt, edit('e1', 'src/a.ts', 1_300), edit('e2', 'site/page.html', 1_350), reply, sealedEnd];
  // Short window (second device): turn 2 alone.
  await view.render({ items: turnOnly, busy: false });
  await view.settleReads();
  const shortWindow = seen(view);
  assert.deepEqual(
    shortWindow,
    { band: false, footer: true, changes: '2', tiles: 0, tileStates: [] },
    'short window draws a 2-file changes card'
  );
  // Prepending an older turn that linked site/page.html must yield the exact same card.
  await view.render({ items: [...earlierTurn, ...turnOnly], busy: false });
  await view.settleReads();
  assert.deepEqual(seen(view), shortWindow, 'prepending earlier history never reclassifies the sealed turn’s card');
});

test('a turn ending in the conversation the reader watches: its footer and both cards come with its end, before its panel has it', async (t) => {
  const view = await mountPane(t);
  view.files = [file('src/a.ts')];
  // The running turn's opens are kept back by the host until it has applied the turn's end.
  await act(async () =>
    applyVisualizeEvent({
      sessionId: 's1',
      state: { sessionId: 's1', tabs: [], active: null },
      held: true,
      heldSince: 1_000,
      heldCalls: ['vis1'],
    })
  );
  const running = [prompt, openOf(), edit('e1', 'src/a.ts', 1_300)];
  await view.render({ items: running, busy: true, activityAt: 1_000 });
  const frames = [];
  // The core ends the turn; main has not applied its end to the panel yet.
  view.renderSync({ items: [...running, reply, end], busy: false });
  frames.push(seen(view));
  await view.settleReads();
  frames.push(seen(view));
  await act(async () =>
    applyVisualizeEvent({ sessionId: 's1', state: { sessionId: 's1', tabs: [tab('v1', 'site/a.html')], active: 'v1' } })
  );
  frames.push(seen(view));
  await view.settleReads();
  frames.push(seen(view));
  assertEndDrawnOnce(
    frames,
    { band: false, footer: true, changes: '1', tiles: 1, tileStates: ['open'] },
    'turn end (tile never flashes closed while held)'
  );
});

test('an end written while the session still winds down: its footer waits for its cards, and both come at idle', async (t) => {
  const view = await mountPane(t);
  view.files = [file('src/a.ts')];
  await act(async () =>
    applyVisualizeEvent({ sessionId: 's1', state: { sessionId: 's1', tabs: [tab('v1', 'site/a.html')], active: 'v1' } })
  );
  const ended = [prompt, openOf(), edit('e1', 'src/a.ts', 1_300), reply, end];
  const frames = [];
  view.renderSync({ items: ended, busy: true, activityAt: 1_000 });
  frames.push(seen(view));
  await view.settleReads();
  frames.push(seen(view));
  view.renderSync({ items: ended, busy: false });
  frames.push(seen(view));
  await view.settleReads();
  frames.push(seen(view));
  const rest = { band: false, footer: true, changes: '1', tiles: 1, tileStates: ['open'] };
  const first = frames.findIndex((frame) => frame.footer || frame.changes !== null || frame.tiles > 0);
  assert.ok(first >= 0, 'the end is shown');
  frames.forEach((frame, at) => {
    if (at >= first) assert.deepEqual(frame, rest, `frame ${at}: the end, whole`);
    else
      assert.deepEqual(
        frame,
        { band: true, footer: false, changes: null, tiles: 0, tileStates: [] },
        `frame ${at}: the band keeps the footer's place until the end is shown`
      );
  });
  assert.ok(first > 0, 'the end waits while the session winds down');
});

/** The turn end's boxes in px: a changes card is 40px a file, the preview card 100px. */
const endLayout = (element) => {
  if (element.dataset.rowKey === 's1:u1') return 60;
  if (element.classList.contains('turn-changes-card')) return 40 * Number(element.dataset.fileCount);
  if (element.classList.contains('transcript-visualize-turn')) return 100;
  return undefined;
};
const near = (actual, expected, message) =>
  assert.ok(Math.abs(actual - expected) < 0.01, `${message}: ${actual} is not ${expected}`);

test('the band gives way to the turn’s end line, and its reply row eases open to the turn’s cards', async (t) => {
  const view = await mountPane(t);
  const motion = installHeightMotion(view.dom.window, endLayout);
  t.after(() => motion.restore());
  view.files = [file('src/a.ts')];
  await act(async () =>
    applyVisualizeEvent({ sessionId: 's1', state: { sessionId: 's1', tabs: [tab('v1', 'site/a.html')], active: 'v1' } })
  );
  const ended = [prompt, openOf(), edit('e1', 'src/a.ts', 1_300), reply, end];
  view.renderSync({ items: ended, busy: true, activityAt: 1_000 });
  await view.settleReads();
  // The reply row's own seat for its turn's end cards.
  const cards = () => motion.heightOf(view.document.querySelector('[data-row-key="s1:a1"] .height-seat'));
  assert.equal(seen(view).band, true, 'the band holds the end line’s place');
  assert.equal(cards(), 0);

  view.renderSync({ items: ended, busy: false });
  assert.deepEqual(
    seen(view),
    { band: false, footer: true, changes: '1', tiles: 1, tileStates: ['open'] },
    'the end line and both cards show at once'
  );
  assert.equal(cards(), 0, 'the row opens from the reply’s height');
  await act(async () => motion.frame(90));
  near(cards(), easedAt(0, 140, 90), 'halfway the row is where the curve puts it');
  await act(async () => motion.frame(90));
  assert.equal(cards(), 140, 'it ends open to both cards');
  assert.equal(motion.queued(), 0, 'nothing is left moving');
});

test('a followed reply grows once for its two end cards, but opens whole from history', async (t) => {
  const view = await mountTranscriptPane(t, { list: true });
  resetVisualizeCardMemory();
  resetVisualizePanelMemory();
  t.after(() =>
    act(() => {
      releaseVisualizeSession('s1');
      resetVisualizeCardMemory();
      resetVisualizePanelMemory();
    })
  );
  const motion = installHeightMotion(view.dom.window, endLayout);
  t.after(() => motion.restore());
  view.files = [file('src/a.ts')];
  await act(async () =>
    applyVisualizeEvent({ sessionId: 's1', state: { sessionId: 's1', tabs: [tab('v1', 'site/a.html')], active: 'v1' } })
  );
  const running = [prompt, openOf(), edit('e1', 'src/a.ts', 1_300)];
  await view.render({ items: running, busy: true, activityAt: 1_000 });
  const cards = () =>
    motion.heightOf(view.document.querySelector('[data-row-key="s1:a1"]').closest('.transcript-virtual-row'));
  // The core ends the turn: its reply and its end come together, in a row the transcript has not shown before.
  view.renderSync({ items: [...running, reply, end], busy: false });
  await view.settleReads();
  assert.deepEqual(seen(view), { band: false, footer: true, changes: '1', tiles: 1, tileStates: ['open'] });
  assert.equal(cards(), 0, 'the reply starts at the previous height');
  await act(async () => motion.frame(90));
  near(cards(), easedAt(0, 140, 90), 'one motion for both cards');
  await act(async () => motion.frame(90));
  assert.equal(cards(), 140, 'both cards have landed');

  // The conversation opened again: the same row comes from history, whole.
  await act(async () => view.root.render(null));
  await view.render({ items: [...running, reply, end], busy: false });
  assert.equal(cards(), 140, 'drawn as it stays');
  await act(async () => motion.frame(90));
  assert.equal(cards(), 140, 'and nothing moves it');
});

test('a followed chat eases open to its preview when the turn ends', async (t) => {
  const view = await mountTranscriptPane(t, { list: true, agentMode: true });
  resetVisualizeCardMemory();
  resetVisualizePanelMemory();
  t.after(() =>
    act(() => {
      releaseVisualizeSession('s1');
      resetVisualizeCardMemory();
      resetVisualizePanelMemory();
    })
  );
  const motion = installHeightMotion(view.dom.window, endLayout);
  t.after(() => motion.restore());
  await act(async () =>
    applyVisualizeEvent({ sessionId: 's1', state: { sessionId: 's1', tabs: [tab('v1', 'site/a.html')], active: 'v1' } })
  );
  const ended = [prompt, openOf(), reply, end];
  await view.render({ items: ended, busy: true, activityAt: 1_000 });
  assert.equal(view.visualizeCards(), 0, 'no card while the session winds down');
  view.renderSync({ items: ended, busy: false });
  await view.settleReads();
  const card = view.document.querySelector('.transcript-visualize-turn');
  assert.ok(card, 'the card is drawn at once');
  const seat = () => motion.heightOf(card.closest('[data-height-seat]'));
  assert.equal(seat(), 0, 'the seat starts closed');
  await act(async () => motion.frame(90));
  near(seat(), easedAt(0, 100, 90), 'the preview is growing');
  await act(async () => motion.frame(90));
  assert.equal(seat(), 100, 'at the card’s height');
});

test('at the followed end, the changes card’s file list the reader opens and shuts with its toggle eases as it does anywhere', async (t) => {
  const view = await mountPane(t, { list: true });
  // A listed file is 40px; the card is its rows stacked.
  const motion = installHeightMotion(view.dom.window, (element) => {
    if (element.dataset.rowKey === 's1:u1') return 60;
    if (element.classList.contains('turn-changes-file')) return 40;
  });
  t.after(() => motion.restore());
  const paths = ['src/a.ts', 'src/b.ts', 'src/c.ts', 'src/d.ts', 'src/e.ts'];
  view.files = paths.map(file);
  const running = [prompt, ...paths.map((path, at) => edit(`e${at}`, path, 1_100 + at * 100))];
  await view.render({ items: running, busy: true, activityAt: 1_000 });
  view.renderSync({ items: [...running, reply, end], busy: false });
  await view.settleReads();
  const rows = () => motion.heightOf(view.document.querySelector('.turn-changes-files [data-height-seat]'));
  const toggle = () => view.document.querySelector('.turn-changes-more');
  await act(async () => motion.frame(180));
  assert.equal(rows(), 120, 'three files listed when the turn’s end has landed');
  act(() => toggle().click());
  assert.equal(rows(), 120, 'opening starts from the height shown');
  await act(async () => motion.frame(90));
  near(rows(), easedAt(120, 200, 90), 'halfway open');
  await act(async () => motion.frame(90));
  assert.equal(rows(), 200, 'open to all five');
  act(() => toggle().click());
  await act(async () => motion.frame(90));
  near(rows(), easedAt(200, 120, 90), 'halfway shut');
  await act(async () => motion.frame(90));
  assert.equal(rows(), 120, 'shut to three');
});

test("a sub-agent's turn ends while its owner's turn holds the owner's panel: its end is drawn whole at once", async (t) => {
  const view = await mountPane(t);
  view.files = [file('src/a.ts')];
  // The sub-agent's open landed in its owner's panel, which the owner's running turn keeps back.
  const open = openOf({ toolMeta: { code: 'visualize_owner', ownerSessionId: 'owner' } });
  await act(async () =>
    applyVisualizeEvent({
      sessionId: 'owner',
      state: { sessionId: 'owner', tabs: [], active: null },
      held: true,
      heldSince: 1_000,
      heldCalls: ['vis1'],
    })
  );
  const running = [prompt, open, edit('e1', 'src/a.ts', 1_300)];
  await view.render({ items: running, busy: true, activityAt: 1_000 });
  const frames = [];
  view.renderSync({ items: [...running, reply, end], busy: false });
  frames.push(seen(view));
  await view.settleReads();
  frames.push(seen(view));
  assert.equal(held(view), false, 'nothing holds the conversation from being shown');
  assertEndDrawnOnce(frames, { band: false, footer: true, changes: '1', tiles: 1, tileStates: ['open'] }, 'sub-agent');
});

test('a shell-only turn whose turndone carries sealed changes paints its complete card on frame 1 before getTurnChanges answers', async (t) => {
  const view = await mountPane(t);
  view.holdReads = true;
  view.files = [
    { ...file('build/out.js'), status: 'A', additions: 5, deletions: 0 },
    { ...file('src/gen.ts'), status: 'M', additions: 2, deletions: 1 },
  ];
  const OUTSIDE_TOOLS_REASON = 'changed during this turn, outside file tools';
  view.files = [
    {
      ...file('build/out.js'),
      status: 'A',
      additions: 5,
      deletions: 0,
      outsideTools: true,
      revertable: false,
      reason: OUTSIDE_TOOLS_REASON,
    },
    {
      ...file('src/gen.ts'),
      status: 'M',
      additions: 2,
      deletions: 1,
      outsideTools: true,
      revertable: false,
      reason: OUTSIDE_TOOLS_REASON,
    },
  ];
  const shellTool = {
    kind: 'tool',
    id: 'sh1',
    name: 'shell',
    args: { command: 'npm run gen' },
    result: 'ok',
    status: 'done',
    startedAt: 1_100,
    completedAt: 1_200,
  };
  const sealedEnd = {
    ...end,
    changes: {
      root: ROOT,
      files: [
        {
          path: 'build/out.js',
          status: 'A',
          additions: 5,
          deletions: 0,
          outsideTools: true,
          state: 'applied',
          reason: OUTSIDE_TOOLS_REASON,
        },
        {
          path: 'src/gen.ts',
          status: 'M',
          additions: 2,
          deletions: 1,
          outsideTools: true,
          state: 'applied',
          reason: OUTSIDE_TOOLS_REASON,
        },
      ],
    },
  };
  const items = [prompt, shellTool, reply, sealedEnd];
  const frames = [];
  view.renderSync({ items, busy: false });
  frames.push(seen(view));
  const cardBefore = view.card();
  assert.equal(held(view), false, 'never blocks reveal on unanswered read');
  assert.deepEqual(
    [...view.document.querySelectorAll('.turn-changes-file .turn-changes-base')].map((el) => el.textContent),
    ['out.js', 'gen.ts'],
    'frame 1 lists shell-made files in core order'
  );
  await view.releaseReads();
  frames.push(seen(view));
  assert.equal(view.card(), cardBefore, 'same card DOM node kept when read answers');
  assert.equal(
    view.card()?.querySelector('.turn-changes-action')?.disabled,
    true,
    'shell-only view-only files keep Undo disabled'
  );
  assertEndDrawnOnce(
    frames,
    { band: false, footer: true, changes: '2', tiles: 0, tileStates: [] },
    'sealed shell-only turn'
  );
});

test('a sealed turn mixing file-tool edits with shell-made files enables turn Undo without blocking on the shell-made file', async (t) => {
  const OUTSIDE_TOOLS_REASON = 'changed during this turn, outside file tools';
  const view = await mountPane(t);
  view.holdReads = true;
  view.files = [
    {
      ...file('build/out.js'),
      status: 'A',
      additions: 5,
      deletions: 0,
      outsideTools: true,
      revertable: false,
      reason: OUTSIDE_TOOLS_REASON,
    },
    { ...file('src/app.ts'), status: 'M', additions: 2, deletions: 1, revertable: true },
  ];
  const shellTool = {
    kind: 'tool',
    id: 'sh-mix',
    name: 'shell',
    args: { command: 'npm run gen' },
    result: 'ok',
    status: 'done',
    startedAt: 1_100,
    completedAt: 1_200,
  };
  const sealedEnd = {
    ...end,
    changes: {
      root: ROOT,
      files: [
        {
          path: 'build/out.js',
          status: 'A',
          additions: 5,
          deletions: 0,
          outsideTools: true,
          state: 'applied',
          reason: OUTSIDE_TOOLS_REASON,
        },
        { path: 'src/app.ts', status: 'M', additions: 2, deletions: 1, state: 'applied' },
      ],
    },
  };
  const items = [prompt, edit('e1', 'src/app.ts', 1_050), shellTool, reply, sealedEnd];
  const frames = [];
  view.renderSync({ items, busy: false });
  frames.push(seen(view));
  const cardBefore = view.card();
  await view.releaseReads();
  frames.push(seen(view));
  assert.equal(view.card(), cardBefore, 'same card DOM node kept when read answers');
  assert.equal(
    view.card()?.querySelector('.turn-changes-action')?.disabled,
    false,
    'shell-made file does not block whole-turn Undo'
  );
  const fileButtons = [...view.document.querySelectorAll('.turn-changes-file .turn-review-revert')].map(
    (el) => el.disabled
  );
  assert.deepEqual(fileButtons, [true, false], 'shell-made row stays view-only while tool-edited row is undoable');
  assertEndDrawnOnce(
    frames,
    { band: false, footer: true, changes: '2', tiles: 0, tileStates: [] },
    'sealed mixed tool + shell turn'
  );
});

test('a reloaded undone turn carrying state: reverted paints as undone on frame 1 with zero card-kind flip', async (t) => {
  const view = await mountPane(t);
  view.holdReads = true;
  view.files = [
    { ...file('site/page.html'), state: 'reverted' },
    { ...file('src/a.ts'), state: 'reverted' },
  ];
  const linkedReply = { ...reply, text: 'Built [the page](site/page.html).' };
  const undoneEnd = {
    ...end,
    changes: {
      root: ROOT,
      files: [
        { path: 'site/page.html', status: 'M', additions: 2, deletions: 1, state: 'reverted' },
        { path: 'src/a.ts', status: 'M', additions: 2, deletions: 1, state: 'reverted' },
      ],
    },
  };
  const frames = [];
  view.renderSync({ items: [prompt, edit('e1', 'src/a.ts', 1_300), linkedReply, undoneEnd], busy: false });
  frames.push(seen(view));
  assert.deepEqual(
    [...view.document.querySelectorAll('.turn-changes-file')].map((el) => el.dataset.reverted),
    ['true'],
    'frame 1 marks already-undone change row as reverted, never applied'
  );
  assert.equal(
    view.document.querySelector('.transcript-visualize-tile')?.dataset.reverted,
    'true',
    'frame 1 keeps linked file as a preview tile marked reverted'
  );
  assert.equal(
    view.document.querySelector('.transcript-visualize-tile .is-mark')?.textContent,
    'Undone',
    'reverted preview tile says Undone instead of New'
  );
  await view.releaseReads();
  frames.push(seen(view));
  assertEndDrawnOnce(
    frames,
    { band: false, footer: true, changes: '1', tiles: 1, tileStates: ['open'] },
    'reloaded undone turn (state: reverted)'
  );
});

for (const mode of ['state-omitted', 'changes-omitted']) {
  test(`a reloaded undone turn without file state (${mode}) never presents as applied and never flips card kind when read lands`, async (t) => {
    const view = await mountPane(t);
    view.holdReads = true;
    view.files = [
      { ...file('site/page.html'), state: 'reverted' },
      { ...file('src/a.ts'), state: 'reverted' },
    ];
    const linkedReply = { ...reply, text: 'Built [the page](site/page.html).' };
    const turnEnd =
      mode === 'state-omitted'
        ? {
            ...end,
            changes: {
              root: ROOT,
              files: [
                { path: 'site/page.html', status: 'M', additions: 2, deletions: 1 },
                { path: 'src/a.ts', status: 'M', additions: 2, deletions: 1 },
              ],
            },
          }
        : end;
    const frames = [];
    view.renderSync({
      items: [prompt, edit('e1', 'src/a.ts', 1_300), edit('e2', 'site/page.html', 1_350), linkedReply, turnEnd],
      busy: false,
    });
    frames.push(seen(view));
    assert.deepEqual(
      [...view.document.querySelectorAll('.turn-changes-file')].map((el) => el.dataset.reverted),
      ['unknown'],
      `${mode}: frame 1 never presents an unknown-state change row as applied`
    );
    assert.equal(
      view.document.querySelector('.transcript-visualize-tile')?.dataset.reverted,
      'unknown',
      `${mode}: frame 1 keeps linked file as a preview tile with unknown state`
    );
    assert.equal(
      view.document.querySelector('.transcript-visualize-tile .is-mark'),
      null,
      `${mode}: unknown state never stamps New`
    );
    await view.releaseReads();
    frames.push(seen(view));
    assert.deepEqual(
      [...view.document.querySelectorAll('.turn-changes-file')].map((el) => el.dataset.reverted),
      ['true'],
      `${mode}: read resolves change row to reverted in place`
    );
    assert.equal(
      view.document.querySelector('.transcript-visualize-tile')?.dataset.reverted,
      'true',
      `${mode}: read resolves preview tile to reverted in place`
    );
    assertEndDrawnOnce(
      frames,
      { band: false, footer: true, changes: '1', tiles: 1, tileStates: ['open'] },
      `reloaded undone turn (${mode})`
    );
  });
}

test('another device undoing a preview-only turn between snapshot and read never flips preview card into a changes card', async (t) => {
  const view = await mountPane(t);
  view.holdReads = true;
  view.files = [{ ...file('site/page.html'), status: 'A', state: 'reverted' }];
  const linkedReply = { ...reply, text: 'Created [the page](site/page.html).' };
  const snapshotEnd = {
    ...end,
    changes: {
      root: ROOT,
      files: [{ path: 'site/page.html', status: 'A', additions: 10, deletions: 0, state: 'applied' }],
    },
  };
  const frames = [];
  view.renderSync({ items: [prompt, edit('e1', 'site/page.html', 1_300), linkedReply, snapshotEnd], busy: false });
  frames.push(seen(view));
  assert.equal(view.document.querySelector('.transcript-visualize-tile .is-mark')?.textContent, 'New');
  assert.equal(view.card(), null, 'frame 1: preview-only turn has no changes card');

  await view.releaseReads();
  frames.push(seen(view));
  assert.equal(view.card(), null, 'after cross-device undo read: STILL no changes card (no kind flip)');
  const tile = view.document.querySelector('.transcript-visualize-tile');
  assert.equal(tile?.dataset.reverted, 'true', 'preview tile reflects reverted state');
  assert.equal(tile?.querySelector('.is-mark')?.textContent, 'Undone', 'New badge replaced by Undone');
  assert.equal(
    view.document.querySelector('.transcript-visualize-turn .turn-changes-state')?.textContent,
    'Undone',
    'preview card header shows Undone state'
  );
  const actionBtn = view.document.querySelector('.transcript-visualize-turn .turn-changes-action');
  assert.equal(actionBtn?.textContent, 'Reapply', 'preview card offers Reapply after cross-device undo');
  assert.equal(actionBtn?.disabled, false);
  assertEndDrawnOnce(
    frames,
    { band: false, footer: true, changes: null, tiles: 1, tileStates: ['open'] },
    'cross-device undo keeps preview card kind'
  );
});

test('a linked outsideTools file created during the turn never renders as a New preview and keeps its outside-file-tools marking from frame 1', async (t) => {
  const OUTSIDE_TOOLS_REASON = 'changed during this turn, outside file tools';
  const view = await mountPane(t);
  view.holdReads = true;
  view.files = [
    {
      ...file('site/page.html'),
      status: 'A',
      additions: 12,
      deletions: 0,
      outsideTools: true,
      revertable: false,
      reason: OUTSIDE_TOOLS_REASON,
    },
  ];
  const linkedReply = { ...reply, text: 'I see [site/page.html](site/page.html) in the workspace.' };
  const sealedEnd = {
    ...end,
    changes: {
      root: ROOT,
      files: [
        {
          path: 'site/page.html',
          status: 'A',
          additions: 12,
          deletions: 0,
          outsideTools: true,
          state: 'applied',
          reason: OUTSIDE_TOOLS_REASON,
        },
      ],
    },
  };
  const frames = [];
  view.renderSync({ items: [prompt, linkedReply, sealedEnd], busy: false });
  frames.push(seen(view));
  const rowFrame1 = view.document.querySelector('.turn-changes-file');
  assert.equal(rowFrame1?.dataset.outsideTools, 'true', 'frame 1 marks file as outsideTools');
  assert.equal(
    rowFrame1?.querySelector('.turn-review-revert')?.dataset.tooltip,
    'Reading this turn’s changes',
    'frame 1 waits on the read to say whether the core can undo the file'
  );
  await view.releaseReads();
  frames.push(seen(view));
  assert.equal(
    view.document.querySelector('.turn-changes-file .turn-review-revert')?.dataset.tooltip,
    OUTSIDE_TOOLS_REASON
  );
  assert.equal(view.card()?.querySelector('.turn-changes-action')?.disabled, true);
  assertEndDrawnOnce(
    frames,
    { band: false, footer: true, changes: '1', tiles: 0, tileStates: [] },
    'linked outsideTools file stays in changes list'
  );
});

test('a legacy shell-only turn (no turndone.changes) surfaces a zero-shift footer pill when getTurnChanges answers in view', async (t) => {
  const view = await mountPane(t);
  class Intersecting {
    observe() {}
    unobserve() {}
    disconnect() {}
  }
  class Resized {
    observe() {}
    unobserve() {}
    disconnect() {}
  }
  const prevIO = globalThis.IntersectionObserver;
  const prevRO = globalThis.ResizeObserver;
  globalThis.IntersectionObserver = Intersecting;
  globalThis.ResizeObserver = Resized;
  view.dom.window.IntersectionObserver = Intersecting;
  view.dom.window.ResizeObserver = Resized;
  t.after(() => {
    globalThis.IntersectionObserver = prevIO;
    globalThis.ResizeObserver = prevRO;
  });
  const box = (top, height) => ({ top, bottom: top + height, height, left: 0, right: 400, width: 400, x: 0, y: top });
  view.dom.window.HTMLElement.prototype.getBoundingClientRect = function getBoundingClientRect() {
    if (this.classList.contains('transcript')) return box(0, 500);
    if (this.classList.contains('transcript-virtual-row')) return box(100, 200);
    if (this.classList.contains('turn-changes-card')) return box(100, 40 * Number(this.dataset.fileCount));
    return box(0, 0);
  };
  view.holdReads = true;
  view.files = [file('build/out.js'), file('src/gen.ts')];
  const shellTool = {
    kind: 'tool',
    id: 'sh-legacy',
    name: 'shell',
    args: { command: 'npm run gen' },
    result: 'ok',
    status: 'done',
    startedAt: 1_100,
    completedAt: 1_200,
  };
  const items = [prompt, shellTool, reply, end];
  await view.render({ items, busy: false });
  const row = view.document.querySelector('[data-row-key="s1:a1"]');
  row.classList.add('transcript-virtual-row');
  row.parentElement.classList.add('transcript');
  row.parentElement.dataset.following = 'true';
  assert.equal(view.cards(), 0, 'frame 1: no card before read answers');
  assert.equal(view.document.querySelector('.turn-changes-footer-pill'), null, 'no pill before read answers');

  await view.releaseReads();
  assert.equal(view.cards(), 0, 'card does not pop in and shift the visible row');
  const pill = view.document.querySelector('.response-footer .turn-changes-footer-pill');
  assert.ok(pill, 'visible footer pill appears inside the existing response footer');
  assert.equal(pill.dataset.fileCount, '2');

  await act(async () => {
    pill.dispatchEvent(new view.dom.window.MouseEvent('click', { bubbles: true, cancelable: true }));
  });
  assert.equal(view.cards(), 1, 'clicking the footer pill reveals the full changes card');
  assert.equal(view.card()?.dataset.fileCount, '2');
  assert.equal(view.document.querySelector('.turn-changes-footer-pill'), null, 'pill clears once revealed');
});

test("the core's read fills in the counts of the card the turn's writes drew, its rows in the same order", async (t) => {
  const view = await mountPane(t);
  view.holdReads = true;
  // The core lists the files under the root by path, with counts of its own.
  view.files = [
    { ...file('src/a.ts'), additions: 7, deletions: 4 },
    { ...file('src/b.ts'), additions: 9, deletions: 0 },
  ];
  // The turn wrote b.ts before a.ts.
  const items = [prompt, edit('w1', 'src/b.ts', 1_300), edit('w2', 'src/a.ts', 1_350), reply, end];
  const rows = () =>
    [...view.document.querySelectorAll('.turn-changes-file')].map((row) => [
      row.querySelector('.turn-changes-base')?.textContent,
      row.querySelector('.turn-changes-file-main i')?.textContent ?? '',
    ]);
  await view.render({ items, busy: false });
  const drawn = rows();
  await view.releaseReads();
  assert.deepEqual(
    drawn.map(([name]) => name),
    ['a.ts', 'b.ts'],
    'from its writes, in the order the core lists'
  );
  assert.deepEqual(rows(), [
    ['a.ts', '+7'],
    ['b.ts', '+9'],
  ]);
});
