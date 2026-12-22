import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { flushSync } from 'react-dom';
import { installTestDom } from './test-support/test-dom.mjs';
import { easedAt, installHeightMotion, MOTION_MS } from './test-support/height-motion.mjs';
import { TurnChangesContext, TurnRowsContext } from './TurnChangesCard.tsx';
import {
  ToolVisualizeCards,
  TrailingTurnKeyContext,
  isTrailingTurnTools,
  trailingOpenTurnKey,
} from './transcript-visualize-card.tsx';
import { enforceRendererCacheBudget } from './renderer-cache-budget.ts';
import { resetVisualizeCardMemory, visualizeCardGone } from './visualize-card-model.ts';
import {
  applyVisualizeEvent,
  hydrateVisualizeStates,
  isVisualizeStatePending,
  isVisualizeStateRehydrating,
  releaseVisualizeSession,
  resetVisualizePanelMemory,
  resyncVisualizeStates,
  setVisualizePanelOnScreen,
  subscribe,
  useVisualizeState,
} from './visualize-store.ts';

const h = React.createElement;
const TARGET = 'C:/Temp/mockup/index.html';
const OTHER = 'C:/Temp/other/index.html';

const tabView = (id, label, target, extra = {}) => ({
  id,
  label,
  revision: 0,
  panes: [{ kind: 'html', label: 'index.html', target, url: '' }],
  ...extra,
});

const historyOf = (label) => [{ id: `h-${label}`, label, kind: 'html', versions: 1, at: 1, open: false }];

const openItem = (id, tab, target, at, label) => ({
  id,
  kind: 'tool',
  name: 'visualize',
  args: { action: 'open', input: { targets: [target], label } },
  result: `Showing ${target} (html) in the side panel as tab ${tab}.`,
  status: 'done',
  startedAt: at,
  completedAt: at + 1,
});

/** Mounts the cards of each `{ sessionId, items }` side by side. */
async function mountCards(t, sessions) {
  resetVisualizeCardMemory();
  resyncVisualizeStates([]);
  resetVisualizePanelMemory();
  const { dom, document, root } = installTestDom(t, {
    expose: ['HTMLElement', 'Node', 'Event', 'MouseEvent', 'CustomEvent'],
    rootId: 'root',
  });
  dom.window.mixdogDesktop = { visualizeCommand: async () => {} };
  t.after(() => {
    resyncVisualizeStates([]);
    resetVisualizePanelMemory();
  });
  const mount = () =>
    act(async () => {
      root.render(
        sessions.map(({ sessionId, items }) =>
          h(
            'div',
            { key: sessionId, 'data-session': sessionId },
            h(
              TurnChangesContext.Provider,
              { value: { sessionId, busy: false, turnRunning: false, onOpenSessionDiff() {}, onOpenFile() {} } },
              h(ToolVisualizeCards, { items, sessionId })
            )
          )
        )
      );
    });
  await mount();
  const send = (sessionId, event) => act(async () => applyVisualizeEvent({ sessionId, ...event }));
  const tiles = (sessionId) =>
    [...document.querySelectorAll(`[data-session="${sessionId}"] .transcript-visualize-tile`)].map((tile) => [
      tile.querySelector('b').textContent,
      tile.dataset.visualizeCard,
    ]);
  const card = (sessionId) => document.querySelector(`[data-session="${sessionId}"] .transcript-visualize-turn`);
  const unmount = () => act(async () => root.render(null));
  return { send, tiles, card, mount, unmount };
}

const state = (sessionId, tabs, extra = {}) => ({ sessionId, tabs, active: tabs[0]?.id ?? null, ...extra });
const ONE = (sessionId) => [{ sessionId, items: [openItem('o1', 'v4', TARGET, 10, '실제 CSS 확인')] }];

// The cards here stand on turns the transcript shows ended: each open is its tile from then on, whatever the host
// records of it later (the record only draws it closed, in its place).
test('deleted in the same turn: the turn end’s record draws the tile closed, in its place', async (t) => {
  const view = await mountCards(t, ONE('gone-deleted'));
  const open = state('gone-deleted', [tabView('v4', '실제 CSS 확인', TARGET)]);
  await view.send('gone-deleted', { state: open, held: true, heldSince: 5 });
  assert.deepEqual(
    view.tiles('gone-deleted'),
    [['실제 CSS 확인', 'open']],
    'the tile, before the host applies the end'
  );
  await view.send('gone-deleted', {
    state: state('gone-deleted', [tabView('v4', '실제 CSS 확인', TARGET, { missing: true })], {
      goneOpens: [{ tab: 'v4', call: 'o1' }],
    }),
  });
  assert.deepEqual(view.tiles('gone-deleted'), [['실제 CSS 확인', 'closed']]);
});

test('opened and closed in the same turn: the tile stays, closed', async (t) => {
  const view = await mountCards(t, ONE('gone-closed'));
  await view.send('gone-closed', {
    state: state('gone-closed', [tabView('v4', '실제 CSS 확인', TARGET)]),
    held: true,
    heldSince: 5,
  });
  await view.send('gone-closed', {
    state: state('gone-closed', [], { history: historyOf('x'), goneOpens: [{ tab: 'v4', call: 'o1' }] }),
  });
  assert.deepEqual(view.tiles('gone-closed'), [['실제 CSS 확인', 'closed']]);
});

test('the record outlives the card: a remount, and a fresh renderer that never saw the turn, agree', async (t) => {
  const view = await mountCards(t, ONE('gone-fresh'));
  const final = state('gone-fresh', [], { history: historyOf('x'), goneOpens: [{ tab: 'v4', call: 'o1' }] });
  await view.send('gone-fresh', {
    state: state('gone-fresh', [tabView('v4', '실제 CSS 확인', TARGET)]),
    held: true,
    heldSince: 5,
  });
  await view.send('gone-fresh', { state: final });
  const closed = [['실제 CSS 확인', 'closed']];
  assert.deepEqual(view.tiles('gone-fresh'), closed);
  // The user left the conversation and came back: the cards mount again.
  await view.unmount();
  await view.mount();
  assert.deepEqual(view.tiles('gone-fresh'), closed, 'a remounted card');
  // A restarted window, or a phone connecting after the turn: nothing was seen
  // running; the state read from the host carries the record.
  await view.unmount();
  resetVisualizeCardMemory();
  resyncVisualizeStates([]);
  resetVisualizePanelMemory();
  hydrateVisualizeStates([final]);
  await view.mount();
  assert.deepEqual(view.tiles('gone-fresh'), closed, 'a fresh renderer');
});

test('an earlier turn keeps its tile: the record covers only the turn it was made for', async (t) => {
  const items = [openItem('o1', 'v1', TARGET, 9500, 'Earlier'), openItem('o2', 'v2', OTHER, 10500, 'Later')];
  const view = await mountCards(t, [{ sessionId: 'gone-earlier', items }]);
  // The later turn (10000..11000) lost its tab v2, and also v1, which it reopened by another call.
  await view.send('gone-earlier', {
    state: state('gone-earlier', [tabView('v1', 'Earlier', TARGET)], {
      history: historyOf('x'),
      goneOpens: [
        { tab: 'v1', call: 'later-open' },
        { tab: 'v2', call: 'o2' },
      ],
    }),
  });
  assert.deepEqual(
    view.tiles('gone-earlier'),
    [
      ['Earlier', 'open'],
      ['Later', 'closed'],
    ],
    'only the later turn’s tile is closed'
  );
});

test('adjacent turns on one tab: a record names its own open, never an earlier one a moment before', () => {
  const call = (id, at) => ({ id, callId: id, pending: false, targets: [TARGET], label: '', tabId: 'v1', at });
  // Turn A's open (9500) ends just before turn B (10000..11000) reopens the same tab (10100).
  const earlier = call('open-a', 9500);
  const later = call('open-b', 10100);
  const goneOpens = [{ tab: 'v1', call: 'open-b' }];
  assert.equal(visualizeCardGone(goneOpens, earlier), false);
  assert.equal(visualizeCardGone(goneOpens, later), true);
  assert.equal(visualizeCardGone(undefined, later), false, 'a host without the record drops nothing');
  assert.equal(visualizeCardGone([{ tab: 'v2', call: 'open-b' }], later), false, 'another tab');
});

test('a file deleted after its turn ended: the earlier tile stays, whatever happens next', async (t) => {
  const view = await mountCards(t, ONE('gone-later'));
  const name = '실제 CSS 확인';
  await view.send('gone-later', { state: state('gone-later', [tabView('v4', '실제 CSS 확인', TARGET)]) });
  assert.deepEqual(view.tiles('gone-later'), [[name, 'open']]);
  await view.send('gone-later', {
    state: state('gone-later', [tabView('v4', '실제 CSS 확인', TARGET, { missing: true })]),
  });
  assert.deepEqual(view.tiles('gone-later'), [[name, 'open']]);
  await view.send('gone-later', { state: state('gone-later', [], { history: historyOf('x') }) });
  assert.deepEqual(view.tiles('gone-later'), [[name, 'closed']]);
});

test('sessions are isolated: another session’s records never close, or open, a tile', async (t) => {
  const view = await mountCards(t, [...ONE('iso-a'), ...ONE('iso-b')]);
  // Far more records than any shared cap would hold, all in session A.
  const crowd = Array.from({ length: 600 }, (_, index) => ({ tab: `v${index + 10}`, call: `x${index}` }));
  await view.send('iso-a', {
    state: state('iso-a', [], {
      history: historyOf('x'),
      goneOpens: [{ tab: 'v4', call: 'o1' }, ...crowd],
    }),
  });
  await view.send('iso-b', { state: state('iso-b', [tabView('v4', '실제 CSS 확인', TARGET)]) });
  assert.deepEqual(view.tiles('iso-a'), [['실제 CSS 확인', 'closed']]);
  assert.deepEqual(
    view.tiles('iso-b'),
    [['실제 CSS 확인', 'open']],
    'the same tab id and time in another session stays'
  );
  // A's record is not evicted by anything B does.
  await view.send('iso-b', {
    state: state('iso-b', [tabView('v4', '실제 CSS 확인', TARGET)], { history: historyOf('y') }),
  });
  assert.deepEqual(view.tiles('iso-a'), [['실제 CSS 확인', 'closed']]);
});

test('a card a later open of its tab in the same turn takes eases out of its row', async (t) => {
  resetVisualizeCardMemory();
  resyncVisualizeStates([]);
  resetVisualizePanelMemory();
  const { dom, document, root } = installTestDom(t, {
    expose: ['HTMLElement', 'Node', 'Event', 'MouseEvent', 'CustomEvent'],
    rootId: 'root',
  });
  dom.window.mixdogDesktop = { visualizeCommand: async () => {} };
  // The card is 100px; the seat holding it is as tall as what it shows.
  const motion = installHeightMotion(dom.window, (element) =>
    element.classList.contains('transcript-visualize-turn') ? 100 : undefined
  );
  t.after(() => {
    motion.restore();
    resetVisualizeCardMemory();
    resyncVisualizeStates([]);
    resetVisualizePanelMemory();
  });
  const sessionId = 'gone-ease';
  await act(async () => applyVisualizeEvent({ sessionId, state: state(sessionId, [tabView('v7', 'Page', TARGET)]) }));
  const first = openItem('o-first', 'v7', TARGET, 10, 'Page');
  const again = openItem('o-again', 'v7', TARGET, 20, 'Page');
  const render = (groups) =>
    act(async () =>
      root.render(
        h(
          TurnChangesContext.Provider,
          { value: { sessionId, busy: false, turnRunning: false, onOpenSessionDiff() {}, onOpenFile() {} } },
          groups.map((items) =>
            h(
              'div',
              { key: items[0].id, 'data-slot': items[0].id },
              h(ToolVisualizeCards, { items, sessionId, turnKey: 't1' })
            )
          )
        )
      )
    );
  const seat = (slot) => motion.heightOf(document.querySelector(`[data-slot="${slot}"] .height-seat`));
  await render([[first]]);
  assert.equal(seat('o-first'), 100, 'the first open’s card');

  await render([[first], [again]]);
  assert.equal(document.querySelector('[data-slot="o-first"] .transcript-visualize-turn'), null, 'it goes at once');
  assert.equal(seat('o-first'), 100, 'its row starts at the card’s height');
  await act(async () => motion.frame(90));
  assert.ok(Math.abs(seat('o-first') - easedAt(100, 0, 90)) < 0.01, 'halfway it is where the curve puts it');
  await act(async () => motion.frame(MOTION_MS - 90));
  assert.equal(seat('o-first'), 0, 'it ends shut');
  assert.equal(seat('o-again'), 100, 'the later open holds the card');
  assert.equal(motion.queued(), 0);
  await act(async () => root.render(null));
});

test('ToolVisualizeCards holds agent opens while its turn is still running even before held IPC arrives', async (t) => {
  resetVisualizeCardMemory();
  resyncVisualizeStates([]);
  resetVisualizePanelMemory();
  const { dom, document, root } = installTestDom(t, {
    expose: ['HTMLElement', 'Node', 'Event', 'MouseEvent', 'CustomEvent'],
    rootId: 'root',
  });
  dom.window.mixdogDesktop = { visualizeCommand: async () => {} };
  t.after(() => {
    act(() => root.unmount());
    resetVisualizeCardMemory();
    resyncVisualizeStates([]);
    resetVisualizePanelMemory();
  });

  const sessionId = 'held-race';
  const earlierOpen = openItem('o-prev', 'v1', OTHER, 100, 'Earlier');
  const currentOpen = openItem('o-cur', 'v2', TARGET, 200, 'Current');
  const rows = [
    { _tag: 'UserMessage', key: 'u1', turnKey: 't1', item: { kind: 'user', id: 'u1', text: 'first' } },
    { _tag: 'ToolActivity', key: 'ta1', turnKey: 't1', items: [earlierOpen] },
    { _tag: 'UserMessage', key: 'u2', turnKey: 't2', item: { kind: 'user', id: 'u2', text: 'second' } },
    { _tag: 'ToolActivity', key: 'ta2', turnKey: 't2', items: [currentOpen] },
  ];
  await act(async () =>
    applyVisualizeEvent({
      sessionId,
      state: state(sessionId, [tabView('v1', 'Earlier', OTHER), tabView('v2', 'Current', TARGET)]),
    })
  );

  const render = (surface, turnChanges) =>
    act(async () =>
      root.render(
        h(
          TurnChangesContext.Provider,
          { value: { sessionId, busy: true, onOpenSessionDiff() {}, onOpenFile() {}, ...surface } },
          h(
            TurnRowsContext.Provider,
            { value: () => rows },
            h(
              'div',
              null,
              h('div', { 'data-slot': 'earlier' }, h(ToolVisualizeCards, { items: [earlierOpen], sessionId })),
              h(
                'div',
                { 'data-slot': 'current' },
                h(ToolVisualizeCards, { items: [currentOpen], sessionId, turnChanges })
              )
            )
          )
        )
      )
    );
  const titles = (slot) =>
    [...document.querySelectorAll(`[data-slot="${slot}"] .transcript-visualize-tile b`)].map(
      (node) => node.textContent
    );

  // Visualize-only turn (no turnChanges ref) while running and heldSince is still null:
  // the trailing turn's card stays hidden, while the earlier turn's card stays visible.
  await render({ turnRunning: true, trailingCheckpointShown: false }, undefined);
  assert.deepEqual(titles('earlier'), ['Earlier'], 'earlier finished turn stays visible');
  assert.deepEqual(titles('current'), [], 'trailing turn holds even without heldSince or turnChanges');

  // Queuing a mid-turn steer (`steer: 'pending'`) must not cut off the trailing-turn scan and flash the card.
  rows.push({
    _tag: 'UserMessage',
    key: 'steer-1',
    turnKey: 'pending:steer-1',
    item: { kind: 'user', id: 'steer-1', text: 'also check header', pending: true, steer: 'pending' },
  });
  await render({ turnRunning: true, trailingCheckpointShown: false }, undefined);
  assert.deepEqual(titles('earlier'), ['Earlier'], 'earlier turn remains visible while steer is queued');
  assert.deepEqual(titles('current'), [], 'queued mid-turn steer does not flash trailing visualize cards');

  // Reclosed checkpoint that never stood idle also stays held while running.
  const reclosed = { checkpointId: 'cp2', boundary: 'd2', trailing: true, reclosed: true };
  await render({ turnRunning: true, trailingCheckpointShown: false }, reclosed);
  assert.deepEqual(titles('current'), [], 'unshown reclosed trailing turn stays held');

  // Once the turn finishes, the card attaches cleanly.
  await render({ turnRunning: false, trailingCheckpointShown: true }, reclosed);
  assert.deepEqual(titles('current'), ['Current'], 'attaches once at true turn end');
});

test('isTrailingTurnTools stops at completed turn boundaries and TrailingTurnKeyContext reactively reveals prior turn cards', async (t) => {
  resetVisualizeCardMemory();
  resyncVisualizeStates([]);
  resetVisualizePanelMemory();
  const { dom, document, root } = installTestDom(t, {
    expose: ['HTMLElement', 'Node', 'Event', 'MouseEvent', 'CustomEvent'],
    rootId: 'root',
  });
  dom.window.mixdogDesktop = { visualizeCommand: async () => {} };
  t.after(() => {
    act(() => root.unmount());
    resetVisualizeCardMemory();
    resyncVisualizeStates([]);
    resetVisualizePanelMemory();
  });

  const sessionId = 'wake-boundary';
  const turn1Open = openItem('o-t1', 'v1', OTHER, 100, 'Turn 1 Preview');
  const wakeShell = { id: 'sh-2', kind: 'tool', name: 'shell', args: {}, result: 'ok', status: 'done' };

  // Promptless wake after AssistantPart(completion) or Error must not classify Turn 1's tools as trailing.
  const wakeAfterCompletion = [
    { _tag: 'UserMessage', key: 'u1', turnKey: 't1', item: { kind: 'user', id: 'u1', text: 'first' } },
    { _tag: 'ToolActivity', key: 'ta1', turnKey: 't1', items: [turn1Open] },
    {
      _tag: 'AssistantPart',
      key: 'a1',
      turnKey: 't1',
      item: { kind: 'assistant', id: 'a1', text: 'done' },
      completion: { kind: 'turndone', id: 'd1', status: 'done' },
    },
    { _tag: 'TurnGap', key: 'g1', turnKey: 't2' },
    { _tag: 'ToolActivity', key: 'ta2', turnKey: 't2', items: [wakeShell] },
    { _tag: 'Thinking', key: 'th2', turnKey: 't2' },
  ];
  assert.equal(isTrailingTurnTools(wakeAfterCompletion, [turn1Open]), false, 'completion boundary stops scan');
  assert.equal(isTrailingTurnTools(wakeAfterCompletion, [wakeShell]), true, 'wake tools are still trailing');

  const wakeAfterError = [
    { _tag: 'UserMessage', key: 'u1', turnKey: 't1', item: { kind: 'user', id: 'u1', text: 'first' } },
    { _tag: 'ToolActivity', key: 'ta1', turnKey: 't1', items: [turn1Open] },
    { _tag: 'Error', key: 'e1', turnKey: 't1', item: { kind: 'error', id: 'e1', text: 'boom' } },
    { _tag: 'ToolActivity', key: 'ta2', turnKey: 't2', items: [wakeShell] },
  ];
  assert.equal(isTrailingTurnTools(wakeAfterError, [turn1Open]), false, 'Error boundary stops scan');

  // Constant-identity rowsOf + memoized child still updates immediately when TrailingTurnKeyContext transitions.
  await act(async () =>
    applyVisualizeEvent({
      sessionId,
      state: state(sessionId, [tabView('v1', 'Turn 1 Preview', OTHER)]),
    })
  );
  const rowsRef = {
    current: [
      { _tag: 'UserMessage', key: 'u1', turnKey: 't1', item: { kind: 'user', id: 'u1', text: 'first' } },
      { _tag: 'ToolActivity', key: 'ta1', turnKey: 't1', items: [turn1Open] },
    ],
  };
  const constantRowsOf = () => rowsRef.current;
  const constantSurface = { sessionId, busy: true, turnRunning: true, onOpenSessionDiff() {}, onOpenFile() {} };
  const constantItems = [turn1Open];
  const MemoCard = React.memo(function MemoCard() {
    return h(ToolVisualizeCards, { items: constantItems, sessionId, rowTurnKey: 't1' });
  });
  const renderRows = (rows) => {
    rowsRef.current = rows;
    return act(async () =>
      root.render(
        h(
          TurnChangesContext.Provider,
          { value: constantSurface },
          h(
            TurnRowsContext.Provider,
            { value: constantRowsOf },
            h(TrailingTurnKeyContext.Provider, { value: trailingOpenTurnKey(rows) }, h(MemoCard))
          )
        )
      )
    );
  };
  const tiles = () => [...document.querySelectorAll('.transcript-visualize-tile b')].map((n) => n.textContent);

  await renderRows(rowsRef.current);
  assert.deepEqual(tiles(), [], 'held while Turn 1 is the trailing open turn');

  // Transition to a promptless wake after Turn 1 completes while turnRunning stays true.
  await renderRows(wakeAfterCompletion);
  assert.deepEqual(
    tiles(),
    ['Turn 1 Preview'],
    'memoized prior row reveals immediately via TrailingTurnKeyContext when next turn starts'
  );
});

test('returning to an evicted session with goneOpens draws the same tiles while rehydrating and after', async (t) => {
  resetVisualizeCardMemory();
  resyncVisualizeStates([]);
  resetVisualizePanelMemory();
  const { dom, document, root } = installTestDom(t, {
    expose: ['HTMLElement', 'Node', 'Event', 'MouseEvent', 'CustomEvent'],
    rootId: 'root',
  });
  let resolveSnapshot;
  dom.window.mixdogDesktop = {
    visualizeCommand: async () => {},
    visualizeState: () =>
      new Promise((resolve) => {
        resolveSnapshot = resolve;
      }),
  };
  const sessionId = 'evict-no-flash';
  const goneOpen = openItem('o-gone', 'v1', OTHER, 100, 'Removed Tab');
  const keptOpen = openItem('o-kept', 'v2', TARGET, 200, 'Kept Tab');
  const heavyState = state(
    sessionId,
    [
      {
        ...tabView('v2', 'Kept Tab', TARGET),
        panes: [{ kind: 'html', target: TARGET, inline: { kind: 'html', source: `<p>${'a'.repeat(120_000)}</p>` } }],
      },
    ],
    { goneOpens: [{ tab: 'v1', call: 'o-gone' }] }
  );
  t.after(() => {
    act(() => root.unmount());
    releaseVisualizeSession(sessionId);
    resetVisualizeCardMemory();
    resyncVisualizeStates([]);
    resetVisualizePanelMemory();
  });

  await act(async () => applyVisualizeEvent({ sessionId, state: heavyState }));
  enforceRendererCacheBudget(0);

  await act(async () => root.render(h(ToolVisualizeCards, { items: [goneOpen, keptOpen], sessionId })));
  const tiles = () =>
    [...document.querySelectorAll('.transcript-visualize-tile')].map((tile) => [
      tile.querySelector('b').textContent,
      tile.dataset.visualizeCard,
    ]);
  const removed = ['Removed Tab', 'closed'];
  assert.deepEqual(
    tiles(),
    [removed, ['Kept Tab', 'open']],
    'while rehydrating: gone opens stay closed, other opens are not prematurely marked closed'
  );

  const hydrated = new Promise((resolve) => {
    const off = subscribe(() => {
      if (isVisualizeStateRehydrating(sessionId)) return;
      off();
      resolve();
    });
  });
  await act(async () => {
    resolveSnapshot([heavyState]);
    await hydrated;
  });
  assert.deepEqual(tiles(), [removed, ['Kept Tab', 'open']], 'the same tiles: zero closed-to-open flip');
});

test('clicking a tile while an evicted session rehydrates waits for state and activates the existing tab instead of reopening a duplicate', async (t) => {
  resetVisualizeCardMemory();
  resyncVisualizeStates([]);
  resetVisualizePanelMemory();
  const { dom, document, root } = installTestDom(t, {
    expose: ['HTMLElement', 'Node', 'Event', 'MouseEvent', 'CustomEvent'],
    rootId: 'root',
  });
  let resolveSnapshot;
  const commands = [];
  dom.window.mixdogDesktop = {
    visualizeCommand: async (command) => {
      commands.push(command);
    },
    visualizeState: () =>
      new Promise((resolve) => {
        resolveSnapshot = resolve;
      }),
  };
  const sessionId = 'evict-click-no-dup';
  const keptOpen = openItem('o-kept', 'v2', TARGET, 200, 'Kept Tab');
  const heavyState = state(sessionId, [
    {
      ...tabView('v2', 'Kept Tab', TARGET),
      panes: [{ kind: 'html', target: TARGET, inline: { kind: 'html', source: `<p>${'c'.repeat(120_000)}</p>` } }],
    },
  ]);
  t.after(() => {
    act(() => root.unmount());
    releaseVisualizeSession(sessionId);
    resetVisualizeCardMemory();
    resyncVisualizeStates([]);
    resetVisualizePanelMemory();
  });

  await act(async () => applyVisualizeEvent({ sessionId, state: heavyState }));
  enforceRendererCacheBudget(0);
  assert.equal(isVisualizeStateRehydrating(sessionId), true);

  await act(async () => root.render(h(ToolVisualizeCards, { items: [keptOpen], sessionId })));
  const tile = document.querySelector('.transcript-visualize-tile');
  assert.equal(tile?.dataset.visualizeCard, 'open', 'tile is not drawn closed while rehydrating');

  // Click BEFORE rehydration finishes.
  await act(async () => {
    tile.dispatchEvent(new dom.window.MouseEvent('click', { bubbles: true, cancelable: true }));
  });
  assert.deepEqual(commands, [], 'no reopen sent before panel state resolves');

  const hydrated = new Promise((resolve) => {
    const off = subscribe(() => {
      if (isVisualizeStateRehydrating(sessionId)) return;
      off();
      resolve();
    });
  });
  await act(async () => {
    resolveSnapshot([heavyState]);
    await hydrated;
  });
  assert.equal(
    commands.some((cmd) => cmd.action === 'reopen'),
    false,
    `never sends reopen for an existing tab (${JSON.stringify(commands)})`
  );
});

test('failed rehydration mounts transcript tiles without resetting retries or looping without navigation', async (t) => {
  resetVisualizeCardMemory();
  resyncVisualizeStates([]);
  resetVisualizePanelMemory();
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const flushMicrotasks = async () => {
    for (let i = 0; i < 8; i += 1) await Promise.resolve();
  };
  const { dom, document, root } = installTestDom(t, {
    expose: ['HTMLElement', 'Node', 'Event', 'MouseEvent', 'CustomEvent'],
    rootId: 'root',
  });
  const sessionId = 'evict-no-loop';
  const keptOpen = openItem('o-kept', 'v2', TARGET, 200, 'Kept Tab');
  const heavyState = state(sessionId, [
    {
      ...tabView('v2', 'Kept Tab', TARGET),
      panes: [{ kind: 'html', target: TARGET, inline: { kind: 'html', source: `<p>${'b'.repeat(120_000)}</p>` } }],
    },
  ]);
  let calls = 0;
  let shouldFail = true;
  dom.window.mixdogDesktop = {
    visualizeCommand: async () => {},
    visualizeState: () => {
      calls += 1;
      if (shouldFail) return Promise.reject(new Error(`ipc failure ${calls}`));
      return Promise.resolve([heavyState]);
    },
  };
  function PassiveReader({ id }) {
    useVisualizeState(id);
    return null;
  }
  t.after(() => {
    act(() => root.unmount());
    releaseVisualizeSession(sessionId);
    resetVisualizeCardMemory();
    resyncVisualizeStates([]);
    resetVisualizePanelMemory();
  });

  await act(async () => applyVisualizeEvent({ sessionId, state: heavyState }));
  enforceRendererCacheBudget(0);
  assert.equal(isVisualizeStateRehydrating(sessionId), true);

  // Initial mount starts attempt 1; failure mounts VisualizeTile without triggering an immediate retry loop.
  await act(async () => {
    root.render(h(ToolVisualizeCards, { items: [keptOpen], sessionId }));
    await flushMicrotasks();
  });
  const tiles = () => [...document.querySelectorAll('.transcript-visualize-tile b')].map((n) => n.textContent);
  assert.equal(calls, 1);
  assert.deepEqual(tiles(), ['Kept Tab'], 'tile renders after failed attempt without hiding in a loop');

  // Automatic bounded retries run on schedule (attempt 2, attempt 3) and then stop completely.
  await act(async () => {
    t.mock.timers.tick(1_500);
    await flushMicrotasks();
  });
  assert.equal(calls, 2);
  await act(async () => {
    t.mock.timers.tick(1_500);
    await flushMicrotasks();
  });
  assert.equal(calls, 3);
  assert.deepEqual(tiles(), ['Kept Tab']);

  // Advancing time and mounting another passive useVisualizeState reader must not reset retries.
  await act(async () => {
    root.render(
      h(
        React.Fragment,
        null,
        h(ToolVisualizeCards, { items: [keptOpen], sessionId }),
        h(PassiveReader, { id: sessionId })
      )
    );
    t.mock.timers.tick(10_000);
    await flushMicrotasks();
  });
  assert.equal(calls, 3, 'passive subscriptions never reset retry bounds or loop reads');

  // A genuine panel visit resets retries and recovers the session.
  shouldFail = false;
  await act(async () => {
    setVisualizePanelOnScreen(sessionId, true);
    await flushMicrotasks();
  });
  assert.equal(calls, 4);
  assert.equal(isVisualizeStateRehydrating(sessionId), false);
});

test('a failed panel-state reload never draws an existing tab tile as closed and never sends reopen on click while unknown', async (t) => {
  resetVisualizeCardMemory();
  resyncVisualizeStates([]);
  resetVisualizePanelMemory();
  const flushMicrotasks = async () => {
    for (let i = 0; i < 8; i += 1) await Promise.resolve();
  };
  const { dom, document, root } = installTestDom(t, {
    expose: ['HTMLElement', 'Node', 'Event', 'MouseEvent', 'CustomEvent'],
    rootId: 'root',
  });
  const sessionId = 'evict-failed-not-closed';
  const keptOpen = openItem('o-kept', 'v2', TARGET, 200, 'Kept Tab');
  const heavyState = state(sessionId, [
    {
      ...tabView('v2', 'Kept Tab', TARGET),
      panes: [{ kind: 'html', target: TARGET, inline: { kind: 'html', source: `<p>${'d'.repeat(120_000)}</p>` } }],
    },
  ]);
  const commands = [];
  let failReload = true;
  let reloadCalls = 0;
  dom.window.mixdogDesktop = {
    visualizeCommand: async (cmd) => {
      commands.push(cmd);
    },
    visualizeState: () => {
      reloadCalls += 1;
      if (failReload) return Promise.reject(new Error(`ipc reload failed #${reloadCalls}`));
      return Promise.resolve([heavyState]);
    },
  };
  t.after(() => {
    act(() => root.unmount());
    releaseVisualizeSession(sessionId);
    resetVisualizeCardMemory();
    resyncVisualizeStates([]);
    resetVisualizePanelMemory();
  });

  await act(async () => applyVisualizeEvent({ sessionId, state: heavyState }));
  enforceRendererCacheBudget(0);

  // Mount triggers rehydration, which fails.
  await act(async () => {
    root.render(h(ToolVisualizeCards, { items: [keptOpen], sessionId }));
    await flushMicrotasks();
  });
  assert.equal(reloadCalls, 1);
  assert.equal(isVisualizeStateRehydrating(sessionId), false, 'rehydration attempt settled as failed');
  const tile = document.querySelector('.transcript-visualize-tile');
  assert.equal(tile?.dataset.visualizeCard, 'open', 'unknown state after failed reload is never drawn as closed');
  assert.equal(tile?.classList.contains('is-closed'), false, 'tile does not get is-closed styling');

  // Clicking while state reload continues to fail retries the read and NEVER sends `reopen`.
  await act(async () => {
    tile.dispatchEvent(new dom.window.MouseEvent('click', { bubbles: true, cancelable: true }));
    await flushMicrotasks();
  });
  assert.equal(reloadCalls, 2, 'click retried panel-state reload');
  assert.deepEqual(commands, [], 'never sends reopen when panel state stays unknown');
  assert.equal(tile?.dataset.visualizeCard, 'open', 'tile remains not closed while unknown');

  // Once the host recovers, clicking rehydrates the existing tab and focuses it without sending `reopen`.
  failReload = false;
  await act(async () => {
    tile.dispatchEvent(new dom.window.MouseEvent('click', { bubbles: true, cancelable: true }));
    await flushMicrotasks();
  });
  assert.equal(reloadCalls, 3);
  assert.equal(
    commands.some((cmd) => cmd.action === 'reopen'),
    false,
    `never sends reopen for an existing tab (${JSON.stringify(commands)})`
  );
  assert.equal(tile?.dataset.visualizeCard, 'open');
});

test('cold start: before any subscriber starts hydration, an existing tab commits open from render 1 (never closed -> open)', async (t) => {
  resetVisualizeCardMemory();
  resyncVisualizeStates([]);
  resetVisualizePanelMemory();
  const { dom, document, root } = installTestDom(t, {
    expose: ['HTMLElement', 'Node', 'Event', 'MouseEvent', 'CustomEvent', 'MutationObserver'],
    rootId: 'root',
  });
  const sessionId = 'cold-start-open';
  const keptOpen = openItem('o-cold', 'v2', TARGET, 200, 'Cold Tab');
  const existingState = state(sessionId, [tabView('v2', 'Cold Tab', TARGET)]);
  let resolveInitial;
  let hydrateCalls = 0;
  const commands = [];
  dom.window.mixdogDesktop = {
    onVisualizeChanged: () => () => {},
    visualizeCommand: async (cmd) => {
      commands.push(cmd);
    },
    visualizeState: () => {
      hydrateCalls += 1;
      return new Promise((resolve) => {
        resolveInitial = resolve;
      });
    },
  };
  t.after(() => {
    act(() => root.unmount());
    releaseVisualizeSession(sessionId);
    resetVisualizeCardMemory();
    resyncVisualizeStates([]);
    resetVisualizePanelMemory();
  });

  // Before any component subscribes or calls connect(): state is unknown, never closed.
  assert.equal(
    isVisualizeStatePending(sessionId),
    true,
    'cold start reports pending before any subscriber starts hydration'
  );
  assert.equal(hydrateCalls, 0, 'hydration has not even started yet');

  // Observe every committed state on the tile from the very first synchronous commit onward.
  const seenStates = [];
  const recordTile = () => {
    const tile = document.querySelector('.transcript-visualize-tile');
    if (tile) seenStates.push([tile.dataset.visualizeCard, tile.classList.contains('is-closed')]);
  };
  const observer = new dom.window.MutationObserver(() => recordTile());
  observer.observe(document.getElementById('root'), {
    subtree: true,
    childList: true,
    attributes: true,
    attributeFilter: ['data-visualize-card', 'class'],
  });
  t.after(() => observer.disconnect());

  // First commit happens synchronously before passive subscribe effects run connect().
  flushSync(() => {
    root.render(h(ToolVisualizeCards, { items: [keptOpen], sessionId }));
  });
  recordTile();
  assert.deepEqual(seenStates[0], ['open', false], 'very first commit draws tile as open (unknown), never closed');

  // Flush effects so useSyncExternalStore subscribes and starts initial visualizeState().
  await act(async () => {});
  assert.equal(hydrateCalls, 1, 'subscriber started startup hydration');
  assert.equal(isVisualizeStatePending(sessionId), true, 'still pending while host answer is in flight');
  recordTile();

  // Clicking before host answers waits for hydration and never sends reopen.
  const tile = document.querySelector('.transcript-visualize-tile');
  await act(async () => {
    tile.dispatchEvent(new dom.window.MouseEvent('click', { bubbles: true, cancelable: true }));
    resolveInitial([existingState]);
  });
  recordTile();

  assert.equal(isVisualizeStatePending(sessionId), false, 'settled after first host answer');
  assert.ok(
    seenStates.every(([cardState, isClosed]) => cardState === 'open' && !isClosed),
    `tile never committed as closed on cold start (${JSON.stringify(seenStates)})`
  );
  assert.equal(
    commands.some((cmd) => cmd.action === 'reopen'),
    false,
    `never sends reopen for existing tab on cold start (${JSON.stringify(commands)})`
  );
});

test('cold start: a tab that actually is closed transitions to closed only after the first host answer arrives', async (t) => {
  resetVisualizeCardMemory();
  resyncVisualizeStates([]);
  resetVisualizePanelMemory();
  const { dom, document, root } = installTestDom(t, {
    expose: ['HTMLElement', 'Node', 'Event', 'MouseEvent', 'CustomEvent'],
    rootId: 'root',
  });
  const sessionId = 'cold-start-closed';
  const goneOpen = openItem('o-cold-closed', 'v9', TARGET, 200, 'Gone Tab');
  let resolveInitial;
  dom.window.mixdogDesktop = {
    onVisualizeChanged: () => () => {},
    visualizeCommand: async () => {},
    visualizeState: () =>
      new Promise((resolve) => {
        resolveInitial = resolve;
      }),
  };
  t.after(() => {
    act(() => root.unmount());
    releaseVisualizeSession(sessionId);
    resetVisualizeCardMemory();
    resyncVisualizeStates([]);
    resetVisualizePanelMemory();
  });

  flushSync(() => {
    root.render(h(ToolVisualizeCards, { items: [goneOpen], sessionId }));
  });
  assert.equal(
    document.querySelector('.transcript-visualize-tile')?.dataset.visualizeCard,
    'open',
    'unknown before host answer: not drawn closed on commit 1'
  );
  await act(async () => {});
  assert.equal(
    document.querySelector('.transcript-visualize-tile')?.dataset.visualizeCard,
    'open',
    'still not drawn closed while host read is in flight'
  );
  await act(async () => {
    resolveInitial([]);
  });
  assert.equal(isVisualizeStatePending(sessionId), false);
  assert.equal(
    document.querySelector('.transcript-visualize-tile')?.dataset.visualizeCard,
    'closed',
    'drawn closed only once host confirms no live tab exists'
  );
});

test('an unkept live reload keeps the newest card on its placeholder until its own v0 picture exists', async (t) => {
  const sessionId = 'unkept-card-tile';
  const item = openItem('o-unkept', 'v1', TARGET, 100, 'Live Page');
  const { card, send } = await mountCards(t, [{ sessionId, items: [item] }]);
  const picV1 =
    'data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGP4z8DwHwAFAAH/iZk9HQAAAABJRU5ErkJggg==';
  const picV0 =
    'data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGNgYGBgAAAABQABpfZFQAAAAABJRU5ErkJggg==';

  // Initially showing kept version 1 with its thumbnail.
  await send(sessionId, {
    state: {
      sessionId,
      active: 'v1',
      tabs: [
        tabView('v1', 'Live Page', TARGET, {
          revision: 1,
          version: null,
          versions: [{ n: 1, at: 1 }],
          thumbnail: picV1,
          thumbnailVersion: 1,
        }),
      ],
    },
  });
  assert.equal(card(sessionId)?.querySelector('.transcript-visualize-thumb img')?.getAttribute('src'), picV1);

  // Unkept live reload arrives (liveUnkept: true) before its v0 capture finishes: must show placeholder, never v1.
  await send(sessionId, {
    state: {
      sessionId,
      active: 'v1',
      tabs: [
        tabView('v1', 'Live Page', TARGET, {
          revision: 2,
          version: null,
          liveUnkept: true,
          versions: [{ n: 1, at: 1 }],
          thumbnail: picV1,
          thumbnailVersion: 1,
        }),
      ],
    },
  });
  assert.equal(
    card(sessionId)?.querySelector('.transcript-visualize-thumb img'),
    null,
    'never shows v1 picture for an unkept live reload'
  );
  assert.equal(card(sessionId)?.querySelector('.transcript-visualize-tile')?.dataset.version, undefined);

  // Once the unkept reload gets its own v0 picture, the card shows it.
  await send(sessionId, {
    state: {
      sessionId,
      active: 'v1',
      tabs: [
        tabView('v1', 'Live Page', TARGET, {
          revision: 2,
          version: null,
          liveUnkept: true,
          versions: [{ n: 1, at: 1 }],
          thumbnail: picV0,
          thumbnailVersion: 0,
        }),
      ],
    },
  });
  assert.equal(card(sessionId)?.querySelector('.transcript-visualize-thumb img')?.getAttribute('src'), picV0);
});

test('a picture drawn without its network is shown but not remembered: a card mounted again asks again', async (t) => {
  const image = (text) => `data:image/png;base64,${Buffer.from(text).toString('base64')}`;
  const sessionId = 'offline-picture';
  const items = [openItem('o-offline', 'v1', TARGET, 100, 'Page')];
  const { card, send, mount, unmount } = await mountCards(t, [{ sessionId, items }]);
  const shown = () => card(sessionId)?.querySelector('.transcript-visualize-thumb img')?.getAttribute('src');
  const tab = (extra) =>
    state(sessionId, [tabView('v1', 'Page', TARGET, { version: null, versions: [{ n: 1, at: 1 }], ...extra })]);
  let answer = { thumbnail: image('asked'), thumbnailOffline: true };
  let asked = 0;
  window.mixdogDesktop.visualizeCommand = async ({ action }) => {
    if (action !== 'thumbnail') return undefined;
    asked += 1;
    return answer;
  };
  const settle = () => act(async () => new Promise((resolve) => setTimeout(resolve, 20)));
  // As a paired device: its state carries no picture, only the answer does.
  await send(sessionId, { state: tab({}) });
  await settle();
  assert.deepEqual([shown(), asked], [image('asked'), 1]);
  // The desktop window is told of the same picture by the tab too: that is no new question.
  await send(sessionId, {
    state: tab({ thumbnail: image('asked'), thumbnailVersion: 1, thumbnailOffline: true }),
  });
  await settle();
  assert.deepEqual([shown(), asked], [image('asked'), 1]);

  await unmount();
  answer = { thumbnail: image('final') };
  await mount();
  await settle();
  assert.deepEqual([shown(), asked], [image('final'), 2]);

  await unmount();
  answer = undefined;
  await mount();
  await settle();
  assert.deepEqual([shown(), asked], [image('final'), 2], 'the final one is kept');
});

test('after a restart a card keeps no picture drawn without its network', async (t) => {
  const picture = `data:image/png;base64,${Buffer.from('bare').toString('base64')}`;
  const sessionId = 'offline-restart';
  const items = [openItem('o-offline-restart', 'v1', TARGET, 100, 'Page')];
  const { card, send, mount, unmount } = await mountCards(t, [{ sessionId, items }]);
  const shown = () => card(sessionId)?.querySelector('.transcript-visualize-thumb img')?.getAttribute('src');
  const versions = [
    { n: 1, at: 1 },
    { n: 2, at: 2 },
  ];
  const drawn = { version: null, versions, thumbnail: picture, thumbnailVersion: 2, thumbnailOffline: true };
  await send(sessionId, { state: state(sessionId, [tabView('v1', 'Page', TARGET, drawn)]) });
  assert.equal(shown(), picture);
  await unmount();
  resetVisualizeCardMemory();
  resyncVisualizeStates([]);
  resetVisualizePanelMemory();
  hydrateVisualizeStates([state(sessionId, [])]);
  await mount();
  assert.equal(shown(), undefined);
});

test('after a restart a card keeps the picture it last showed, whatever version its turn ended on', async (t) => {
  const picture =
    'data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGP4z8DwHwAFAAH/iZk9HQAAAABJRU5ErkJggg==';
  const sessionId = 'restart-picture';
  // The turn edited the page after opening it: the open names no version, the turn ended on version 2.
  const sessions = [{ sessionId, items: [openItem('o-restart', 'v1', TARGET, 100, 'Page')] }];
  const { card, send, mount, unmount } = await mountCards(t, sessions);
  const shown = () => card(sessionId)?.querySelector('.transcript-visualize-thumb img')?.getAttribute('src');
  await send(sessionId, {
    state: state(sessionId, [
      tabView('v1', 'Page', TARGET, {
        version: null,
        versions: [
          { n: 1, at: 1 },
          { n: 2, at: 2 },
        ],
        thumbnail: picture,
        thumbnailVersion: 2,
      }),
    ]),
  });
  assert.equal(shown(), picture);
  await unmount();
  resetVisualizeCardMemory();
  resyncVisualizeStates([]);
  resetVisualizePanelMemory();
  hydrateVisualizeStates([state(sessionId, [])]);
  await mount();
  assert.equal(shown(), picture);
});
