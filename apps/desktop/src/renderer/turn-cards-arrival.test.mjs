// When a turn's changes card and preview card come into its row. Both are drawn from the turn's own record (`turndone.changes`
// or its write/visualize calls) in the frame its end is drawn in, with its footer; what the core and the panel answer later
// only fills them in, in place. Neither a changes read nor the visualize panel blocks session reveal.
import assert from 'node:assert/strict';
import test from 'node:test';
import { act } from 'react';
import {
  DESKTOP_TOAST_EVENT,
  ROOT,
  applyVisualizeEvent,
  assertEndDrawnOnce,
  assertEnteredWhole,
  earlierTurn,
  edit,
  end,
  evicted,
  file,
  held,
  isVisualizeStateRehydrating,
  mountPane,
  openOf,
  panel,
  prompt,
  reply,
  seen,
  storeSays,
  tab,
} from './turn-cards-arrival-fixtures.mjs';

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

test('a report landing between the reply and its end: the band still keeps the footer’s place until the end is shown', async (t) => {
  const view = await mountPane(t);
  view.files = [file('src/a.ts')];
  await act(async () =>
    applyVisualizeEvent({ sessionId: 's1', state: { sessionId: 's1', tabs: [tab('v1', 'site/a.html')], active: 'v1' } })
  );
  const report = {
    kind: 'tool',
    id: 'report',
    name: 'agent',
    args: { type: 'result', status: 'completed', task_id: 'task_1', surface: 'agent' },
    result: 'All done.',
    rawResult: 'All done.',
    count: 1,
    completedCount: 1,
  };
  const ended = [prompt, openOf(), edit('e1', 'src/a.ts', 1_300), reply, report, end];
  view.renderSync({ items: ended, busy: true, activityAt: 1_000 });
  const winding = seen(view);
  assert.deepEqual(
    winding,
    { band: true, footer: false, changes: null, tiles: 0, tileStates: [] },
    'the band keeps the footer’s place while the session winds down'
  );
  view.renderSync({ items: ended, busy: false });
  await view.settleReads();
  assert.deepEqual(seen(view), { band: false, footer: true, changes: '1', tiles: 1, tileStates: ['open'] });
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
