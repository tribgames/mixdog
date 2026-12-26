import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';
import { DESKTOP_WORKSPACE_MIN_WIDTH } from '../shared/window-layout.ts';
import {
  publishSessionRailSlot,
  SESSION_RAIL_GAP,
  SESSION_RAIL_MIN_WIDTH,
  sessionRailFit,
  sessionRailHost,
  sessionRailSlot,
} from './session-rail-layout.ts';
import { PANE_SIDE_DOCK_SHEET_FRAME_WIDTH, SESSION_RAIL_WIDTH_KEY } from './pane-side-dock-model.ts';
import { sessionProjectMove } from './session-project-move.ts';
import { islandAgentRows } from './agent-activity-model.ts';
import { requestOpenModelPicker, OPEN_MODEL_PICKER_EVENT } from './model-picker-event.ts';
import { t } from './i18n.ts';

const FRAME = PANE_SIDE_DOCK_SHEET_FRAME_WIDTH;

// The pane width in which the conversation at its floor and a panel `width` wide, with its edges, just fit.
const paneFor = (width) => DESKTOP_WORKSPACE_MIN_WIDTH + SESSION_RAIL_GAP + width;
test('the panel takes what the conversation at its floor leaves it, down to its minimum, then gives way', () => {
  // A panel the user widened to 400.
  const fit = (cellWidth) => sessionRailFit({ cellWidth, railPref: 400 });
  const beside = (width) => ({ width, reserve: width + SESSION_RAIL_GAP });
  assert.deepEqual(fit(3000), beside(400), 'no wider than its preferred width');
  assert.deepEqual(fit(paneFor(400)), beside(400));
  assert.deepEqual(fit(paneFor(400) - 1), beside(399), 'then the panel gives up width');
  assert.deepEqual(fit(paneFor(SESSION_RAIL_MIN_WIDTH)), beside(SESSION_RAIL_MIN_WIDTH));
  assert.deepEqual(
    fit(paneFor(SESSION_RAIL_MIN_WIDTH) - 1),
    { width: 0, reserve: 0 },
    'the conversation at its floor leaves less than its minimum: no panel, nothing given up'
  );
});

test('at no pane width does the panel take the conversation below its floor or lie over it', () => {
  for (const pref of [SESSION_RAIL_MIN_WIDTH, 400, 560]) {
    for (let cellWidth = 1; cellWidth <= 3000; cellWidth += 1) {
      const fitted = sessionRailFit({ cellWidth, railPref: pref });
      const label = `${pref}px panel in a ${cellWidth}px pane`;
      if (fitted.width === 0) {
        assert.equal(fitted.reserve, 0, `${label}: nothing given up`);
        continue;
      }
      assert.ok(fitted.width >= SESSION_RAIL_MIN_WIDTH, `${label}: at least its minimum`);
      assert.equal(fitted.reserve, fitted.width + SESSION_RAIL_GAP, `${label}: the conversation gives up its band`);
      assert.ok(
        cellWidth - fitted.reserve >= DESKTOP_WORKSPACE_MIN_WIDTH,
        `${label}: the conversation keeps its floor`
      );
    }
  }
});

test('the panel belongs to the session or draft the pane shows: a retained or another conversation keeps its composer', () => {
  const element = { nodeType: 1 };
  const host = (conversation) => sessionRailHost(sessionRailSlot('leaf'), conversation);
  publishSessionRailSlot('leaf', null);
  assert.equal(host({ sessionId: 'b', onScreen: true }), null, 'no panel');
  assert.equal(host({ sessionId: '', draftId: 'd1', onScreen: true }), null, 'no panel for a draft either');
  publishSessionRailSlot('leaf', { element, sessionId: 'b', draftId: '' });
  assert.equal(host({ sessionId: 'b', onScreen: true }), element, 'the shown session draws the panel');
  assert.equal(host({ sessionId: '', draftId: 'd1', onScreen: true }), null, "a draft beside the pane's session");
  assert.equal(host({ sessionId: '', onScreen: true }), null);
  assert.equal(host({ sessionId: 'a', onScreen: false }), null, 'session A, retained behind B');
  assert.equal(host({ sessionId: 'a', onScreen: true }), null, 'another session on screen (a dock conversation)');
  assert.equal(host({ sessionId: 'b', onScreen: false }), null, 'the same session parked off screen');
  publishSessionRailSlot('leaf', { element, sessionId: '', draftId: 'd1' });
  assert.equal(host({ sessionId: '', draftId: 'd1', onScreen: true }), element, 'the shown draft draws the panel');
  assert.equal(host({ sessionId: '', draftId: 'd2', onScreen: true }), null, 'another draft');
  assert.equal(host({ sessionId: '', draftId: 'd1', onScreen: false }), null, 'the same draft retained or parked');
  assert.equal(host({ sessionId: 'b', onScreen: true }), null, 'a session on screen beside the draft');
  assert.equal(host({ sessionId: '', onScreen: true }), null);
  publishSessionRailSlot('leaf', null);
});

test('one calculation places the dock and the panel from the pane cell', async () => {
  const { paneDockRailLayout } = await import('./pane-side-dock.tsx');
  const pair = {
    openNow: true,
    mobileSheet: false,
    diffShowing: true,
    sessionSurfaceShowing: false,
    sessionMin: 0,
    sessionPref: 0,
    panelPref: 400,
    diffPref: 400,
  };
  const layout = (cellWidth, bottom = false) =>
    paneDockRailLayout({ cellWidth, bottom, sheetFrame: FRAME, rail: 400, dock: pair });
  // A dock open at the pane's side covers the panel, floating (the diff pair at 1,100 px) or inline beside the
  // conversation with room to spare: the conversation gives up room for the dock alone.
  const narrow = layout(1100);
  assert.equal(narrow.dock.overlay, true);
  assert.equal(narrow.dock.pairShowing, true);
  assert.deepEqual([narrow.rail.width, narrow.rail.reserve], [0, 0]);
  const wide = layout(paneFor(400) + FRAME + 800);
  assert.equal(wide.dock.overlay, false);
  assert.equal(wide.dock.pairShowing, true);
  assert.equal(wide.dock.baseAsideWidth + wide.dock.diffWidth, 800);
  assert.deepEqual([wide.rail.width, wide.rail.reserve], [0, 0]);
  // Folded, the panel is back where the pane's width puts it; a dock below the chat covers nothing.
  const folded = paneDockRailLayout({
    cellWidth: 1100,
    bottom: false,
    sheetFrame: FRAME,
    rail: 400,
    dock: { ...pair, openNow: false },
  });
  assert.deepEqual(folded.rail, sessionRailFit({ cellWidth: 1100, railPref: 400 }));
  assert.equal(layout(paneFor(400), true).rail.width, 400);
  // Off: the dock alone.
  assert.equal(
    paneDockRailLayout({ cellWidth: 3000, bottom: false, sheetFrame: FRAME, rail: null, dock: pair }).rail.width,
    0
  );
});

test('one panel width, live in every pane; the resize edge takes keys', async (t) => {
  const { useSessionRailWidth, setSessionRailWidth, resetSessionRailWidth } = await import('./session-rail-layout.ts');
  const { sessionRailWidthForKey } = await import('./SessionRailCard.tsx');
  const widths = {};
  function Pane({ id }) {
    widths[id] = useSessionRailWidth();
    return null;
  }
  const { root } = await mount(
    t,
    React.createElement(
      React.Fragment,
      null,
      React.createElement(Pane, { id: 'a' }),
      React.createElement(Pane, { id: 'b' })
    )
  );
  window.localStorage.removeItem(SESSION_RAIL_WIDTH_KEY);
  resetSessionRailWidth();
  await act(async () => setSessionRailWidth(500, false));
  assert.deepEqual(widths, { a: 500, b: 500 });
  await act(async () => setSessionRailWidth(9999, true));
  assert.deepEqual(widths, { a: 560, b: 560 });
  await act(async () => root.render(null));
  resetSessionRailWidth();
  setSessionRailWidth(400, true);
  assert.equal(sessionRailWidthForKey('ArrowLeft', 400), 416, 'Left widens the panel');
  assert.equal(sessionRailWidthForKey('ArrowRight', 400), 384);
  assert.equal(sessionRailWidthForKey('Home', 400), SESSION_RAIL_MIN_WIDTH);
  assert.equal(sessionRailWidthForKey('End', 400), 560);
  assert.equal(sessionRailWidthForKey('a', 400), null);
});

async function railCard(t, props) {
  const { SessionRailCard } = await import('./SessionRailCard.tsx');
  const { document, root } = await mount(t, null);
  const proto = window.HTMLElement.prototype;
  const captured = new Set();
  proto.setPointerCapture ??= (id) => {
    captured.add(id);
  };
  proto.releasePointerCapture ??= (id) => {
    captured.delete(id);
  };
  proto.hasPointerCapture ??= (id) => captured.has(id);
  const element = (next = {}) =>
    React.createElement(SessionRailCard, {
      leafId: 'leaf-rail',
      sessionId: LEAD,
      width: 400,
      reserve: 0,
      ...props,
      ...next,
    });
  await act(async () => root.render(element()));
  return { document, root, element };
}

test('the panel has no head row: its resize edge, then the body its sections fill from the top; the panel keeps its name', async (t) => {
  const view = await railCard(t, {});
  const panel = view.document.querySelector('.session-rail');
  assert.equal(panel.getAttribute('aria-label'), 'Side panel');
  assert.equal(view.document.querySelector('.session-rail-head'), null, 'no head');
  assert.deepEqual(
    [...panel.children].map((child) => child.className),
    ['workbench-side-panel-resize session-rail-resize', 'session-rail-body']
  );
  assert.equal(panel.textContent, '', 'no title');
  assert.equal(panel.querySelector('button'), null, 'no tools of its own');
  await act(async () => view.root.render(null));
});

test('the conversation is told the room it gives up for the panel, and is given it back when the panel goes', async (t) => {
  const view = await railCard(t, { reserve: 344 });
  const cell = view.document.querySelector('.session-rail').parentElement;
  assert.equal(cell.style.getPropertyValue('--session-rail-reserve'), '344px');
  await act(async () => view.root.render(view.element({ reserve: 0 })));
  assert.equal(cell.style.getPropertyValue('--session-rail-reserve'), '0px');
  await act(async () => view.root.render(null));
  assert.equal(cell.style.getPropertyValue('--session-rail-reserve'), '');
});

test("the cell carries the panel's band, with a reserve or without, and loses it with the panel", async (t) => {
  const view = await railCard(t, { width: 400, reserve: 0 });
  const cell = view.document.querySelector('.session-rail').parentElement;
  assert.equal(cell.style.getPropertyValue('--session-rail-band'), `${400 + SESSION_RAIL_GAP}px`);
  await act(async () => view.root.render(view.element({ width: 336, reserve: 336 + SESSION_RAIL_GAP })));
  assert.equal(
    cell.style.getPropertyValue('--session-rail-band'),
    `${336 + SESSION_RAIL_GAP}px`,
    'the tab strip ends at the panel either way'
  );
  await act(async () => view.root.render(null));
  assert.equal(cell.style.getPropertyValue('--session-rail-band'), '');
});

test("a press on the panel's frame selects its pane, so what is typed next goes to that pane", async (t) => {
  let selected = 0;
  const view = await railCard(t, { onFocusPane: () => selected++ });
  const press = (target, button = 0) =>
    target.dispatchEvent(new window.PointerEvent('pointerdown', { bubbles: true, button }));
  await act(async () => press(view.document.querySelector('.session-rail-body'), 2));
  assert.equal(selected, 0, 'only the primary button');
  await act(async () => press(view.document.querySelector('.session-rail-body')));
  assert.equal(selected, 1, 'the body');
  await act(async () => press(view.document.querySelector('.session-rail-resize')));
  assert.equal(selected, 2, 'the resize edge');
  // The focused pane's panel is given no selector: nothing to select.
  await act(async () => view.root.render(view.element({ onFocusPane: undefined })));
  await act(async () => press(view.document.querySelector('.session-rail-body')));
  assert.equal(selected, 2);
});

test('the remembered width is only what a drag or a key chose: a still press or a cancelled drag leaves it', async (t) => {
  const { resetSessionRailWidth, setSessionRailWidth, useSessionRailWidth } = await import('./session-rail-layout.ts');
  // A roomy pane chose 500; this pane's cell fits the panel at 336.
  const view = await railCard(t, { width: 336 });
  const { document } = view;
  window.localStorage.removeItem(SESSION_RAIL_WIDTH_KEY);
  resetSessionRailWidth();
  setSessionRailWidth(500, true);
  let shared;
  function Roomy() {
    shared = useSessionRailWidth();
    return null;
  }
  await act(async () =>
    view.root.render(React.createElement(React.Fragment, null, view.element(), React.createElement(Roomy)))
  );
  const edge = () => document.querySelector('.session-rail-resize');
  const pointer = (type, clientX, clientY = 0) =>
    act(async () =>
      edge().dispatchEvent(new window.PointerEvent(type, { bubbles: true, button: 0, pointerId: 1, clientX, clientY }))
    );
  await pointer('pointerdown', 100);
  await pointer('pointerup', 100);
  assert.equal(shared, 500, 'a press without movement');
  assert.equal(window.localStorage.getItem(SESSION_RAIL_WIDTH_KEY), '500');
  await pointer('pointerdown', 100);
  await pointer('pointermove', 100, 10);
  await pointer('pointerup', 100, 10);
  assert.equal(shared, 500, 'a move straight down the edge');
  assert.equal(window.localStorage.getItem(SESSION_RAIL_WIDTH_KEY), '500');
  await pointer('pointerdown', 100);
  await pointer('pointermove', 90);
  await pointer('pointermove', 100);
  await pointer('pointerup', 100);
  assert.equal(shared, 500, 'a drag that came back to where it started');
  assert.equal(window.localStorage.getItem(SESSION_RAIL_WIDTH_KEY), '500');
  await pointer('pointerdown', 100);
  await pointer('pointermove', 90);
  assert.equal(shared, 500, 'preview stays imperative without re-rendering store subscribers');
  assert.equal(
    document.querySelector('.session-rail').style.width,
    '346px',
    'the drag previews imperatively on the DOM'
  );
  await act(async () =>
    edge().dispatchEvent(new window.PointerEvent('pointercancel', { bubbles: true, pointerId: 1 }))
  );
  assert.equal(shared, 500, 'a cancel puts back the width chosen before the drag');
  assert.equal(document.querySelector('.session-rail').style.width, '336px', 'cancel restores the rendered width');
  assert.equal(window.localStorage.getItem(SESSION_RAIL_WIDTH_KEY), '500');
  await pointer('pointerdown', 100);
  await pointer('pointermove', 80);
  await pointer('pointerup', 80);
  assert.equal(shared, 356, 'a drag that moved is remembered');
  assert.equal(window.localStorage.getItem(SESSION_RAIL_WIDTH_KEY), '356');
  await act(async () => edge().dispatchEvent(new window.KeyboardEvent('keydown', { key: 'End', bubbles: true })));
  assert.equal(window.localStorage.getItem(SESSION_RAIL_WIDTH_KEY), '560', 'and so is a key');
  await act(async () => view.root.render(null));
  resetSessionRailWidth();
});

test('the Project row reads a pending move and a failed one from the workspace state', () => {
  assert.deepEqual(sessionProjectMove(null), { pending: null, failed: null });
  assert.deepEqual(sessionProjectMove({ pendingProjectMove: { projectPath: 'C:/work/app', requestedAt: 5 } }), {
    pending: { projectPath: 'C:/work/app', requestedAt: 5 },
    failed: null,
  });
  // null: the task workspace; outside a repository the workspace holds only this field.
  assert.deepEqual(sessionProjectMove({ pendingProjectMove: { projectPath: null, requestedAt: 7 } }).pending, {
    projectPath: null,
    requestedAt: 7,
  });
  assert.deepEqual(
    sessionProjectMove({
      branch: 'main',
      projectMoveFailed: { projectPath: 'C:/work/app', message: 'Folder is gone', at: 9 },
    }).failed,
    { projectPath: 'C:/work/app', message: 'Folder is gone', at: 9 }
  );
  assert.deepEqual(sessionProjectMove({ pendingProjectMove: { projectPath: '', requestedAt: 1 } }).pending, null);
  assert.deepEqual(sessionProjectMove({ projectMoveFailed: { projectPath: 'x', message: ' ' } }).failed, null);
});

async function mount(t, element, host = {}, prepare) {
  const { document, root } = installTestDom(t, {
    rootId: 'root',
    expose: ['HTMLElement', 'Node', 'Event', 'CustomEvent', 'MutationObserver'],
  });
  window.mixdogDesktop = { invokeCapability: async () => ({ value: null }), ...host };
  prepare?.(window);
  window.matchMedia ??= () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
  if (!globalThis.getComputedStyle) {
    globalThis.getComputedStyle = window.getComputedStyle.bind(window);
    t.after(() => delete globalThis.getComputedStyle);
  }
  window.requestAnimationFrame ??= globalThis.requestAnimationFrame;
  window.cancelAnimationFrame ??= globalThis.cancelAnimationFrame;
  await act(async () => root.render(element));
  return { document, root };
}

/** Opens every kind the session panel's Agents section shows folded (its default). */
async function openKinds(document) {
  for (const fold of document.querySelectorAll(
    '[data-category="agents"] .composer-island-agent-fold[aria-expanded="false"]'
  )) {
    await act(async () => fold.click());
  }
}

const LEAD = 'lead-rail';
const agent = (id, status, stage = status) => ({
  tag: id,
  sessionId: id,
  ownerSessionId: LEAD,
  parentSessionId: LEAD,
  agent: 'worker',
  status,
  stage,
});
const shell = (key, finished) => ({
  key,
  kind: 'shell',
  label: `npm run ${key}`,
  title: `npm run ${key}`,
  startedAt: Date.now() - 5_000,
  finished,
  taskId: key,
  cwd: '',
});

test('a category is absent when it has nothing, and its body shows only while it is open', async (t) => {
  const { ShellsSection } = await import('./session-rail-jobs.tsx');
  const element = (shells, open) =>
    React.createElement(ShellsSection, { sessionId: LEAD, shells, shellKeys: null, open, onToggle() {} });
  const { document, root } = await mount(t, element([], true));
  assert.equal(document.querySelector('[data-category="shells"]'), null);
  await act(async () => root.render(element([shell('build', true)], false)));
  const section = document.querySelector('[data-category="shells"]');
  assert.ok(section);
  assert.equal(section.querySelector('.session-rail-bd'), null);
  assert.equal(section.querySelector('.session-rail-ft'), null);
  // The head's figures stand at its end: the mark, then how many still run; the chevron right after the name.
  const figures = () => [
    ...document.querySelector('[data-category="shells"] .session-rail-ct > .session-rail-todo-figure').children,
  ];
  const read = () => figures().map((part) => [part.className, part.textContent]);
  assert.equal(
    document.querySelector('[data-category="shells"] .session-rail-ct'),
    null,
    'only an ended shell: neither the mark nor a count'
  );
  assert.equal(document.querySelector('[data-category="shells"] .session-rail-sm').textContent, '');
  assert.ok(
    document.querySelector('[data-category="shells"] .session-rail-tt + .session-rail-cv'),
    'the name, then the chevron'
  );
  await act(async () => root.render(element([shell('build', true)], true)));
  // Ended shells leave on their own: the section has no Clean up, so no foot.
  assert.equal(document.querySelector('[data-category="shells"] .session-rail-ft'), null);
  assert.ok(
    document.querySelector('[data-category="shells"] .session-rail-bd .composer-island-row'),
    "the island's shell row"
  );
  await act(async () => root.render(element([shell('build', true), shell('dev', false), shell('test', false)], true)));
  assert.deepEqual(
    read(),
    [
      ['composer-island-mark-slot', ''],
      ['', '2'],
    ],
    'two running of three: the mark, then the running count'
  );
  assert.equal(figures()[0].querySelector('.composer-island-dot-idle'), null, 'a running shell: the mark pulses');
});

test('Shells and Agents list their rows with no Clean up of their own', async (t) => {
  const { ShellsSection, AgentsSection } = await import('./session-rail-jobs.tsx');
  const shells = (rows) =>
    React.createElement(ShellsSection, { sessionId: LEAD, shells: rows, shellKeys: null, open: true, onToggle() {} });
  const { document, root } = await mount(t, shells([shell('dev', false)]));
  const tidy = () => document.querySelector('.session-rail-sec [data-kind="close-all"], [data-kind="clear-finished"]');
  assert.equal(tidy(), null);
  const sizerTexts = [...document.querySelectorAll('[data-category="shells"] .composer-island-col-sizer > span')].map(
    (node) => node.textContent
  );
  assert.ok(
    sizerTexts.some((text) => /\d+:\d+/.test(text) || /\d+[mh]/.test(text)),
    'sizer covers shell clocks'
  );
  assert.ok(sizerTexts.includes('Failed'), 'sizer covers terminal shell state words');
  await act(async () => root.render(shells([shell('dev', false), shell('test', true)])));
  assert.equal(tidy(), null, 'an ended shell brings no Clean up');

  const lead = {
    tag: `lead:${LEAD}`,
    sessionId: LEAD,
    ownerSessionId: LEAD,
    agent: 'lead',
    status: 'idle',
    stage: 'idle',
  };
  const agents = (pool) =>
    React.createElement(AgentsSection, {
      sessionId: LEAD,
      agents: islandAgentRows([lead, ...pool], LEAD),
      poolRows: [lead, ...pool],
      busy: false,
      shellKeys: null,
      open: true,
      onToggle() {},
    });
  const finished = { ...agent('b', 'completed'), settledAt: Date.now() - 1_000 };
  await act(async () => root.render(agents([agent('a', 'running', 'streaming'), finished])));
  assert.equal(tidy(), null, 'a finished agent brings no Clean up');
  const section = document.querySelector('[data-category="agents"]');
  // The island's list, one row an agent, the finished one among them (its kind opened).
  await openKinds(document);
  assert.deepEqual(
    [...section.querySelectorAll('.composer-island-agents.agent-pool-list .agent-pool-name')].map(
      (name) => name.textContent
    ),
    ['a', 'b']
  );
});

test("the Agents head reads as the island's segment after its name: the mark and how many are in progress, neither while none is; no state words, no total", async (t) => {
  const { AgentsSection } = await import('./session-rail-jobs.tsx');
  const section = (pool) =>
    React.createElement(AgentsSection, {
      sessionId: LEAD,
      agents: islandAgentRows(pool, LEAD),
      poolRows: pool,
      busy: false,
      shellKeys: null,
      open: true,
      onToggle() {},
    });
  const head = () =>
    [...document.querySelectorAll('[data-category="agents"] .session-rail-ct > .session-rail-todo-figure > *')].map(
      (part) => [part.className.baseVal ?? part.className, part.textContent]
    );
  const mark = () =>
    document.querySelector(
      '[data-category="agents"] .session-rail-ct > .session-rail-todo-figure > .composer-island-mark-slot'
    );
  const idle = { ...agent('idle', 'completed'), settledAt: Date.now() - 1_000 };
  const { document, root } = await mount(t, section([idle]));
  assert.deepEqual(head(), [], 'an agent at rest: neither the mark nor a count');
  assert.equal(document.querySelector('[data-category="agents"] .session-rail-ct'), null);
  assert.equal(
    document.querySelector('[data-category="agents"] .session-rail-sm').textContent,
    '',
    'nothing at the end'
  );
  await act(async () => root.render(section([agent('stopped', 'cancelled')])));
  assert.deepEqual(head(), [], 'a cancelled agent');
  await act(async () =>
    root.render(section([idle, agent('stopped', 'cancelled'), agent('queued', 'running', 'resource_wait')]))
  );
  assert.deepEqual(
    head(),
    [
      ['composer-island-mark-slot', ''],
      ['', '1'],
    ],
    'a queued agent waits: the mark, then the one in progress'
  );
  assert.ok(mark().querySelector('.composer-island-dot-idle'), 'only waiting: the mark rests');
  await act(async () =>
    root.render(section([idle, agent('a', 'running', 'streaming'), agent('b', 'running', 'streaming')]))
  );
  assert.deepEqual(head(), [
    ['composer-island-mark-slot', ''],
    ['', '2'],
  ]);
  assert.equal(mark().querySelector('.composer-island-dot-idle'), null, 'an agent at work: the mark pulses');
  // An agent waiting on the user: the attention mark in the mark's place, after the count.
  const asking = { ...agent('ask', 'running', 'tool_running'), awaitingUser: 'approval' };
  await act(async () => root.render(section([idle, agent('a', 'running', 'streaming'), asking])));
  const parts = [
    ...document.querySelectorAll('[data-category="agents"] .session-rail-ct > .session-rail-todo-figure > *'),
  ];
  assert.deepEqual(
    parts.map((part) => [part.classList.contains('composer-island-attention'), part.textContent]),
    [
      [true, ''],
      [false, '2'],
    ],
    'the attention mark, then the count: the agent waiting on the user is in progress'
  );
});

test("the Agents section is the island's list: a fold a kind, a line an agent with its step and state, the model in its tooltip; a row opens its session", async (t) => {
  const { AgentsSection } = await import('./session-rail-jobs.tsx');
  t.mock.timers.enable({ apis: ['Date'], now: 1_800_000_000_000 });
  // The window's interval timers, run by hand.
  const intervals = [];
  const now = Date.now();
  const opened = [];
  const route = (model) => ({ provider: 'anthropic', model, effort: 'medium', fast: null, effortAuto: null });
  const pool = [
    {
      ...agent('fold-rules', 'running', 'streaming'),
      ...route('claude-opus'),
      startedAt: now - 712_000,
      turnStartedAt: now - 712_000,
      todo: { completed: 2, total: 8, current: 'Rewrite the fold rules' },
    },
    { ...agent('no-step', 'running', 'streaming'), ...route('claude-opus'), turnStartedAt: now - 4_565_000 },
    {
      ...agent('tasks', 'running', 'streaming'),
      ...route('claude-opus'),
      turnStartedAt: now - 30_000,
      awaitingTask: 'wait',
    },
    { ...agent('unconfirmed', 'cancel-unconfirmed'), ...route('claude-opus'), turnStartedAt: now - 30_000 },
    { ...agent('queued', 'running', 'resource_wait'), ...route('claude-opus') },
    {
      ...agent('ask', 'running', 'tool_running'),
      ...route('claude-opus'),
      turnStartedAt: now - 30_000,
      awaitingUser: 'approval',
    },
    {
      ...agent('audit', 'completed'),
      ...route('claude-fable'),
      turnStartedAt: now - 1_000_000,
      settledAt: now - 287_000,
    },
    { ...agent('review', 'completed'), agent: 'reviewer', ...route('claude-opus'), settledAt: now - 1_000 },
  ];
  const { document } = await mount(
    t,
    React.createElement(AgentsSection, {
      sessionId: LEAD,
      agents: islandAgentRows(pool, LEAD),
      poolRows: pool,
      busy: false,
      shellKeys: null,
      open: true,
      onToggle() {},
      onOpenSession: (sessionId) => opened.push(sessionId),
    }),
    {},
    (window) => {
      window.setInterval = (run) => intervals.push(run);
      window.clearInterval = () => {};
    }
  );
  const section = document.querySelector('[data-category="agents"]');
  const list = section.querySelector('.session-rail-bd > .composer-island-jobs.composer-island-agents.agent-pool-list');
  assert.equal(list.getAttribute('role'), 'tree');
  assert.equal(section.querySelector('[role="tablist"]'), null, 'no state tabs');
  // The session panel's kinds start folded (the island's start open); the user's own fold wins from then on.
  assert.deepEqual(
    [...list.querySelectorAll('.composer-island-agent-fold')].map((fold) => fold.getAttribute('aria-expanded')),
    ['false', 'false']
  );
  assert.equal(list.querySelectorAll('.agent-pool-row').length, 0, 'no rows under a folded kind');
  await openKinds(document);
  // One fold a kind, in the order its first agent appeared, its agents under it; the state column's holder last.
  const outline = () =>
    [...list.children].map((child) => {
      if (child.matches('.composer-island-agent-group')) {
        return `fold ${child.querySelector('.composer-island-agent-fold-name').textContent}`;
      }
      if (child.matches('.composer-island-agent-item')) {
        return child.querySelector('.agent-pool-name').textContent;
      }
      return 'sizer';
    });
  // A kind on two models is one fold: Worker on Opus and on Fable, then Reviewer.
  assert.deepEqual(outline(), [
    'fold Worker',
    'fold-rules',
    'no-step',
    'tasks',
    'unconfirmed',
    'queued',
    'ask',
    'audit',
    'fold Reviewer',
    'review',
    'sizer',
  ]);
  // A kind's line, as To-do's "Remaining 6": the kind, how many, the chevron; the route its agents share its tooltip.
  const folds = () => [...list.querySelectorAll(':scope > .composer-island-agent-group > .composer-island-agent-fold')];
  const fold = (kind) =>
    folds().find((node) => node.querySelector('.composer-island-agent-fold-name').textContent === kind);
  const parts = (node) =>
    [...node.children].map((part) =>
      part.matches('svg.composer-island-agent-fold-cv')
        ? [
            'svg',
            ['lucide-chevron-down', 'lucide-chevron-right'].filter((name) => part.classList.contains(name)).join(''),
          ]
        : [
            ['composer-island-attention', 'composer-island-mark-slot'].find((name) => part.classList.contains(name)) ??
              part.getAttribute('class').split(' ')[0],
            part.textContent,
          ]
    );
  assert.deepEqual(parts(fold('Worker')), [
    ['composer-island-agent-fold-name', 'Worker'],
    ['svg', 'lucide-chevron-down'],
    // Open, the mark of its agent waiting on the user, in the same place as folded.
    ['composer-island-attention', ''],
    ['composer-island-agent-fold-count', '6'],
  ]);
  assert.equal(fold('Worker').title, '', 'its agents run on two models: no route');
  const review = list.querySelector('[data-agent-tag="review"]');
  // Its one agent finished: nothing in progress, so neither the mark nor a count; the row is still listed.
  assert.deepEqual(parts(fold('Reviewer')), [
    ['composer-island-agent-fold-name', 'Reviewer'],
    ['svg', 'lucide-chevron-down'],
  ]);
  assert.equal(fold('Reviewer').title, review.title.split('\n')[0], "the route is the kind line's tooltip");
  assert.deepEqual(
    folds().map((node) => [
      node.getAttribute('role'),
      node.getAttribute('aria-level'),
      node.getAttribute('aria-expanded'),
    ]),
    Array.from({ length: 2 }, () => ['treeitem', '1', 'true'])
  );
  assert.equal(fold('Worker').getAttribute('aria-label'), 'Worker: 7 agents, 6 not finished');
  // A row, as a to-do row: its ring where a to-do's state circle stands (a step list or none), the dot of a step in
  // hand at its centre while the agent is not finished, the agent's own name, then its step
  // figure and its state (a running clock in the narrow `m:ss` form) in their own columns.
  const rows = [...list.querySelectorAll(':scope > .composer-island-agent-item > [role="treeitem"]')];
  const read = (row) => ({
    name: row.querySelector('.agent-pool-name').textContent,
    ring: Boolean(row.querySelector(':scope > .agent-row-ring > svg')),
    dot: Boolean(row.querySelector(':scope > .agent-row-ring > svg > [data-glyph="active"]')),
    step: row.querySelector(':scope > .agent-activity-status > .agent-row-steps')?.textContent ?? '',
    sep: Boolean(row.querySelector(':scope > .agent-activity-status > .agent-row-meta-sep')),
    time: row.querySelector(':scope > .agent-activity-status > .agent-activity-elapsed').textContent,
    working: row.hasAttribute('data-working'),
  });
  assert.deepEqual(rows.map(read), [
    { name: 'fold-rules', ring: true, dot: true, step: '2/8', sep: true, time: '11:52', working: true },
    { name: 'no-step', ring: true, dot: true, step: '', sep: false, time: '1:16:05', working: true },
    { name: 'tasks', ring: true, dot: true, step: '', sep: false, time: '0:30', working: true },
    { name: 'unconfirmed', ring: true, dot: true, step: '', sep: false, time: 'Cancel unconfirmed', working: false },
    { name: 'queued', ring: true, dot: true, step: '', sep: false, time: 'Queued', working: false },
    { name: 'ask', ring: true, dot: true, step: '', sep: false, time: 'Waiting for approval', working: false },
    { name: 'audit', ring: true, dot: false, step: '', sep: false, time: 'Idle', working: false },
    { name: 'review', ring: true, dot: false, step: '', sep: false, time: 'Idle', working: false },
  ]);
  for (const row of rows) {
    assert.deepEqual(
      [...row.children].filter((part) => !part.hidden).map((part) => part.className),
      ['agent-row-ring', 'schedules-row-copy agent-pool-heading', 'agent-activity-status'],
      'one line: ring, name, and single trailing meta cluster'
    );
  }
  assert.equal(
    rows[0].querySelector('.agent-row-steps').getAttribute('aria-label'),
    'To-do 2 of 8 done: Rewrite the fold rules'
  );
  assert.deepEqual(
    rows.map((row) => [
      row.getAttribute('aria-level'),
      row.getAttribute('aria-posinset'),
      row.getAttribute('aria-setsize'),
    ]),
    [...Array.from({ length: 7 }, (_, index) => ['2', String(index + 1), '7']), ['2', '1', '1']]
  );
  // The model is the row's tooltip and, after its state, its description, with the step in hand and a finished
  // agent's worked time.
  const described = (row) =>
    row
      .getAttribute('aria-describedby')
      .split(' ')
      .map((id) => document.getElementById(id).textContent);
  const [model, step] = rows[0].title.split('\n');
  assert.match(model, /\S/);
  assert.equal(step, 'To-do 2 of 8 done: Rewrite the fold rules');
  assert.deepEqual(described(rows[0]), ['2/8·11:52', rows[0].title]);
  const [auditModel, worked] = rows[6].title.split('\n');
  assert.notEqual(auditModel, model, 'each its own model');
  assert.equal(worked, 'Worked 11m 53s');

  // A fold folds its kind alone, its chevron and aria-expanded following; open or folded it reads as a section head:
  // kind, count, the island's mark while any is not finished (an agent waiting on the user: the attention mark, named
  // in the head when folded), the chevron last, so a toggle moves nothing on the line.
  const lineParts = () => parts(fold('Worker')).map(([kind]) => kind.split(' ')[0]);
  const openParts = lineParts();
  await act(async () => fold('Worker').click());
  assert.deepEqual(lineParts(), openParts, 'the same parts open and folded');
  assert.deepEqual(outline(), ['fold Worker', 'fold Reviewer', 'review', 'sizer']);
  assert.equal(fold('Worker').getAttribute('aria-expanded'), 'false');
  assert.ok(fold('Worker').querySelector('svg.lucide-chevron-right'));
  assert.equal(fold('Worker').getAttribute('aria-label'), 'Worker: 7 agents, 6 not finished, Needs you 1');
  assert.deepEqual(
    parts(fold('Worker')).map(([kind]) => kind.split(' ')[0]),
    ['composer-island-agent-fold-name', 'svg', 'composer-island-attention', 'composer-island-agent-fold-count'],
    'folded: kind, chevron, then the mark and the count at the end'
  );
  const mark = ':scope > :is(.composer-island-mark-slot, .composer-island-attention)';
  assert.equal(fold('Reviewer').querySelector(mark), null, 'all finished, open: no mark');
  await act(async () => fold('Reviewer').click());
  assert.equal(fold('Reviewer').querySelector(mark), null, 'all finished: no mark');
  await act(async () => fold('Reviewer').click());
  await act(async () => fold('Worker').click());
  assert.equal(outline().length, 11);
  const rowsAgain = [...list.querySelectorAll(':scope > .composer-island-agent-item > [role="treeitem"]')];
  rows.splice(0, rows.length, ...rowsAgain);
  // A row is described by its trailing meta cluster first.
  assert.equal(
    document.getElementById(rows[0].getAttribute('aria-describedby').split(' ')[0]).textContent,
    '2/8·11:52'
  );

  // A second's tick moves the working rows' clocks; their model lines do not read the catalog again.
  const storage = Object.getPrototypeOf(window.localStorage);
  const getItem = storage.getItem;
  let catalogReads = 0;
  storage.getItem = function (key) {
    if (String(key).includes('model-catalog')) catalogReads += 1;
    return getItem.call(this, key);
  };
  t.after(() => {
    storage.getItem = getItem;
  });
  await act(async () => {
    t.mock.timers.tick(1_000);
    for (const run of intervals) run();
  });
  storage.getItem = getItem;
  assert.equal(read(rows[2]).time, '0:31', 'the clock ticked');
  assert.equal(read(rows[0]).time, '11:53', 'past a minute, still minutes and seconds');
  assert.equal(catalogReads, 0, 'a tick reads the catalog zero times');
  assert.equal(read(rows[6]).time, 'Idle');

  // Any row opens its agent's session.
  await act(async () => rows[0].click());
  await act(async () => rows[6].click());
  assert.deepEqual(opened, ['fold-rules', 'audit']);
});

test('one kind on several routes is one fold, above a kind started after its first agent; its line shows a route only when its agents share one', async (t) => {
  const { AgentsSection } = await import('./session-rail-jobs.tsx');
  const now = Date.now();
  const run = (id, createdAt, provider, model, kind = 'worker') => ({
    ...agent(id, 'running', 'streaming'),
    agent: kind,
    provider,
    model,
    effort: 'medium',
    createdAt,
  });
  const element = (pool) =>
    React.createElement(AgentsSection, {
      sessionId: LEAD,
      agents: islandAgentRows(pool, LEAD),
      poolRows: pool,
      busy: false,
      shellKeys: null,
      open: true,
      onToggle() {},
    });
  const outline = () =>
    [...document.querySelectorAll('[data-category="agents"] [role="tree"] > *')]
      .map((child) => {
        const fold = child.querySelector('.composer-island-agent-fold');
        if (fold)
          return `${fold.querySelector('.composer-island-agent-fold-name').textContent} ${fold.querySelector('.composer-island-agent-fold-count')?.textContent}`;
        return child.querySelector('.agent-pool-row')?.dataset.agentTag;
      })
      .filter(Boolean);
  const worker = () =>
    [...document.querySelectorAll('.composer-island-agent-fold')].find(
      (fold) => fold.querySelector('.composer-island-agent-fold-name').textContent === 'Worker'
    );
  const opus = run('opus', now - 90_000, 'anthropic', 'claude-opus-4-5');
  const heavy = run('heavy', now - 80_000, 'anthropic', 'claude-opus-4-5', 'heavy-worker');
  const gpt = run('gpt', now - 70_000, 'openai', 'gpt-5.5');
  const unknown = run('unknown', now - 60_000, null, null);
  // Mounted first, so every row is listed under the window's own host, which remembers the routes.
  const { document, root } = await mount(t, null);
  await act(async () => root.render(element([opus, heavy, gpt, unknown])));
  await openKinds(document);
  assert.deepEqual(outline(), ['Worker 3', 'opus', 'gpt', 'unknown', 'Heavy Worker 1', 'heavy']);
  assert.equal(worker().title, '', 'two routes: none on the line');
  // Between turns a row reports no route; its remembered one still counts.
  const betweenTurns = (row) => ({ ...row, provider: null, model: null });
  await act(async () => root.render(element([opus, heavy, betweenTurns(gpt), unknown])));
  assert.equal(worker().title, '', 'the agent between turns is still on its other route');
  const onOpus = { ...gpt, provider: 'anthropic', model: 'claude-opus-4-5' };
  await act(async () => root.render(element([opus, heavy, onOpus, unknown])));
  assert.deepEqual(outline(), ['Worker 3', 'opus', 'gpt', 'unknown', 'Heavy Worker 1', 'heavy']);
  const shared = document.querySelector('[data-category="agents"] [data-agent-tag="opus"]').title.split('\n')[0];
  assert.match(shared, /\S/);
  assert.equal(worker().title, shared, 'one route: the line shows it');
  await act(async () => root.render(element([betweenTurns(opus), heavy, betweenTurns(onOpus), unknown])));
  assert.equal(worker().title, shared, 'all between turns: the route they last shared');
});

test('kinds stand in the order their first agent started: work starting or ending moves no kind', async (t) => {
  const { AgentsSection } = await import('./session-rail-jobs.tsx');
  const now = Date.now();
  const element = (pool) =>
    React.createElement(AgentsSection, {
      sessionId: LEAD,
      agents: islandAgentRows(pool, LEAD),
      poolRows: pool,
      busy: false,
      shellKeys: null,
      open: true,
      onToggle() {},
    });
  const at = (startedAt, status) =>
    status === 'completed'
      ? { status, stage: status, settledAt: now - 1_000 }
      : { status, stage: 'streaming', startedAt };
  const review = (status) => ({
    ...agent('review', status),
    agent: 'reviewer',
    createdAt: now - 60_000,
    ...at(now - 60_000, status),
  });
  const build = (status) => ({ ...agent('build', status), createdAt: now - 30_000, ...at(now - 30_000, status) });
  const folds = () =>
    [...document.querySelectorAll('[data-category="agents"] .composer-island-agent-fold-name')].map(
      (name) => name.textContent
    );
  const { document, root } = await mount(t, element([review('completed'), build('running')]));
  assert.deepEqual(folds(), ['Reviewer', 'Worker'], 'the finished reviewer started first');
  await act(async () => root.render(element([review('running'), build('completed')])));
  assert.deepEqual(folds(), ['Reviewer', 'Worker']);
  // Kinds already listed keep their places, whichever of them works.
  const timeless = (id, kind, working) =>
    working
      ? { ...agent(id, 'running', 'streaming'), agent: kind }
      : { ...agent(id, 'completed'), agent: kind, settledAt: now - 1_000 };
  await act(async () => root.render(element([timeless('w', 'worker', true), timeless('r', 'reviewer', false)])));
  assert.deepEqual(folds(), ['Reviewer', 'Worker']);
  await act(async () => root.render(element([timeless('w', 'worker', false), timeless('r', 'reviewer', true)])));
  assert.deepEqual(folds(), ['Reviewer', 'Worker']);
});

test('restarting agents moves no row and folds no kind: a follow-up, a stop, a close and a new session on the tag', async (t) => {
  const { AgentsSection } = await import('./session-rail-jobs.tsx');
  const now = Date.now();
  const route = { provider: 'anthropic', model: 'claude-opus' };
  const element = (pool) =>
    React.createElement(AgentsSection, {
      sessionId: LEAD,
      agents: islandAgentRows(pool, LEAD),
      poolRows: pool,
      busy: false,
      shellKeys: null,
      open: true,
      onToggle() {},
    });
  const done = (id, createdAt, extra = {}) => ({
    ...agent(id, 'completed'),
    ...route,
    createdAt,
    settledAt: now - 1_000,
    ...extra,
  });
  // Between turns a restarted row reports no route yet.
  const restarted = (row) => ({
    ...row,
    status: 'running',
    stage: 'streaming',
    provider: null,
    model: null,
    settledAt: null,
  });
  const heavy = done('keep-h', now - 90_000, { agent: 'heavy-worker' });
  const first = done('keep-w1', now - 60_000);
  const second = done('keep-w2', now - 30_000);
  const outline = () =>
    [...document.querySelectorAll('[data-category="agents"] [role="tree"] > *')]
      .map((child) => {
        const fold = child.querySelector('.composer-island-agent-fold');
        if (fold)
          return `${fold.querySelector('.composer-island-agent-fold-name').textContent} ${fold.getAttribute('aria-expanded')}`;
        return child.querySelector('.agent-pool-row')?.dataset.agentTag;
      })
      .filter(Boolean);
  const { document, root } = await mount(t, element([heavy, first, second]));
  await openKinds(document);
  const settled = ['Heavy Worker true', 'keep-h', 'Worker true', 'keep-w1', 'keep-w2'];
  assert.deepEqual(outline(), settled);
  await act(async () => root.render(element([heavy, restarted(first), second])));
  assert.deepEqual(outline(), settled, 'a follow-up moves no row and folds no kind');
  await act(async () =>
    root.render(element([heavy, { ...first, status: 'error', stage: 'error' }, restarted(second)]))
  );
  assert.deepEqual(outline(), settled, 'a stop and another follow-up move nothing');
  // The heavy worker closed: its kind leaves; the user folds and opens Worker meanwhile.
  await act(async () => root.render(element([{ ...heavy, released: true }, first, second])));
  const worker = () =>
    [...document.querySelectorAll('.composer-island-agent-fold')].find(
      (fold) => fold.querySelector('.composer-island-agent-fold-name').textContent === 'Worker'
    );
  await act(async () => worker().click());
  await act(async () => worker().click());
  assert.deepEqual(outline(), ['Worker true', 'keep-w1', 'keep-w2']);
  // A new session on the tag, created last and with no route yet, comes back in its place, open as it was left.
  const respawned = restarted({ ...heavy, sessionId: 'keep-h-2', createdAt: now, startedAt: now });
  await act(async () => root.render(element([{ ...heavy, released: true }, first, second, respawned])));
  assert.deepEqual(outline(), settled);
});

test('the list keeps the order its rows and kinds were first listed in: a kind whose first agent leaves and a row whose start time lands late move nothing', async (t) => {
  const { AgentsSection } = await import('./session-rail-jobs.tsx');
  const now = Date.now();
  const element = (pool) =>
    React.createElement(AgentsSection, {
      sessionId: LEAD,
      agents: islandAgentRows(pool, LEAD),
      poolRows: pool,
      busy: false,
      shellKeys: null,
      open: true,
      onToggle() {},
    });
  const run = (id, startedAt, kind = 'worker') => ({
    ...agent(id, 'running', 'streaming'),
    agent: kind,
    createdAt: startedAt,
    startedAt,
    turnStartedAt: startedAt,
  });
  const outline = () =>
    [...document.querySelectorAll('[data-category="agents"] [role="tree"] > *')]
      .map(
        (child) =>
          child.querySelector('.composer-island-agent-fold-name')?.textContent ??
          child.querySelector('.agent-pool-row')?.dataset.agentTag
      )
      .filter(Boolean);
  const w1 = run('order-w1', now - 300_000);
  const r2 = run('order-r2', now - 200_000, 'reviewer');
  const w3 = run('order-w3', now - 100_000);
  // Mounted first, so every row is listed under the window's own host.
  const { document, root } = await mount(t, null);
  await act(async () => root.render(element([w1, r2, w3])));
  await openKinds(document);
  assert.deepEqual(outline(), ['Worker', 'order-w1', 'order-w3', 'Reviewer', 'order-r2']);
  // The first worker finishes and is cleared: the Worker kind keeps its place above the reviewer.
  await act(async () => root.render(element([r2, w3])));
  assert.deepEqual(outline(), ['Worker', 'order-w3', 'Reviewer', 'order-r2'], 'a kind whose first agent left');
  // The Lead sends it a follow-up: it comes back in its own place, and no kind moves.
  await act(async () => root.render(element([r2, w3, w1])));
  assert.deepEqual(outline(), ['Worker', 'order-w1', 'order-w3', 'Reviewer', 'order-r2'], 'its follow-up');
  // A queued agent is listed before the pool knows when it was created; when that lands, it stays where it was
  // first listed, under the rows listed before it.
  const queued = { ...agent('order-q', 'queued'), createdAt: null, startedAt: null };
  await act(async () => root.render(element([r2, w3, w1, queued])));
  const listed = ['Worker', 'order-w1', 'order-w3', 'order-q', 'Reviewer', 'order-r2'];
  assert.deepEqual(outline(), listed, 'listed without a start time');
  await act(async () => root.render(element([r2, w3, w1, run('order-q', now - 400_000)])));
  assert.deepEqual(outline(), listed, 'its start time landed');
});

test("a cleared conversation's list orders from scratch: kinds keep their places while it continues, and a reset gives them up", async (t) => {
  const { useSessionJobs } = await import('./ComposerIsland.tsx');
  const { AgentsSection } = await import('./session-rail-jobs.tsx');
  const { defaultSessionLaneStore } = await import('./session-lane-store.ts');
  const { sectionStoreFor } = await import('./section-store.ts');
  // A bot's home: one fixed id whose conversation a reset clears in place.
  const home = 'sess_home_order-reset';
  let listener = () => {};
  let revision = 1;
  const entry = (value) => ({ section: 'agentPool', key: null, revision: ++revision, value });
  const host = {
    sections: {
      snapshot: async () => ({ status: 'ready', entries: [entry([])] }),
      subscribe: (next) => {
        listener = next;
        return () => {};
      },
    },
  };
  const { document, root } = await mount(t, null, host);
  await sectionStoreFor(window.mixdogDesktop).ready();
  const lane = (snapshot) =>
    act(async () =>
      defaultSessionLaneStore.apply({
        sessionId: home,
        frameSource: 'live',
        snapshot: { sessionId: home, ...snapshot },
      })
    );
  await lane({});
  function Panel() {
    const jobs = useSessionJobs(home);
    return React.createElement(AgentsSection, {
      sessionId: home,
      agents: jobs.agentRows,
      poolRows: jobs.poolRows,
      busy: false,
      open: true,
      onToggle() {},
    });
  }
  await act(async () => root.render(React.createElement(Panel)));
  const now = Date.now();
  const run = (id, startedAt, kind) => ({
    ...agent(id, 'running', 'streaming'),
    ownerSessionId: home,
    parentSessionId: home,
    agent: kind,
    createdAt: startedAt,
    startedAt,
    turnStartedAt: startedAt,
  });
  const push = (rows) =>
    act(async () => listener({ kind: 'sections', changes: [{ section: 'agentPool', key: null, entry: entry(rows) }] }));
  const folds = () =>
    [...document.querySelectorAll('[data-category="agents"] .composer-island-agent-fold-name')].map(
      (name) => name.textContent
    );
  await push([run('reset-r1', now - 300_000, 'reviewer')]);
  assert.deepEqual(folds(), ['Reviewer']);
  // Its work is cleared; a worker starts, then another reviewer: the conversation goes on, so Reviewer keeps its place.
  await push([]);
  await push([run('reset-w1', now - 200_000, 'worker')]);
  await push([run('reset-w1', now - 200_000, 'worker'), run('reset-r2', now - 100_000, 'reviewer')]);
  assert.deepEqual(folds(), ['Reviewer', 'Worker'], 'a kind whose agents all left and came back');
  // The conversation is reset: its history begins again, and so does the list's order.
  await push([]);
  await lane({ transcriptClears: 1 });
  await push([run('reset-w2', now - 50_000, 'worker')]);
  await push([run('reset-w2', now - 50_000, 'worker'), run('reset-r3', now - 10_000, 'reviewer')]);
  assert.deepEqual(folds(), ['Worker', 'Reviewer'], 'the new conversation lists its kinds as they started');
});

test("a kind's line carries the route its agents with a known route share as its tooltip, not on the line; one whose route is not known yet changes nothing", async (t) => {
  const { AgentsSection } = await import('./session-rail-jobs.tsx');
  const route = { provider: 'anthropic', model: 'claude-opus', effort: 'medium', fast: null, effortAuto: null };
  const pool = [
    { ...agent('a', 'running', 'streaming'), ...route },
    { ...agent('b', 'completed'), ...route, settledAt: Date.now() - 1_000 },
    { ...agent('lost', 'running', 'unknown') },
  ];
  const { document } = await mount(
    t,
    React.createElement(AgentsSection, {
      sessionId: LEAD,
      agents: islandAgentRows(pool, LEAD),
      poolRows: pool,
      busy: false,
      shellKeys: null,
      open: true,
      onToggle() {},
    })
  );
  await openKinds(document);
  const known = document.querySelector('[data-category="agents"] [data-agent-tag="a"]').title;
  assert.match(known, /\S/);
  const folds = [...document.querySelectorAll('.composer-island-agent-fold')];
  assert.equal(folds.length, 1, 'one kind');
  assert.equal(folds[0].title, known);
});

test("an agent's ledger total is its row's tooltip and description, a lower bound saying it is one", async (context) => {
  const { AgentsSection } = await import('./session-rail-jobs.tsx');
  const usage = (tokens, unmeasured) => ({
    turns: 2,
    input: tokens,
    output: 0,
    cacheRead: 0,
    cacheWrite: 0,
    tokens,
    unmeasuredTurns: unmeasured,
    costUsd: 0,
    costKnownTurns: 2,
    costUnpricedTurns: 0,
  });
  const answer = {
    ...usage(1_000, 0),
    agents: usage(1_700, 1),
    sessions: { floored: usage(1_500, 1), exact: usage(200, 0) },
  };
  const pool = [
    { ...agent('floored', 'completed'), settledAt: Date.now() - 1_000 },
    { ...agent('exact', 'completed'), settledAt: Date.now() - 1_000 },
  ];
  const element = React.createElement(AgentsSection, {
    sessionId: LEAD,
    agents: islandAgentRows(pool, LEAD),
    poolRows: pool,
    busy: false,
    shellKeys: null,
    open: true,
    onToggle() {},
  });
  const { document } = await mount(context, element, {
    invokeCapability: async (request) => ({ value: request.capability === 'getSessionUsage' ? answer : null }),
  });
  await act(async () => {});
  await openKinds(document);
  const row = (tag) =>
    [...document.querySelectorAll('[data-category="agents"] [role="treeitem"]')].find(
      (node) => node.dataset.agentTag === tag
    );
  const description = (tag) =>
    row(tag)
      .getAttribute('aria-describedby')
      .split(' ')
      .slice(1)
      .map((id) => document.getElementById(id).textContent)
      .join('');
  // Not on the line: the words of the ledger's total are the row's tooltip and description.
  const worded = (tokens) => t('Total {{tokens}} tokens', { tokens, defaultValue: '{{tokens}} tokens' });
  const floored = `${worded('1.5k')}\n${t('Some usage was not reported by its provider or has no known price; this figure is a lower bound.')}`;
  assert.equal(row('floored').querySelector('.composer-island-agent-tokens, .agent-pool-figures'), null);
  assert.equal(row('floored').title, floored);
  assert.equal(description('floored'), floored);
  assert.equal(row('exact').title, worded('200'));
  assert.equal(description('exact'), worded('200'));
  // The Lead's usage is Info's row: the foot holds the agents' own total alone (1.7k, not the Lead's 1k added).
  const foot = document.querySelector('[data-category="agents"] .session-rail-ft');
  assert.deepEqual(
    [...foot.children].map((part) => part.className),
    ['composer-usage-readout composer-island-summary']
  );
  assert.equal(foot.firstElementChild.firstElementChild.textContent.replace(/·$/, ''), worded('1.7k'));
});

test('a lone agent the pool lost contact with is listed as Unknown and counted as not finished', async (t) => {
  const { AgentsSection } = await import('./session-rail-jobs.tsx');
  const pool = [{ ...agent('lost', 'running', 'unknown'), turnStartedAt: Date.now() - 30_000 }];
  const { document } = await mount(
    t,
    React.createElement(AgentsSection, {
      sessionId: LEAD,
      agents: islandAgentRows(pool, LEAD),
      poolRows: pool,
      busy: false,
      shellKeys: null,
      open: true,
      onToggle() {},
    })
  );
  assert.equal(
    document.querySelector('.session-rail-tg .session-rail-ct > .session-rail-todo-figure').textContent,
    '1'
  );
  await openKinds(document);
  const row = document.querySelector('[data-category="agents"] .agent-pool-row');
  assert.equal(row.querySelector('.agent-pool-name').textContent, 'lost');
  assert.equal(row.querySelector('.agent-activity-elapsed').textContent, 'Unknown');
});

test("a catalog that arrives after the section is drawn reaches its rows' model tooltips", async (t) => {
  const { AgentsSection } = await import('./session-rail-jobs.tsx');
  const { writeCachedModelCatalog } = await import('./model-catalog-cache.ts');
  const { publishAutoEffort } = await import('./auto-effort-store.ts');
  publishAutoEffort({ autoEffort: { installed: true, enabled: true } });
  t.after(() => publishAutoEffort({ autoEffort: { installed: true, enabled: false } }));
  const pool = [
    {
      ...agent('audit', 'completed'),
      provider: 'anthropic',
      model: 'claude-opus',
      effort: 'medium',
      fast: null,
      effortAuto: true,
    },
  ];
  const { document } = await mount(
    t,
    React.createElement(AgentsSection, {
      sessionId: LEAD,
      agents: islandAgentRows(pool, LEAD),
      poolRows: pool,
      busy: false,
      shellKeys: null,
      open: true,
      onToggle() {},
    })
  );
  await openKinds(document);
  const line = () => document.querySelector('[data-category="agents"] .agent-pool-row').title;
  assert.doesNotMatch(line(), /Auto/, 'the catalog does not know the model yet');
  await act(async () =>
    writeCachedModelCatalog([{ provider: 'anthropic', model: 'claude-opus', autoEffortCapable: true }])
  );
  assert.match(line(), /Auto/, 'the agents did not change; the catalog did');
});

test("folds are one record per session: a fold made in one place shows in every other at once, no write drops another's, and a fresh mount reads them back", async (t) => {
  const { useSessionRailFolds, SESSION_RAIL_CATEGORIES } = await import('./session-rail-folds.ts');
  // The panel and the island showing one session.
  const folds = {};
  function Probe({ name, sessionId }) {
    folds[name] = useSessionRailFolds(sessionId);
    return null;
  }
  const both = (sessionId, key) =>
    React.createElement(
      React.Fragment,
      { key },
      React.createElement(Probe, { name: 'panel', sessionId }),
      React.createElement(Probe, { name: 'island', sessionId })
    );
  const { root } = await mount(t, both('one'));
  // Agents, Shells, Changes and Git start folded and the rest open, until the user turns one; a to-do fold stands
  // as its list asks until the user sets it.
  const foldedFirst = ['agents', 'shells', 'changes', 'git'];
  for (const category of SESSION_RAIL_CATEGORIES)
    assert.equal(folds.panel.isOpen(category), !foldedFirst.includes(category), category);
  assert.equal(folds.panel.groupOpen('done', false), false);
  assert.equal(folds.panel.groupOpen('done', true), true);
  await act(async () => folds.panel.setGroups({ 'agents:Worker': false }));
  assert.equal(folds.island.groupOpen('agents:Worker', true), false, 'the island shows the panel’s fold');
  await act(async () => folds.island.setGroups({ done: true }));
  await act(async () => folds.panel.toggle('agents'));
  await act(async () => folds.island.toggle('info'));
  for (const name of ['panel', 'island']) {
    assert.equal(folds[name].groupOpen('agents:Worker', true), false, name);
    assert.equal(folds[name].groupOpen('done', false), true, name);
    assert.equal(folds[name].isOpen('agents'), true, `${name}: opened against its default`);
    assert.equal(folds[name].isOpen('info'), false, `${name}: folded against its default`);
  }
  await act(async () => root.render(both('two')));
  assert.equal(folds.panel.isOpen('agents'), false, 'another session starts from the defaults');
  assert.equal(folds.panel.isOpen('info'), true);
  assert.equal(folds.panel.groupOpen('agents:Worker', true), true);
  await act(async () => root.render(both('one', 'again')));
  assert.equal(folds.island.isOpen('agents'), true);
  assert.equal(folds.island.isOpen('info'), false);
  assert.equal(folds.island.groupOpen('agents:Worker', true), false);
  assert.equal(folds.island.groupOpen('done', false), true);
});

test('a stored arrangement keeps the categories it names in its order, drops one the panel no longer has, and completes the rest', async () => {
  const { sessionRailOrder, SESSION_RAIL_CATEGORIES } = await import('./session-rail-folds.ts');
  // Written while the panel had a Worktrees category.
  const order = sessionRailOrder(['changes', 'worktrees', 'info']);
  assert.deepEqual(
    order.filter((id) => id === 'changes' || id === 'info'),
    ['changes', 'info']
  );
  assert.deepEqual([...order].sort(), [...SESSION_RAIL_CATEGORIES].sort(), 'every category once, nothing else');
});

test('a category the stored arrangement does not know takes its default place, right above its default next neighbour, whatever the arrangement', async () => {
  const { sessionRailOrder, SESSION_RAIL_CATEGORIES } = await import('./session-rail-folds.ts');
  const without = (id) => SESSION_RAIL_CATEGORIES.filter((other) => other !== id);
  // Written before Outputs: it stands directly above Changes, in the default order and in a rearranged one.
  assert.deepEqual(sessionRailOrder(without('outputs')), [...SESSION_RAIL_CATEGORIES]);
  const arranged = ['git', 'changes', 'info', 'context', 'goal', 'todo', 'shells', 'agents'];
  assert.deepEqual(sessionRailOrder(arranged), [
    'git',
    'outputs',
    'changes',
    'info',
    'context',
    'goal',
    'todo',
    'shells',
    'agents',
  ]);
  // With none of its default followers in the arrangement, right below the last default one before it.
  assert.deepEqual(sessionRailOrder(['shells', 'info']), [
    'context',
    'goal',
    'todo',
    'agents',
    'shells',
    'outputs',
    'changes',
    'git',
    'info',
  ]);
});

test("a draft's folds are kept under the drafts' own key, never under the empty session id", async (t) => {
  const { useSessionRailFolds, SESSION_RAIL_DRAFT_FOLDS, SESSION_RAIL_FOLDS_KEY } = await import(
    './session-rail-folds.ts'
  );
  let folds;
  function Probe({ sessionId }) {
    folds = useSessionRailFolds(sessionId);
    return null;
  }
  const stored = () => JSON.parse(window.localStorage.getItem(SESSION_RAIL_FOLDS_KEY) || '{}');
  const { root } = await mount(t, React.createElement(Probe, { sessionId: SESSION_RAIL_DRAFT_FOLDS }));
  window.localStorage.removeItem(SESSION_RAIL_FOLDS_KEY);
  await act(async () => folds.toggle('info'));
  assert.deepEqual(stored()[SESSION_RAIL_DRAFT_FOLDS]?.closed, ['info']);
  assert.equal(stored()[''], undefined);
  // Every draft reads the same folds back; a session does not.
  await act(async () =>
    root.render(React.createElement(Probe, { key: 'next draft', sessionId: SESSION_RAIL_DRAFT_FOLDS }))
  );
  assert.equal(folds.isOpen('info'), false);
  await act(async () => root.render(React.createElement(Probe, { sessionId: 'session-after' })));
  assert.equal(folds.isOpen('info'), true);
  // Info opened again: the drafts' folds are kept, so the panels drawn after this test start open.
  await act(async () => root.render(React.createElement(Probe, { sessionId: SESSION_RAIL_DRAFT_FOLDS })));
  await act(async () => folds.toggle('info'));
});

test('To-do lists five remaining steps and every working one, folding the rest and the done ones', async (t) => {
  const step = (content, status = 'pending') => ({ content, status });
  const todo = {
    phases: [
      {
        name: 'Fix',
        tasks: [
          step('shipped', 'completed'),
          ...['a', 'b', 'c', 'd', 'e', 'f'].map((name) => step(name)),
          step('working', 'in_progress'),
          step('dropped', 'abandoned'),
        ],
      },
    ],
    completed: 1,
    abandoned: 1,
    total: 9,
  };
  const { document } = await goalSection(t, goalSnapshot(goalOf('active'), todo));
  const rows = (group) =>
    [...document.querySelectorAll(`[data-category="todo"] [data-group="${group}"] .session-rail-row`)].map(
      (row) => row.textContent
    );
  const fold = (key) => document.querySelector(`[data-category="todo"] [data-fold="${key}"]`);
  assert.equal(document.querySelector('[data-group="remaining"] > .session-rail-gl').textContent, 'Remaining 7');
  assert.deepEqual(rows('remaining'), ['a', 'b', 'c', 'd', 'working']);
  assert.equal(fold('rest').textContent, 'Rest 2');
  assert.equal(fold('done').textContent, 'Done 1 · 1 dropped');
  assert.deepEqual(rows('done'), [], 'the done steps stay folded while steps remain');
  await act(async () => fold('rest').click());
  assert.deepEqual(rows('remaining'), ['a', 'b', 'c', 'd', 'working', 'e', 'f']);
  await act(async () => fold('done').click());
  assert.deepEqual(rows('done'), ['shipped', 'dropped']);
});

test('a model picker request while the panel is shown is answered by its Model row, Info unfolding for it', async (t) => {
  const { useFoldedModelPickerRequest } = await import('./session-rail-folds.ts');
  const opened = [];
  // Stands in for the Model row: it listens only while mounted (Info open), as RouteEditor does.
  function ModelRow() {
    React.useEffect(() => {
      const onRequest = (event) => {
        if (event.defaultPrevented) return;
        event.preventDefault();
        opened.push('model row');
      };
      window.addEventListener(OPEN_MODEL_PICKER_EVENT, onRequest);
      return () => window.removeEventListener(OPEN_MODEL_PICKER_EVENT, onRequest);
    }, []);
    return null;
  }
  function Panel({ answers }) {
    const [infoOpen, setInfoOpen] = React.useState(false);
    useFoldedModelPickerRequest(answers, infoOpen, () => setInfoOpen(true));
    return infoOpen ? React.createElement(ModelRow) : null;
  }
  const { root } = await mount(t, React.createElement(Panel, { answers: false }));
  let answered;
  await act(async () => {
    answered = requestOpenModelPicker();
  });
  assert.equal(answered, false, 'a room or a conversation not shown: the composer pill answers, not the panel');
  await act(async () => root.render(React.createElement(Panel, { answers: true })));
  await act(async () => {
    answered = requestOpenModelPicker();
  });
  assert.equal(answered, true);
  assert.deepEqual(opened, ['model row']);
  await act(async () => {
    answered = requestOpenModelPicker();
  });
  assert.deepEqual(opened, ['model row', 'model row'], 'with Info open the row answers at once');
});

test('the island is not drawn while the panel is shown, the composer is', async (t) => {
  const { ComposerDock } = await import('./ComposerDock.tsx');
  const element = (panel) =>
    React.createElement(
      ComposerDock,
      {
        sessionId: 'dock',
        goalSubmissionId: '',
        goalIsland: React.createElement('span', { className: 'probe-goal' }, 'goal'),
        showProjectSelector: false,
        reviewItems: [],
        reviewActive: true,
        reviewBusy: false,
        reviewSessionId: 'dock',
        reviewCwd: 'C:/work/app',
        hiddenInPanel: panel ? [] : null,
      },
      React.createElement('form', { className: 'composer' })
    );
  const { document, root } = await mount(t, element(false));
  assert.ok(document.querySelector('.probe-goal'), 'no panel: the island carries the goal');
  await act(async () => root.render(element(true)));
  assert.equal(document.querySelector('.probe-goal'), null, 'panel shown: no island');
  assert.ok(document.querySelector('form.composer'));
  assert.equal(
    document.querySelector('.composer-island-slot')?.getAttribute('data-presence'),
    'closed',
    'the island carries nothing and takes no room'
  );

  // Under the panel the island still holds what the panel has no place for.
  const withIsland = (extra) =>
    React.cloneElement(element(true), extra, React.createElement('form', { className: 'composer' }));
  let cancelled = 0;
  await act(async () =>
    root.render(
      withIsland({ quotaResume: { model: 'Model', resetAt: Date.now() + 60_000, onCancel: () => cancelled++ } })
    )
  );
  assert.ok(document.querySelector('.composer-island'), 'a waiting quota resume keeps its cancel');
  assert.equal(document.querySelector('.probe-goal'), null);
  await act(async () => root.render(element(true)));
  await act(async () =>
    root.render(withIsland({ islandFlash: { key: 'approval:1', text: 'Approved on another device' } }))
  );
  assert.ok(
    document.querySelector('.composer-island'),
    "an approval's result notice has its island from the first frame"
  );
  assert.equal(document.querySelector('.probe-goal'), null);
});

test('a docked card keeps what was typed into it while the session panel takes the island’s place and gives it back', async (t) => {
  const { ComposerDock } = await import('./ComposerDock.tsx');
  let mounts = 0;
  const typing = {};
  function Card() {
    const [code, setCode] = React.useState('');
    typing.type = setCode;
    React.useEffect(() => {
      mounts += 1;
    }, []);
    return React.createElement(
      'div',
      { className: 'approval-prompt' },
      React.createElement('input', { className: 'probe-code', value: code, readOnly: true })
    );
  }
  const element = (panel) =>
    React.createElement(
      ComposerDock,
      {
        sessionId: 'dock',
        goalSubmissionId: '',
        showProjectSelector: false,
        reviewItems: [],
        reviewActive: true,
        reviewBusy: false,
        reviewSessionId: 'dock',
        reviewCwd: 'C:/work/app',
        approval: React.createElement(Card),
        hiddenInPanel: panel ? [] : null,
      },
      React.createElement('form', { className: 'composer' })
    );
  const { document, root } = await mount(t, element(false));
  await act(async () => typing.type('483920'));
  for (const hidden of [true, false, true]) {
    await act(async () => root.render(element(hidden)));
    assert.equal(document.querySelector('.probe-code')?.value, '483920', `panel shown: ${hidden}`);
  }
  assert.equal(mounts, 1, 'the card was never mounted again');
});

const goalSnapshot = (goal, todo) => ({ sessionId: LEAD, goal, ...(todo ? { todo } : {}) });
const goalOf = (status) => ({
  id: `goal-${status}`,
  status,
  title: 'Find the leak',
  objective: 'Find the relay memory leak',
  createdAt: Date.now() - 60_000,
  lastStartedAt: Date.now() - 60_000,
  timeUsedMs: 60_000,
});

async function goalSection(t, snapshot, { goalOpen = true, todoOpen = true } = {}) {
  const { useSessionGoal } = await import('./SessionGoalIsland.tsx');
  const { GoalSection, TodoSection } = await import('./session-rail-goal.tsx');
  const { useSessionRailFolds } = await import('./session-rail-folds.ts');
  function Goal({ snapshot: shown }) {
    const model = useSessionGoal(shown);
    const folds = useSessionRailFolds(LEAD);
    return React.createElement(
      React.Fragment,
      null,
      React.createElement(GoalSection, { model, open: goalOpen, onToggle() {} }),
      React.createElement(TodoSection, { model, folds, open: todoOpen, onToggle() {} })
    );
  }
  const mounted = await mount(t, React.createElement(Goal, { snapshot }));
  return {
    ...mounted,
    render: (next) => act(async () => mounted.root.render(React.createElement(Goal, { snapshot: next }))),
  };
}

test('a paused or blocked goal can be dismissed, as on the island; an active one cannot', async (t) => {
  const { document, render } = await goalSection(t, goalSnapshot(goalOf('active')));
  const dismiss = () => document.querySelector('[data-category="goal"] [aria-label="Dismiss goal"]');
  assert.equal(dismiss(), null);
  // The goal line starts with its state, no ring before it.
  const line = document.querySelector('[data-category="goal"] .session-rail-goal-line');
  assert.ok(line.firstElementChild.matches('.session-rail-goal-state'), line.innerHTML);
  assert.equal(line.querySelector('.session-goal-state'), null);
  await render(goalSnapshot(goalOf('paused')));
  assert.ok(dismiss(), 'paused');
  await render(goalSnapshot({ ...goalOf('blocked'), blocker: 'Waiting for the soak machine' }));
  assert.ok(dismiss(), 'blocked');
});

test("a goal title that is only its objective cut short reads the objective, cut at the row's end, and unfolds to the whole of it; another title keeps its own row and the objective under it", async (t) => {
  const objective = 'Find the relay memory leak under a long relay connection, then bisect it';
  const { document, render } = await goalSection(
    t,
    goalSnapshot({ ...goalOf('active'), title: 'Find the relay memory…', objective })
  );
  const row = () => document.querySelector('[data-category="goal"] .session-rail-goal-title');
  const repeated = () => document.querySelector('[data-category="goal"] .session-rail-goal-text.session-rail-muted');
  // The goal's own mark (14px) leads its text; the progress ring stays out of the section.
  const mark = (node) => {
    const first = node.firstElementChild;
    return first.tagName.toLowerCase() === 'svg' && first.classList.contains('session-rail-ic')
      ? first.getAttribute('width')
      : null;
  };
  assert.equal(mark(row()), '14');
  assert.equal(document.querySelector('[data-category="goal"] .session-goal-state'), null, 'no progress ring');
  assert.equal(row().getAttribute('aria-expanded'), 'false');
  assert.equal(
    row().querySelector(':scope > .session-rail-cut').textContent,
    objective,
    'the objective, cut by the row'
  );
  assert.equal(row().dataset.whole, undefined);
  await act(async () => row().click());
  assert.equal(row().getAttribute('aria-expanded'), 'true');
  assert.equal(row().dataset.whole, 'true');
  assert.equal(mark(row()), '14');
  assert.equal(row().querySelector(':scope > .session-rail-cut'), null, 'unfolded, nothing cut');
  assert.equal(row().querySelector(':scope > span').textContent, objective);
  assert.equal(repeated(), null, 'no second paragraph repeating it');

  // A title that says something else: the title on the row, the objective under it once unfolded.
  await render(goalSnapshot({ ...goalOf('paused') }));
  assert.equal(row().querySelector(':scope > .session-rail-cut').textContent, 'Find the leak');
  await act(async () => row().click());
  assert.equal(row().dataset.whole, undefined);
  assert.equal(row().querySelector(':scope > .session-rail-cut').textContent, 'Find the leak');
  assert.equal(repeated()?.textContent, 'Find the relay memory leak');

  // With no title of its own the goal is plain text, led by the same mark.
  await render(goalSnapshot({ ...goalOf('active'), title: '' }));
  assert.equal(row(), null);
  const plain = document.querySelector('[data-category="goal"] p.session-rail-goal-text.session-rail-goal-marked');
  assert.equal(mark(plain), '14');
  assert.deepEqual(
    [...plain.children].map((part) => part.tagName.toLowerCase()),
    ['svg', 'span']
  );
  assert.equal(plain.lastElementChild.textContent, 'Find the relay memory leak');
});

test("the goal's stop confirmation takes focus, and Cancel hands it back to Stop", async (t) => {
  const { document } = await goalSection(t, goalSnapshot(goalOf('active')));
  const stop = () => document.querySelector('[data-category="goal"] [aria-label="Stop goal"]');
  stop().focus();
  await act(async () => stop().click());
  const cancel = document.querySelector('.session-rail-goal-confirm button');
  assert.equal(document.activeElement, cancel);
  await act(async () => cancel.click());
  assert.equal(document.activeElement, stop());
});

test("a category's head is its name, the fold's chevron right after it, then its figures; no action or menu in it; a fold inside keeps its chevron after its name", async (t) => {
  const todo = {
    phases: [
      {
        name: 'Fix',
        tasks: [
          { content: 'one', status: 'pending' },
          { content: 'two', status: 'completed' },
        ],
      },
    ],
    completed: 1,
    abandoned: 0,
    total: 2,
  };
  // The Goal folded, so its head shows the state it is in.
  const { document } = await goalSection(t, goalSnapshot(goalOf('paused'), todo), { goalOpen: false });
  // The category's own head and each fold inside it.
  const [head, ...folds] = document.querySelectorAll('[data-category="todo"] :is(.session-rail-tg, .session-rail-gh)');
  // A child's class and text; an icon by the classes that say which it is.
  const marks = ['session-rail-cv', 'lucide-chevron-down', 'lucide-chevron-right'];
  const parts = (node) =>
    [...node.children].map((part) =>
      part.tagName.toLowerCase() === 'svg'
        ? ['svg', marks.filter((name) => part.classList.contains(name)).join(' ')]
        : [part.className, part.textContent]
    );
  // The category's head, one control: the name, the fold's chevron (12px), what it holds, then the count.
  assert.deepEqual(parts(head), [
    ['session-rail-tt', 'To-do'],
    ['svg', 'session-rail-cv lucide-chevron-down'],
    ['session-rail-sm', ''],
    ['session-rail-ct', '1/2'],
  ]);
  const chevron = head.querySelector(':scope > .session-rail-cv');
  assert.equal(chevron.getAttribute('width'), '12');
  assert.equal(chevron.getAttribute('aria-hidden'), 'true');
  assert.equal(head.getAttribute('aria-expanded'), 'true');
  // The list has work left, even with its Goal paused.
  const figure = head.querySelector(':scope > .session-rail-ct > .session-rail-todo-figure');
  assert.ok(figure.querySelector(':scope > .session-goal-state svg'), "the island's ring");
  assert.equal(figure.textContent, '1/2');
  const goalState = document.querySelector('[data-category="goal"] .session-rail-goal-state');
  assert.equal(goalState.dataset.state, 'paused');
  assert.equal(figure.dataset.state, 'active');
  // The head holds its fold control alone: no Clean up, no "…" menu.
  for (const hd of document.querySelectorAll('.session-rail-hd')) {
    assert.deepEqual(
      [...hd.children].map((part) => part.className),
      ['session-rail-tg']
    );
  }
  assert.equal(document.querySelector('[aria-haspopup="menu"]'), null, 'no menu anywhere');
  // The Goal's state has no ring before it, in its folded head or (open) on the goal line.
  const goalHead = document.querySelector('[data-category="goal"] .session-rail-tg');
  assert.deepEqual(
    parts(goalHead).map(([name, text]) => (name === 'svg' ? text : name)),
    ['session-rail-tt', 'session-rail-cv lucide-chevron-right', 'session-rail-sm'],
    'folded: the chevron points right'
  );
  assert.equal(goalHead.querySelector('.session-rail-sm').firstElementChild, goalState);
  assert.equal(
    goalHead.querySelector('.session-rail-sm svg, .session-rail-sm .session-goal-state'),
    null,
    'no ring in the head'
  );
  assert.ok(folds.length > 0);
  for (const fold of folds) {
    const kids = [...fold.children];
    assert.ok(kids[1].classList.contains('session-rail-cv'), `chevron right after the name in "${fold.textContent}"`);
    const count = fold.querySelector(':scope > .session-rail-ct');
    if (count) assert.equal(kids.at(-1), count, `the count last in "${fold.textContent}"`);
  }
});

test("the To-do head, folded or open, ends in its figure alone: never the working step's name", async (t) => {
  const todo = {
    phases: [
      {
        name: 'Fix',
        tasks: [
          { content: 'Bisect the relay leak', status: 'in_progress' },
          { content: 'two', status: 'completed' },
        ],
      },
    ],
    completed: 1,
    abandoned: 0,
    total: 2,
  };
  // Folded (the open head is the head-order test's): the same head as open.
  const { document } = await goalSection(t, goalSnapshot(goalOf('active'), todo), { todoOpen: false });
  const head = document.querySelector('[data-category="todo"] .session-rail-tg');
  assert.equal(head.getAttribute('aria-expanded'), 'false');
  assert.equal(head.querySelector('.session-rail-sm').textContent, '', 'no summary');
  assert.doesNotMatch(head.textContent, /Bisect/, 'not the working step');
  assert.ok(head.lastElementChild.matches('.session-rail-ct'), 'the count last');
  assert.deepEqual(
    [...head.lastElementChild.children].map((part) => part.className),
    ['session-rail-todo-figure'],
    'the figure alone'
  );
});

test("pressing a category's head folds and unfolds it, its chevron and aria-expanded following", async (t) => {
  const { RailSection } = await import('./session-rail-parts.tsx');
  function Section() {
    const [open, setOpen] = React.useState(true);
    return React.createElement(
      RailSection,
      { category: 'changes', title: 'Changes', count: 3, open, onToggle: () => setOpen((value) => !value) },
      React.createElement('p', null, 'body')
    );
  }
  const { document } = await mount(t, React.createElement(Section));
  const head = () => document.querySelector('.session-rail-tg');
  const state = () => {
    const chevron = head().querySelector(':scope > svg.session-rail-cv');
    return [
      head().getAttribute('aria-expanded'),
      ['lucide-chevron-down', 'lucide-chevron-right'].find((name) => chevron.classList.contains(name)),
      Boolean(document.querySelector('.session-rail-bd')),
    ];
  };
  assert.deepEqual(state(), ['true', 'lucide-chevron-down', true]);
  await act(async () => head().click());
  assert.deepEqual(state(), ['false', 'lucide-chevron-right', false], 'folded');
  await act(async () => head().click());
  assert.deepEqual(state(), ['true', 'lucide-chevron-down', true], 'open again');
});

test("Info's usage row opens usage; a bot's home thread or a room reads its routines, and a room shows no model", async (t) => {
  const { InfoSection } = await import('./session-rail-info.tsx');
  const opened = [];
  const noop = () => {};
  const { defaultSessionLaneStore } = await import('./session-lane-store.ts');
  t.after(() => defaultSessionLaneStore.clear());
  const usageOf = (sessionId) =>
    defaultSessionLaneStore.apply({
      sessionId,
      frameSource: 'live',
      snapshot: { sessionId, stats: { usageReadout: { input: 1200, output: 300 }, costUsd: 0 } },
    });
  const element = (sessionId) =>
    React.createElement(InfoSection, {
      open: true,
      onToggle: noop,
      sessionId,
      workspace: null,
      projectPath: '',
      projectLabel: '',
      projects: [],
      locked: false,
      agentMode: false,
      answersModelPickerRequests: false,
      model: {
        provider: 'anthropic',
        model: 'model',
        effort: '',
        fast: false,
        fastCapable: false,
        sessionId,
        modelDisabled: false,
        tuningDisabled: false,
        invokeResult: async (action) => action(),
        applySnapshot: noop,
        onOpenSettings: noop,
      },
      sessionChoices: [],
      onFlash: noop,
      onOpenCommandSurface: (surface) => opened.push(surface),
    });
  const ledger = async ({ capability }) => ({
    value:
      capability === 'getSessionUsage' ? { turns: 1, costUsd: 1.25, costUnpricedTurns: 0, unmeasuredTurns: 0 } : null,
  });
  const { document, root } = await mount(t, element(LEAD), { invokeCapability: ledger });
  assertUsageIconOnly(document);
  await act(async () => {
    usageOf(LEAD);
    await new Promise((resolve) => setTimeout(resolve, 40));
  });
  // A session that cannot be moved shows its project on a plain row.
  const project = document.querySelector('[data-category="info"] .session-rail-row[title="Project"]');
  assert.equal(project.tagName, 'DIV');
  assert.equal(project.textContent, 'ProjectNo project');
  assert.equal(
    document.querySelector('[data-category="info"] [role="combobox"], [data-category="info"] .session-rail-select'),
    null
  );
  const usage = document.querySelector('[data-category="info"] .session-rail-usage');
  assert.equal(usage.tagName, 'BUTTON', 'reachable by Tab');
  assert.match(usage.textContent, /\$1\.25/, 'the cost the footer shows');
  await act(async () => usage.click());
  assert.deepEqual(opened, ['stats']);
  assert.ok(document.querySelector('[data-category="info"] .session-rail-model'));

  await act(async () => root.render(element('sess_home_helper')));
  assert.notEqual(document.querySelector('[data-category="info"] .session-rail-usage').tagName, 'BUTTON');
  assert.ok(document.querySelector('[data-category="info"] .session-rail-model'), "a bot's thread keeps its model");

  await act(async () => root.render(element('sess_room_abcdef12')));
  assert.equal(
    document.querySelector('[data-category="info"] .session-rail-model'),
    null,
    'each room member runs its own'
  );
});

const optionNamed = (document, label) =>
  [...document.querySelectorAll('.mx-menu [role="option"]')].find((option) => option.textContent.trim() === label);

test("a session's Project row is the composer's project select: a pick moves the session; a pending move stands in it with Cancel beside it, a failed one under it", async (t) => {
  const { InfoSection } = await import('./session-rail-info.tsx');
  const calls = [];
  const moving = Promise.withResolvers();
  const noop = () => {};
  const element = (workspace) =>
    React.createElement(InfoSection, {
      open: true,
      onToggle: noop,
      sessionId: LEAD,
      workspace,
      projectPath: 'C:/work/app',
      projectLabel: 'app',
      projects: RAIL_PROJECTS,
      locked: false,
      agentMode: true,
      answersModelPickerRequests: false,
      model: {
        provider: 'anthropic',
        model: 'model',
        effort: '',
        fast: false,
        fastCapable: false,
        sessionId: LEAD,
        modelDisabled: false,
        tuningDisabled: false,
        invokeResult: async (action) => action(),
        applySnapshot: noop,
        onOpenSettings: noop,
      },
      sessionChoices: [],
      onFlash: noop,
      onOpenCommandSurface: noop,
      onMoveSessionToProject: async (sessionId, path) => {
        calls.push(['move', sessionId, path]);
        if (path === 'C:/work/other') await moving.promise;
      },
      onAddProject: (onAdded) => {
        calls.push(['add']);
        onAdded?.('C:/work/new');
      },
    });
  const { document, root } = await mount(t, element(null), {}, (window) => {
    window.HTMLElement.prototype.scrollIntoView ??= noop;
  });
  const trigger = () =>
    document.querySelector(
      '[data-category="info"] .session-rail-project > .session-rail-select button.mx-select-trigger'
    );
  assert.equal(trigger().getAttribute('role'), 'combobox');
  assert.equal(trigger().getAttribute('aria-label'), 'Project');
  assert.ok(trigger().querySelector('.mx-select-leading > svg'), 'the folder mark');
  assert.equal(trigger().querySelector('.mx-select-value').textContent, 'app');
  const pick = async (label) => {
    await act(async () => trigger().click());
    await act(async () => optionNamed(document, label).click());
  };
  // The listbox opens in the body: no project, the projects (the current one chosen), then New project… set apart.
  await act(async () => trigger().click());
  const listbox = document.querySelector('.mx-menu[role="listbox"]');
  assert.equal(listbox.parentElement, document.body);
  const options = [...listbox.querySelectorAll('[role="option"]')];
  assert.deepEqual(
    options.map((option) => [option.textContent.trim(), option.getAttribute('aria-selected')]),
    [
      ['No project', 'false'],
      ['app', 'true'],
      ['other', 'false'],
      ['New project…', 'false'],
    ]
  );
  assert.equal(options.at(-1).previousElementSibling?.getAttribute('role'), 'separator');
  assert.equal(document.querySelector('[role="menu"]'), null, 'no move menu');
  await act(async () => optionNamed(document, 'other').click());
  await act(async () => root.render(element({ pendingProjectMove: { projectPath: 'C:/work/other', requestedAt: 1 } })));
  assert.equal(trigger().querySelector('[data-pending]'), null, 'an immediate move is not queued for another turn');
  assert.equal(document.querySelector('[aria-label="Cancel move"]'), null);
  await act(async () => moving.resolve());
  assert.ok(trigger().querySelector('[data-pending]'), 'a move still queued after the call is visible');
  await act(async () => root.render(element(null)));
  await pick('No project');
  await pick('New project…');
  assert.deepEqual(calls.splice(0), [
    ['move', LEAD, 'C:/work/other'],
    ['move', LEAD, ''],
    ['add'],
    ['move', LEAD, 'C:/work/new'],
  ]);

  // A move kept for the end of the turn: its note in the select, Cancel beside it moving the session back.
  await act(async () => root.render(element({ pendingProjectMove: { projectPath: 'C:/work/other', requestedAt: 1 } })));
  assert.equal(
    trigger().querySelector('.mx-select-value + [data-pending]').textContent,
    'Moving to other after this turn'
  );
  const cancel = document.querySelector(
    '.session-rail-project > .session-rail-select + button[aria-label="Cancel move"]'
  );
  await act(async () => cancel.click());
  assert.deepEqual(calls.splice(0), [['move', LEAD, 'C:/work/app']]);
  // One the core could not carry out says why under the row.
  await act(async () =>
    root.render(element({ projectMoveFailed: { projectPath: 'C:/work/other', message: 'Folder is gone', at: 9 } }))
  );
  assert.equal(trigger().querySelector('[data-pending]'), null);
  const note = document.querySelector('.session-rail-project + .session-rail-note[data-tone="warning"]');
  assert.equal(note.textContent, 'Folder is gone');
});

test("Context is a category of its own: the share, a bar and the two actions; absent until the window's size is known", async (t) => {
  const { ContextSection } = await import('./session-rail-info.tsx');
  const opened = [];
  const element = (snapshot) =>
    React.createElement(ContextSection, {
      open: true,
      onToggle() {},
      snapshot,
      onViewDetails: () => opened.push('context'),
    });
  const asked = [];
  const tokens = (count) => ({ tokens: count });
  const { document, root } = await mount(t, element({ sessionId: LEAD }), {
    invokeCapability: async (request) => {
      asked.push(request);
      return {
        value: {
          messages: { semantic: { system: tokens(20000), chat: tokens(50000) } },
          request: { toolSchemaBreakdown: { code: tokens(10000) } },
        },
      };
    },
  });
  assert.equal(document.querySelector('[data-category="context"]'), null);
  assert.deepEqual(asked, [], 'nothing is read before the session has a reading');
  const reading = { currentContextTokens: 80000, currentContextSource: 'last_api_request' };
  await act(async () => root.render(element({ sessionId: LEAD, contextTokens: 200000, stats: reading })));
  const section = document.querySelector('[data-category="context"]');
  // Non-zero kinds ranked descending by tokens; zero-token kinds and free space are omitted from the list.
  assert.deepEqual(asked, [{ capability: 'contextStatus', sessionId: LEAD, args: [{ inspect: true }] }]);
  assert.deepEqual(
    [...section.querySelectorAll('[role="meter"] b')].map((part) => part.dataset.contextKey),
    ['messages', 'system', 'tools']
  );
  assert.deepEqual(
    [...section.querySelectorAll('.session-rail-part')].map((row) => [
      row.dataset.contextKey,
      row.querySelector('.session-rail-share').textContent,
    ]),
    [
      ['messages', '25.0%'],
      ['system', '10.0%'],
      ['tools', '5.0%'],
    ]
  );
  assert.equal(section.querySelectorAll('.session-rail-part[data-zero]').length, 0);
  assert.equal(section.querySelector('.session-rail-part[data-context-key="free"]'), null);
  assert.equal(section.querySelector('.session-rail-sm').textContent, '80k / 200k · 40.0%');
  // 40% is not toned: the percent stands in the text ink.
  assert.equal(section.querySelector('.session-rail-sm .session-rail-context-percent').dataset.tone, undefined);
  assert.equal(section.querySelector('[role="meter"]').getAttribute('aria-valuenow'), '40');
  const buttons = [...section.querySelectorAll('.session-rail-ft button')];
  assert.equal(buttons.length, 2, 'Compact and the details');
  await act(async () => buttons[1].click());
  assert.deepEqual(opened, ['context']);
});

test("Context's kinds divide the head's reading in their estimated proportions, whether the estimates fall short of it or overrun it", async (t) => {
  const { ContextSection } = await import('./session-rail-info.tsx');
  const element = (used) =>
    React.createElement(ContextSection, {
      open: true,
      onToggle() {},
      snapshot: {
        sessionId: LEAD,
        contextTokens: 500000,
        stats: { currentContextTokens: used, currentContextSource: 'last_api_request' },
      },
      onViewDetails() {},
    });
  // The kinds are estimated at 240k together.
  const { document, root } = await mount(t, element(480000), {
    invokeCapability: async () => ({
      value: {
        messages: { semantic: { system: { tokens: 10000 }, chat: { tokens: 220000 } } },
        request: { toolSchemaBreakdown: { code: { tokens: 10000 } } },
      },
    }),
  });
  const section = () => document.querySelector('[data-category="context"]');
  const rows = () =>
    [...section().querySelectorAll('.session-rail-part')].map((row) => [
      row.dataset.contextKey,
      row.querySelector('.session-rail-num').textContent,
      row.querySelector('.session-rail-share').textContent,
    ]);
  const filled = () => Number.parseFloat(section().querySelector('.session-rail-meter-held').style.width);
  assert.equal(section().querySelector('.session-rail-sm').textContent, '480k / 500k · 96.0%');
  // A reading twice the estimates: non-zero kinds scale proportionally, sorted descending, without zero or free rows.
  assert.deepEqual(rows(), [
    ['messages', '440k', '88.0%'],
    ['system', '20k', '4.0%'],
    ['tools', '20k', '4.0%'],
  ]);
  assert.deepEqual(
    [...section().querySelectorAll('[role="meter"] b')].map((part) => part.dataset.contextKey),
    ['messages', 'system', 'tools']
  );
  assert.ok(Math.abs(filled() - 96) < 0.01, `the bar is filled to the reading: ${filled()}`);
  // A reading half the estimates: the same proportions of the smaller figure, sorted descending.
  await act(async () => root.render(element(120000)));
  assert.deepEqual(rows(), [
    ['messages', '110k', '22.0%'],
    ['system', '5.0k', '1.0%'],
    ['tools', '5.0k', '1.0%'],
  ]);
  assert.ok(Math.abs(filled() - 24) < 0.01, `the bar is filled to the reading: ${filled()}`);
});

test('Context marks the estimated kinds of a reading and prints the counted ones as they are', async (t) => {
  const { ContextSection } = await import('./session-rail-info.tsx');
  const row = (key, tokens, countedTokens = 0) => ({ key, tokens, countedTokens });
  const { document } = await mount(
    t,
    React.createElement(ContextSection, {
      open: true,
      onToggle() {},
      snapshot: {
        sessionId: 'sess_counted',
        contextTokens: 500000,
        stats: { currentContextTokens: 120000, currentContextSource: 'last_api_request' },
      },
      onViewDetails() {},
    }),
    {
      invokeCapability: async () => ({
        value: {
          measurement: { source: 'last_api_request', tokens: 120000 },
          composition: [
            row('system', 12000, 12000),
            row('skills', 3000, 3000),
            row('messages', 60000),
            row('reasoning', 20000),
          ],
        },
      }),
    }
  );
  const kinds = [...document.querySelectorAll('[data-category="context"] .session-rail-part')];
  assert.deepEqual(
    kinds.map((kind) => [kind.dataset.contextKey, kind.querySelector('.session-rail-num').textContent]),
    [
      ['messages', '79k'],
      ['reasoning', '26k'],
      ['system', '12k'],
      ['skills', '3.0k'],
    ]
  );
});

test('Context fills in what the core still counts while it stays open, row for row as the context window lists it', async (t) => {
  const { ContextSection } = await import('./session-rail-info.tsx');
  const { ContextBody } = await import('./ContextBody.tsx');
  const { renderToStaticMarkup } = await import('react-dom/server');
  const category = (key, label, tokens, tokenSource) => ({ key, label, tokens, tokenSource, count: 1 });
  const status = (categories, counting) => ({
    sessionId: 'sess_counting',
    contextWindow: 100000,
    measurement: { source: 'last_api_request', tokens: 12000 },
    composition: [
      { key: 'system', tokens: 3000, countedTokens: 0 },
      { key: 'messages', tokens: 4000, countedTokens: 0 },
    ],
    inspection: { revision: 'r1', counting, entries: [], categories, estimatedTokens: 9000 },
  });
  const counted = Promise.withResolvers();
  const asked = [];
  const snapshot = {
    sessionId: 'sess_counting',
    contextTokens: 100000,
    contextWindow: 100000,
    stats: { currentContextTokens: 12000, currentContextSource: 'last_api_request' },
  };
  const { document } = await mount(
    t,
    React.createElement(ContextSection, { open: true, onToggle() {}, snapshot, onViewDetails() {} }),
    {
      invokeCapability: ({ args }) => {
        asked.push(args);
        return args?.[0]?.whenCounted
          ? counted.promise
          : Promise.resolve({
              value: status(
                [category('system', 'System messages', 3000), category('user', 'User messages', 3400)],
                true
              ),
            });
      },
    }
  );
  const rows = () =>
    [...document.querySelectorAll('[data-category="context"] .session-rail-part')].map((row) => [
      row.dataset.contextKey,
      row.querySelector('.session-rail-cut').textContent,
      row.querySelector('.session-rail-num').textContent,
    ]);
  assert.deepEqual(rows(), [
    ['user', 'User messages', '3.4k'],
    ['system', 'System messages', '3.0k'],
    ['used', 'Unattributed', '5.6k'],
  ]);
  const finished = status([
    category('system', 'System messages', 4278, 'tokenizer'),
    category('user', 'User messages', 1980, 'tokenizer'),
    category('toolResults', 'Tool results', 900),
  ]);
  await act(async () => counted.resolve({ value: finished }));
  assert.deepEqual(asked, [[{ inspect: true }], [{ inspect: true, whenCounted: true }]]);
  assert.deepEqual(rows(), [
    ['user', 'User messages', '2.0k'],
    ['system', 'System messages', '4.3k'],
    ['toolResults', 'Tool results', '900'],
    ['used', 'Unattributed', '4.8k'],
  ]);
  const details = document.createElement('div');
  details.innerHTML = renderToStaticMarkup(React.createElement(ContextBody, { status: finished, snapshot }));
  const listed = [...details.querySelectorAll('.context-mix-row')].map((row) => [
    row.dataset.contextKey,
    row.querySelector('strong').textContent,
  ]);
  assert.deepEqual(
    listed.sort(),
    [
      ['system', '4,278'],
      ['toolResults', '900'],
      ['used', '4,842'],
      ['user', '1,980'],
    ],
    'the same parts, in full figures'
  );
});

test('After a compaction, until a request measures it, Context shows the figure the compaction left', async (t) => {
  const { ContextSection } = await import('./session-rail-info.tsx');
  // No reading yet; the kinds are estimated at 240k together, the compaction left 120k in the provider's tokens.
  const { document } = await mount(
    t,
    React.createElement(ContextSection, {
      open: true,
      onToggle() {},
      snapshot: { sessionId: 'sess_compacted', contextTokens: 500000, stats: { currentContextSource: 'pending' } },
      onViewDetails() {},
    }),
    {
      invokeCapability: async () => ({
        value: {
          usedTokens: 120000,
          usedSource: 'post_compact',
          messages: { semantic: { system: { tokens: 10000 }, chat: { tokens: 220000 } } },
          request: { toolSchemaBreakdown: { code: { tokens: 10000 } } },
        },
      }),
    }
  );
  const section = document.querySelector('[data-category="context"]');
  assert.equal(section.querySelector('.session-rail-sm').textContent, '120k / 500k · 24.0%');
  assert.deepEqual(
    [...section.querySelectorAll('.session-rail-part')].map((row) => [
      row.dataset.contextKey,
      row.querySelector('.session-rail-num').textContent,
    ]),
    [
      ['messages', '110k'],
      ['system', '5.0k'],
      ['tools', '5.0k'],
    ]
  );
});

test("An external agent's context uses the exact same category set as a provider session", async () => {
  const { contextMix, ContextBody } = await import('./ContextBody.tsx');
  const status = {
    messages: { semantic: { system: { tokens: 100 }, chat: { tokens: 50 } } },
    request: {
      toolSchemaBreakdown: { code: { tokens: 30 }, skills: { tokens: 20 }, mcp: { tokens: 10 } },
      requestOverheadTokens: 7,
    },
  };
  const rows = (mix) => Object.fromEntries(mix.categories.map((category) => [category.key, category.tokens]));
  const acpMix = contextMix(status, 1000, 900, true);
  const providerMix = contextMix(status, 1000, 900, false);
  assert.deepEqual(
    acpMix.categories.map((category) => category.key),
    providerMix.categories.map((category) => category.key),
    'ACP and provider sessions expose the exact same canonical categories'
  );
  assert.equal(rows(acpMix).host, undefined, 'no ACP-only host category');
  // External agent sessions omit provider HTTP requestOverheadTokens (charged only on provider sessions).
  assert.deepEqual(rows(acpMix), {
    system: 429,
    tools: 128,
    mcp: 43,
    agents: 0,
    memory: 0,
    skills: 86,
    messages: 214,
    reasoning: 0,
  });
  assert.equal(rows(contextMix(status, 1000, null, false)).tools, 37, 'provider sessions still include HTTP overhead');
  assert.equal(acpMix.held, 900);
  assert.equal(acpMix.free, 100);
  // An estimate above the agent's own count: the count is the measurement, the parts divide within it, and
  // parts plus free space never pass the window.
  const over = contextMix(status, 1000, 100, true);
  const sum = (mix) => mix.categories.reduce((total, category) => total + category.tokens, 0);
  assert.equal(sum(over), 100);
  assert.equal(sum(over) + over.free, 1000);
  const tight = contextMix(status, 120, 120, true);
  assert.ok(sum(tight) + tight.free <= 120, 'a window the reading fills has no free space and no overflow');
  // When an external ACP CLI compacts its own history while Mixdog's local transcript stays uncompacted, standing
  // inputs keep their unscaled token counts instead of being crushed by uncompacted message bloat.
  const compactedCli = contextMix(
    {
      messages: { semantic: { system: { tokens: 18500 }, chat: { tokens: 3450000 } } },
      request: { toolSchemaBreakdown: { code: { tokens: 14000 }, mcp: { tokens: 7500 } } },
    },
    1000000,
    208000,
    true
  );
  assert.deepEqual(rows(compactedCli), {
    system: 18500,
    tools: 14000,
    mcp: 7500,
    agents: 0,
    memory: 0,
    skills: 0,
    messages: 168000,
    reasoning: 0,
  });
  assert.equal(compactedCli.free, 792000);
  const tinyCli = contextMix(
    {
      messages: { semantic: { system: { tokens: 18500 }, chat: { tokens: 3450000 } } },
      request: { toolSchemaBreakdown: { code: { tokens: 14000 }, mcp: { tokens: 7500 } } },
    },
    1000000,
    20000,
    true
  );
  assert.equal(rows(tinyCli).messages, 0);
  assert.equal(rows(tinyCli).system + rows(tinyCli).tools + rows(tinyCli).mcp, 20000);
  // A reading with no local estimate yet keeps the same 8 categories (0 categorized) without fabricating a host row.
  const bare = contextMix({}, 1000, 300, true);
  assert.deepEqual([rows(bare).host, bare.categorized, bare.held, bare.free], [undefined, 0, 300, 700]);
  assert.equal(
    rows(contextMix(status, 1000, 900, false)).host,
    undefined,
    'a provider session has no row for the agent'
  );

  const { renderToStaticMarkup } = await import('react-dom/server');
  const label = (provider) =>
    renderToStaticMarkup(
      React.createElement(ContextBody, {
        status: { sessionId: 'label', contextWindow: 1000, measurement: { source: 'last_api_request', tokens: 900 } },
        snapshot: { provider },
      })
    );
  // The dialog reads `contextStatus` with an inspection attached: an agent's session renders ContextInspector with the
  // same canonical categories and no ACP-only host row.
  const inspected = renderToStaticMarkup(
    React.createElement(ContextBody, {
      status: {
        sessionId: 'inspected',
        contextWindow: 1000,
        measurement: { source: 'last_api_request', tokens: 900 },
        messages: { semantic: { system: { tokens: 100 } } },
        inspection: {
          revision: 'r',
          entries: [],
          categories: [{ key: 'system', label: 'System prompt', tokens: 100, count: 1 }],
          estimatedTokens: 100,
        },
      },
      snapshot: { provider: 'acp-antigravity' },
    })
  );
  assert.doesNotMatch(inspected, /data-context-key="host"/);
  assert.match(inspected, /<button[^>]*data-context-key="system"/);
  assert.match(label('acp-antigravity'), /Last call, prompt and output/);
  assert.doesNotMatch(label('acp-antigravity'), /Last measured input/);
  assert.match(label('openai'), /Last measured input/);
});

test('Context divides a reading into whole tokens that add up to it, and shows no rows for one it cannot divide', async (t) => {
  const { contextMix } = await import('./ContextBody.tsx');
  const thirds = {
    messages: { semantic: { system: { tokens: 1 }, chat: { tokens: 1 } } },
    request: { toolSchemaBreakdown: { code: { tokens: 1 } } },
  };
  assert.equal(
    contextMix(thirds, 1000, 500).categories.reduce((sum, category) => sum + category.tokens, 0),
    500,
    'the rounding remainder is shared out'
  );
  const { ContextSection } = await import('./session-rail-info.tsx');
  const { document } = await mount(
    t,
    React.createElement(ContextSection, {
      open: true,
      onToggle() {},
      snapshot: {
        sessionId: 'sess_no_estimates',
        contextTokens: 500000,
        stats: { currentContextTokens: 120000, currentContextSource: 'last_api_request' },
      },
      onViewDetails() {},
    }),
    { invokeCapability: async () => ({ value: {} }) }
  );
  const section = document.querySelector('[data-category="context"]');
  assert.equal(section.querySelector('.session-rail-sm').textContent, '120k / 500k · 24.0%');
  assert.equal(section.querySelectorAll('.session-rail-part').length, 0, 'no row claims the window is free');
  assert.equal(section.querySelector('[role="meter"] > i').style.width, '24%');
});

test('Context reads its rows again with each reading of a running turn, and keeps them through a compaction', async (t) => {
  const { ContextSection } = await import('./session-rail-info.tsx');
  const element = (stats) =>
    React.createElement(ContextSection, {
      open: true,
      onToggle() {},
      snapshot: { sessionId: LEAD, busy: true, contextTokens: 200000, stats },
      onViewDetails() {},
    });
  const chats = [70000, 110000, 4000];
  let reads = 0;
  const reading = (tokens) => ({ currentContextTokens: tokens, currentContextSource: 'last_api_request' });
  const { document, root } = await mount(t, element(reading(80000)), {
    invokeCapability: async () => ({
      value: {
        messages: { semantic: { system: { tokens: 6000 }, chat: { tokens: chats[reads++] } } },
        request: { toolSchemaBreakdown: { code: { tokens: 4000 } } },
      },
    }),
  });
  const section = () => document.querySelector('[data-category="context"]');
  const messages = () => section().querySelector('.session-rail-part[data-context-key="messages"] .session-rail-num');
  assert.equal(messages().textContent, '70k');
  await act(async () => root.render(element(reading(120000))));
  assert.equal(reads, 2, 'a new reading of the running turn reads the rows again');
  assert.equal(section().querySelector('.session-rail-sm').textContent, '120k / 200k · 60.0%');
  assert.equal(messages().textContent, '110k');
  // A compaction voids the reading until the next request measures the compacted window.
  await act(async () => root.render(element({ currentContextTokens: null, currentContextSource: 'pending' })));
  assert.ok(section(), 'the category stays while the compacted window awaits its measurement');
  assert.equal(reads, 3, 'the compaction reads the rows again');
  // With no reading the head shows what the rows are estimated to hold.
  assert.equal(section().querySelector('.session-rail-sm').textContent, '14k / 200k · 7.0%');
  assert.equal(messages().textContent, '4.0k');
});

test("After a compaction, Context keeps the first request's reading when the compaction's own status answers after it", async (t) => {
  const { ContextSection } = await import('./session-rail-info.tsx');
  const { publishSessionGlances } = await import('./session-glance-store.ts');
  const { defaultSessionLaneStore } = await import('./session-lane-store.ts');
  t.after(() => {
    publishSessionGlances([]);
    defaultSessionLaneStore.clear();
  });
  const sid = 'compacted-late-status';
  const replies = [];
  let core = null;
  const { document, root } = await mount(t, null, {
    invokeCapability: (request) => {
      if (request?.capability !== 'contextStatus') return Promise.resolve({ value: null });
      const value = core;
      return new Promise((resolve) => replies.push(() => resolve({ value })));
    },
  });
  const status = (count, compactedAt, fields) => ({
    sessionId: sid,
    compaction: { compactCount: count, lastChangedAt: compactedAt, lastCompactAt: compactedAt },
    messages: { semantic: { system: { tokens: 20000 }, chat: { tokens: 30000 } } },
    request: { toolSchemaBreakdown: { code: { tokens: 10000 } } },
    ...fields,
  });
  const reading = (tokens, at) => ({
    currentContextTokens: tokens,
    currentContextSource: tokens === null ? 'pending' : 'last_api_request',
    currentContextUpdatedAt: at,
  });
  // The panel's snapshot is the session's lane, as the side panel reads it.
  const show = async (stats) => {
    const snapshot = { sessionId: sid, contextTokens: 500000, busy: true, stats };
    defaultSessionLaneStore.apply({ sessionId: sid, frameSource: 'live', snapshot });
    await act(async () =>
      root.render(React.createElement(ContextSection, { open: true, onToggle() {}, snapshot, onViewDetails() {} }))
    );
  };
  const answer = async () => {
    while (replies.length > 0) await act(async () => replies.shift()());
  };
  const head = () => document.querySelector('[data-category="context"] .session-rail-sm').textContent;
  publishSessionGlances([{ id: sid, title: 'L', preview: '', working: true, compactCount: 6 }]);
  core = status(6, 500, { measurement: { tokens: 498000, source: 'last_api_request', updatedAt: 900 } });
  await show(reading(498000, 900));
  await answer();
  assert.equal(head(), '498k / 500k · 99.6%');
  // The compaction voids the reading; its status read is still on its way when the next request measures the window.
  core = status(7, 1000, {
    usedTokens: 64000,
    usedSource: 'post_compact',
    measurement: { tokens: null, source: 'pending', updatedAt: null },
  });
  await show(reading(null, null));
  const compactionRead = replies.splice(0);
  core = status(7, 1000, { measurement: { tokens: 60000, source: 'last_api_request', updatedAt: 2000 } });
  await show(reading(60000, 2000));
  assert.equal(head(), '60k / 500k · 12.0%');
  for (const reply of compactionRead) await act(async () => reply());
  assert.equal(head(), '60k / 500k · 12.0%', 'the reading taken after the compaction stands');
  await answer();
  assert.equal(head(), '60k / 500k · 12.0%');
  core = status(7, 1000, { measurement: { tokens: 63000, source: 'last_api_request', updatedAt: 3000 } });
  await show(reading(63000, 3000));
  await answer();
  assert.equal(head(), '63k / 500k · 12.6%', 'and moves with the next measurement');
});

test('Context mounted on an unmeasured window shows its rows and their estimated sum in the head', async (t) => {
  const { ContextSection } = await import('./session-rail-info.tsx');
  const asked = [];
  const pending = { currentContextTokens: null, currentContextSource: 'pending' };
  const { document } = await mount(
    t,
    React.createElement(ContextSection, {
      open: true,
      onToggle() {},
      snapshot: { sessionId: 'compacted-rail', contextTokens: 500000, stats: pending },
      onViewDetails() {},
    }),
    {
      invokeCapability: async (request) => {
        asked.push(request);
        return { value: { messages: { semantic: { chat: { tokens: 9600 } } } } };
      },
    }
  );
  const section = document.querySelector('[data-category="context"]');
  assert.ok(section, 'a fresh card on a compacted session still shows');
  assert.equal(section.querySelector('.session-rail-sm').textContent, '9.6k / 500k · 1.9%');
  assert.deepEqual(asked, [{ capability: 'contextStatus', sessionId: 'compacted-rail', args: [{ inspect: true }] }]);
  assert.equal(
    section.querySelector('.session-rail-part[data-context-key="messages"] .session-rail-num').textContent,
    '9.6k'
  );
});

test('Context ties breakdown to reading, avoids cross-session guesses, and deduplicates prefetched IPC', async (t) => {
  const { ContextSection, prefetchContextStatus } = await import('./session-rail-info.tsx');
  const asked = [];
  let resolveStatus;
  let nextResolver = null;
  const { document, root } = await mount(
    t,
    React.createElement(ContextSection, {
      open: true,
      onToggle() {},
      snapshot: {
        sessionId: 'cold-context-reserve',
        contextTokens: 200000,
        stats: { currentContextTokens: 40000, currentContextSource: 'last_api_request' },
      },
      onViewDetails() {},
    }),
    {
      invokeCapability: (request) => {
        asked.push(request);
        return new Promise((resolve, reject) => {
          if (nextResolver) nextResolver(resolve, reject);
          else resolveStatus = resolve;
        });
      },
    }
  );
  // A cold unseen session does not guess a row count from other sessions.
  const body = () => document.querySelector('[data-category="context"] .session-rail-context');
  assert.ok(body(), 'context body mounted');
  assert.equal(body().style.minHeight, '', 'cold unseen session never guesses a cross-session minHeight');
  assert.equal(asked.length, 1);

  await act(async () => {
    resolveStatus({
      value: {
        messages: { semantic: { system: { tokens: 2000 }, chat: { tokens: 10000 } } },
        request: { toolSchemaBreakdown: { code: { tokens: 3000 } } },
      },
    });
    await Promise.resolve();
  });
  assert.equal(body().style.minHeight, '', 'minHeight clears once rows render');
  assert.equal(document.querySelectorAll('[data-category="context"] .session-rail-part').length, 3);

  // When a new reading arrives for the same session, the rows stay drawn while its status is read: the last
  // status's kinds, divided over the new reading, so the bar and rows do not blink with each request.
  let rejectNext;
  nextResolver = (_resolve, reject) => {
    rejectNext = reject;
  };
  await act(async () => {
    root.render(
      React.createElement(ContextSection, {
        open: true,
        onToggle() {},
        snapshot: {
          sessionId: 'cold-context-reserve',
          contextTokens: 200000,
          stats: { currentContextTokens: 75000, currentContextSource: 'last_api_request' },
        },
        onViewDetails() {},
      })
    );
  });
  assert.equal(asked.length, 2);
  const drawn = () =>
    [
      ...document.querySelectorAll(
        '[data-category="context"] .session-rail-part .session-rail-num:not(.session-rail-share)'
      ),
    ].map((cell) => cell.textContent);
  assert.equal(drawn().length, 3, 'the rows stay while the new reading is read');
  assert.deepEqual(
    drawn().sort(),
    ['10k', '15k', '50k'],
    'the last proportions (10:3:2) divide the new reading of 75k'
  );
  assert.ok(document.querySelector('[data-category="context"] .session-rail-meter-held'), 'the bar keeps its kinds');
  assert.equal(body().style.minHeight, '', 'no space is reserved for rows that are drawn');
  // A failed refresh clears the space and never falls back to stale cached figures.
  await act(async () => {
    rejectNext(new Error('network'));
    await Promise.resolve();
  });
  assert.equal(body().style.minHeight, '', 'reserved height clears after failed refresh');
  assert.equal(
    document.querySelectorAll('[data-category="context"] .session-rail-part').length,
    0,
    'failed refresh does not revert to stale cached breakdown'
  );

  // Prefetching before render deduplicates into a single contextStatus IPC even when a reading is present.
  let resolvePrefetch;
  nextResolver = (resolve) => {
    resolvePrefetch = resolve;
  };
  prefetchContextStatus('prefetched-cold-session');
  assert.equal(asked.length, 3);
  await act(async () => {
    root.render(
      React.createElement(ContextSection, {
        open: true,
        onToggle() {},
        snapshot: {
          sessionId: 'prefetched-cold-session',
          contextTokens: 200000,
          stats: { currentContextTokens: 50000, currentContextSource: 'last_api_request' },
        },
        onViewDetails() {},
      })
    );
  });
  assert.equal(asked.length, 3, 'in-flight prefetch promise is reused instead of firing a second IPC');
  await act(async () => {
    resolvePrefetch({
      value: { messages: { semantic: { chat: { tokens: 12000 } } } },
    });
    await Promise.resolve();
  });
  assert.equal(
    document.querySelector(
      '[data-category="context"] .session-rail-part[data-context-key="messages"] .session-rail-num'
    )?.textContent,
    '50k'
  );

  // Expanding a collapsed Context section later must fetch fresh instead of serving a stale entry prefetch.
  let resolveCollapsedPrefetch;
  nextResolver = (resolve) => {
    resolveCollapsedPrefetch = resolve;
  };
  prefetchContextStatus('collapsed-prefetch-session');
  assert.equal(asked.length, 4);
  await act(async () => {
    resolveCollapsedPrefetch({
      value: { messages: { semantic: { chat: { tokens: 1000 } } } },
    });
    await Promise.resolve();
  });
  await act(async () => {
    root.render(
      React.createElement(ContextSection, {
        open: false,
        onToggle() {},
        snapshot: {
          sessionId: 'collapsed-prefetch-session',
          contextTokens: 200000,
          stats: { currentContextTokens: 60000, currentContextSource: 'last_api_request' },
        },
        onViewDetails() {},
      })
    );
  });
  assert.equal(asked.length, 4, 'collapsed section does not fetch while closed');
  let resolveExpanded;
  nextResolver = (resolve) => {
    resolveExpanded = resolve;
  };
  await act(async () => {
    root.render(
      React.createElement(ContextSection, {
        open: true,
        onToggle() {},
        snapshot: {
          sessionId: 'collapsed-prefetch-session',
          contextTokens: 200000,
          stats: { currentContextTokens: 80000, currentContextSource: 'last_api_request' },
        },
        onViewDetails() {},
      })
    );
  });
  assert.equal(
    asked.length,
    5,
    'expanding Context later fires a fresh contextStatus IPC instead of reusing entry prefetch'
  );
  await act(async () => {
    resolveExpanded({
      value: { messages: { semantic: { chat: { tokens: 20000 } } } },
    });
    await Promise.resolve();
  });

  // A new reading arriving while an entry prefetch is still in flight triggers a fresh IPC instead of joining the stale one.
  let resolveStaleInflight;
  nextResolver = (resolve) => {
    resolveStaleInflight = resolve;
  };
  prefetchContextStatus('inflight-reading-change');
  assert.equal(asked.length, 6);
  await act(async () => {
    root.render(
      React.createElement(ContextSection, {
        open: true,
        onToggle() {},
        snapshot: {
          sessionId: 'inflight-reading-change',
          contextTokens: 200000,
          stats: { currentContextTokens: 30000, currentContextSource: 'last_api_request' },
        },
        onViewDetails() {},
      })
    );
  });
  assert.equal(asked.length, 6, 'initial mount joins in-flight entry prefetch');
  let resolveFreshReading;
  nextResolver = (resolve) => {
    resolveFreshReading = resolve;
  };
  await act(async () => {
    root.render(
      React.createElement(ContextSection, {
        open: true,
        onToggle() {},
        snapshot: {
          sessionId: 'inflight-reading-change',
          contextTokens: 200000,
          stats: { currentContextTokens: 45000, currentContextSource: 'last_api_request' },
        },
        onViewDetails() {},
      })
    );
  });
  assert.equal(asked.length, 7, 'new reading while prefetch is in flight fires a fresh IPC');
  await act(async () => {
    resolveFreshReading({
      value: {
        messages: { semantic: { system: { tokens: 5000 }, chat: { tokens: 40000 } } },
      },
    });
    resolveStaleInflight({
      value: { messages: { semantic: { chat: { tokens: 1000 } } } },
    });
    await Promise.resolve();
  });
  assert.equal(
    document.querySelector(
      '[data-category="context"] .session-rail-part[data-context-key="messages"] .session-rail-num'
    )?.textContent,
    '40k',
    'late stale in-flight prefetch cannot overwrite the fresh reading breakdown'
  );

  // An abandoned prefetch (disposed before ContextSection ever mounts) is dropped so a later visit fetches fresh.
  let resolveAbandoned;
  nextResolver = (resolve) => {
    resolveAbandoned = resolve;
  };
  const cancelAbandoned = prefetchContextStatus('abandoned-prefetch-session');
  assert.equal(asked.length, 8);
  await act(async () => {
    resolveAbandoned({
      value: { messages: { semantic: { chat: { tokens: 2000 } } } },
    });
    await Promise.resolve();
  });
  cancelAbandoned();
  let resolveRevisit;
  nextResolver = (resolve) => {
    resolveRevisit = resolve;
  };
  await act(async () => {
    root.render(
      React.createElement(ContextSection, {
        open: true,
        onToggle() {},
        snapshot: {
          sessionId: 'abandoned-prefetch-session',
          contextTokens: 200000,
          stats: { currentContextTokens: 90000, currentContextSource: 'last_api_request' },
        },
        onViewDetails() {},
      })
    );
  });
  assert.equal(asked.length, 9, 'revisiting after an abandoned prefetch fetches fresh instead of pairing stale data');
  assert.equal(
    document.querySelectorAll('[data-category="context"] .session-rail-part').length,
    0,
    'abandoned prefetched rows are not shown against the newer reading'
  );
  await act(async () => {
    resolveRevisit({
      value: { messages: { semantic: { chat: { tokens: 90000 } } } },
    });
    await Promise.resolve();
  });
});

test('Context keeps cached breakdown drawn when usage advances across remount or before revalidation settles', async (t) => {
  const { ContextSection } = await import('./session-rail-info.tsx');
  const sessionId = 'cached-remount-reading-move';
  const resolvers = [];
  const element = (tokens, source = 'last_api_request') =>
    React.createElement(ContextSection, {
      open: true,
      onToggle() {},
      snapshot: {
        sessionId,
        contextTokens: 200000,
        stats: { currentContextTokens: tokens, currentContextSource: source },
      },
      onViewDetails() {},
    });
  const { document, root } = await mount(t, element(30000), {
    invokeCapability: () => new Promise((resolve) => resolvers.push(resolve)),
  });
  const drawn = () =>
    [
      ...document.querySelectorAll(
        '[data-category="context"] .session-rail-part .session-rail-num:not(.session-rail-share)'
      ),
    ].map((cell) => cell.textContent);
  await act(async () => {
    resolvers.shift()({
      value: {
        messages: { semantic: { system: { tokens: 2000 }, chat: { tokens: 10000 } } },
        request: { toolSchemaBreakdown: { code: { tokens: 3000 } } },
      },
    });
    await Promise.resolve();
  });
  assert.equal(drawn().length, 3);

  // Remount at the cached reading, then advance reading before revalidation settles: rows stay drawn.
  await act(async () => root.render(null));
  await act(async () => root.render(element(30000)));
  assert.equal(drawn().length, 3, 'remount at cached reading draws rows immediately');
  await act(async () => root.render(element(75000)));
  assert.deepEqual(
    drawn().sort(),
    ['10k', '15k', '50k'],
    'usage advancing before revalidation settles keeps cached proportions drawn over the new reading'
  );
  assert.ok(
    document.querySelector('[data-category="context"] .session-rail-meter-held'),
    'meter keeps its colored segments instead of blinking back to a plain bar'
  );

  // Remount directly into a newer reading after background usage updates: cached breakdown stays drawn while fetching.
  await act(async () => root.render(null));
  await act(async () => root.render(element(90000)));
  assert.deepEqual(
    drawn().sort(),
    ['12k', '18k', '60k'],
    'remounting into a newer reading keeps cached proportions drawn while fresh status loads'
  );
  assert.ok(document.querySelector('[data-category="context"] .session-rail-meter-held'));

  // Compaction clears the reading to null: old pre-compaction breakdown is not drawn while awaiting fresh status.
  await act(async () => root.render(element(null, 'pending')));
  assert.equal(drawn().length, 0, 'compaction does not draw stale pre-compaction rows while pending');

  // If a post-compaction numeric reading arrives before the pending-status IPC settles,
  // pre-compaction proportions must NOT resurrect; once the new reading settles, fresh rows draw.
  await act(async () => root.render(element(12000, 'last_api_request')));
  assert.equal(
    drawn().length,
    0,
    'post-compaction reading arriving before pending IPC settles does not resurrect pre-compaction rows'
  );
  assert.equal(
    document.querySelector('[data-category="context"] .session-rail-context')?.getAttribute('aria-busy'),
    'true'
  );
  // Drain the superseded remount/pending resolvers with pre-compaction payloads (must not leak)
  // and settle the latest 12k request.
  while (resolvers.length > 1) {
    resolvers.shift()({
      value: {
        messages: { semantic: { system: { tokens: 2000 }, chat: { tokens: 10000 } } },
        request: { toolSchemaBreakdown: { code: { tokens: 3000 } } },
      },
    });
  }
  await act(async () => {
    resolvers.shift()({
      value: {
        messages: { semantic: { system: { tokens: 6000 }, chat: { tokens: 6000 } } },
      },
    });
    await Promise.resolve();
  });
  assert.deepEqual(drawn().sort(), ['6.0k', '6.0k']);
  assert.equal(
    document.querySelector('[data-category="context"] .session-rail-context')?.getAttribute('aria-busy'),
    null
  );

  // An ordinary post-compaction advance keeps rows drawn as refreshing and replaces them when the fresh IPC settles.
  await act(async () => root.render(element(24000, 'last_api_request')));
  assert.deepEqual(drawn().sort(), ['12k', '12k']);
  assert.equal(
    document.querySelector('[data-category="context"] .session-rail-context')?.getAttribute('data-refreshing'),
    'true'
  );
  await act(async () => {
    resolvers.shift()({
      value: {
        messages: { semantic: { system: { tokens: 4000 }, chat: { tokens: 20000 } } },
      },
    });
    await Promise.resolve();
  });
  assert.deepEqual(drawn().sort(), ['20k', '4.0k']);
  assert.equal(
    document.querySelector('[data-category="context"] .session-rail-context')?.getAttribute('data-refreshing'),
    null
  );
});

test('Context fences background compaction, session switches, timestamp updates, and route changes', async (t) => {
  const { ContextSection, hasDrawableContextStatus, prefetchContextStatus } = await import('./session-rail-info.tsx');
  const { publishSessionGlances } = await import('./session-glance-store.ts');
  t.after(() => publishSessionGlances([]));
  const asked = [];
  const resolvers = [];
  const renderSection = (snapshot) =>
    React.createElement(ContextSection, {
      open: true,
      onToggle() {},
      snapshot: { contextTokens: 200000, ...snapshot },
      onViewDetails() {},
    });
  const { document, root } = await mount(t, null, {
    invokeCapability: (request) => {
      if (request?.capability !== 'contextStatus') return Promise.resolve({ value: null });
      asked.push(request);
      return new Promise((resolve) => resolvers.push(resolve));
    },
  });
  const drawn = () =>
    [
      ...document.querySelectorAll(
        '[data-category="context"] .session-rail-part .session-rail-num:not(.session-rail-share)'
      ),
    ].map((cell) => cell.textContent);
  const contextBox = () => document.querySelector('[data-category="context"] .session-rail-context');

  // 1. Background compaction while unmounted evicts pre-compaction cache so revisit never scales old ratios.
  const bgSid = 'bg-compacted-session';
  publishSessionGlances([{ id: bgSid, title: 'A', preview: '', working: false, compactCount: 0 }]);
  await act(async () =>
    root.render(
      renderSection({
        sessionId: bgSid,
        stats: {
          currentContextTokens: 150000,
          currentContextSource: 'last_api_request',
          currentContextUpdatedAt: 1000,
        },
      })
    )
  );
  await act(async () => {
    resolvers.shift()({
      value: {
        sessionId: bgSid,
        usedTokens: 150000,
        usedSource: 'last_api_request',
        compaction: { compactCount: 0 },
        messages: { semantic: { system: { tokens: 10000 }, chat: { tokens: 140000 } } },
      },
    });
    await Promise.resolve();
  });
  assert.deepEqual(drawn().sort(), ['10k', '140k']);
  // Switch away, then compact in the background (catalog advances compactCount 0 -> 1).
  await act(async () => root.render(null));
  publishSessionGlances([{ id: bgSid, title: 'A', preview: '', working: false, compactCount: 1 }]);
  assert.equal(hasDrawableContextStatus(bgSid, 20000), false, 'background compaction evicts stale cache entry');
  await act(async () =>
    root.render(
      renderSection({
        sessionId: bgSid,
        stats: { currentContextTokens: 20000, currentContextSource: 'last_api_request', currentContextUpdatedAt: 2000 },
      })
    )
  );
  assert.equal(drawn().length, 0, 'revisiting after background compaction does not draw pre-compaction proportions');
  await act(async () => {
    resolvers.shift()({
      value: {
        sessionId: bgSid,
        usedTokens: 20000,
        usedSource: 'last_api_request',
        compaction: { compactCount: 2 },
        messages: { semantic: { system: { tokens: 10000 }, chat: { tokens: 10000 } } },
      },
    });
    await Promise.resolve();
  });
  assert.deepEqual(drawn().sort(), ['10k', '10k']);
  // Catalog catching up to compactCount: 2 already reflected in the status neither clears rows nor refetches.
  const askedBeforeCatchup = asked.length;
  await act(async () => {
    publishSessionGlances([{ id: bgSid, title: 'A', preview: '', working: false, compactCount: 2 }]);
  });
  assert.equal(
    asked.length,
    askedBeforeCatchup,
    'catalog catch-up to an already-reflected compactCount does not refetch'
  );
  assert.deepEqual(drawn().sort(), ['10k', '10k']);

  // 2. Switching sessions in the same mount never leaks the previous session's settled breakdown.
  const coldSid = 'same-mount-cold-session';
  await act(async () =>
    root.render(
      renderSection({
        sessionId: coldSid,
        stats: { currentContextTokens: 50000, currentContextSource: 'last_api_request', currentContextUpdatedAt: 100 },
      })
    )
  );
  assert.equal(drawn().length, 0, 'switching sessions in one mount never draws the previous session breakdown');
  await act(async () => {
    resolvers.shift()({
      value: {
        sessionId: coldSid,
        messages: { semantic: { chat: { tokens: 50000 } } },
      },
    });
    await Promise.resolve();
  });
  assert.deepEqual(drawn(), ['50k']);

  // 3. Equal token count with a newer updatedAt refreshes while keeping rows drawn; a route change clears old rows.
  const routeSid = 'same-count-updated-and-route';
  await act(async () =>
    root.render(
      renderSection({
        sessionId: routeSid,
        provider: 'openai',
        model: 'gpt-5',
        stats: { currentContextTokens: 50000, currentContextSource: 'last_api_request', currentContextUpdatedAt: 1000 },
      })
    )
  );
  await act(async () => {
    resolvers.shift()({
      value: {
        sessionId: routeSid,
        provider: 'openai',
        model: 'gpt-5',
        usedTokens: 50000,
        usedSource: 'last_api_request',
        measurement: { tokens: 50000, source: 'last_api_request', updatedAt: 1000 },
        messages: { semantic: { system: { tokens: 10000 }, chat: { tokens: 40000 } } },
      },
    });
    await Promise.resolve();
  });
  assert.deepEqual(drawn().sort(), ['10k', '40k']);
  const askedBeforeTimestamp = asked.length;
  await act(async () =>
    root.render(
      renderSection({
        sessionId: routeSid,
        provider: 'openai',
        model: 'gpt-5',
        stats: { currentContextTokens: 50000, currentContextSource: 'last_api_request', currentContextUpdatedAt: 2000 },
      })
    )
  );
  assert.equal(asked.length, askedBeforeTimestamp + 1, 'same token count with newer updatedAt triggers revalidation');
  assert.deepEqual(drawn().sort(), ['10k', '40k'], 'compatible same-route rows stay drawn during refresh');
  assert.equal(contextBox()?.getAttribute('data-refreshing'), 'true');
  await act(async () => {
    resolvers.shift()({
      value: {
        sessionId: routeSid,
        provider: 'openai',
        model: 'gpt-5',
        usedTokens: 50000,
        usedSource: 'last_api_request',
        measurement: { tokens: 50000, source: 'last_api_request', updatedAt: 2000 },
        messages: { semantic: { system: { tokens: 5000 }, chat: { tokens: 45000 } } },
      },
    });
    await Promise.resolve();
  });
  assert.deepEqual(drawn().sort(), ['45k', '5.0k']);
  assert.equal(contextBox()?.getAttribute('data-refreshing'), null);

  // Route change even at the exact same token count does not carry over the old route's breakdown.
  const askedBeforeRoute = asked.length;
  await act(async () =>
    root.render(
      renderSection({
        sessionId: routeSid,
        provider: 'anthropic',
        model: 'claude-4',
        stats: { currentContextTokens: 50000, currentContextSource: 'last_api_request', currentContextUpdatedAt: 3000 },
      })
    )
  );
  assert.equal(asked.length, askedBeforeRoute + 1, 'route change triggers fresh contextStatus IPC');
  assert.equal(drawn().length, 0, 'route change does not draw previous route breakdown');
  await act(async () => {
    resolvers.shift()({
      value: {
        sessionId: routeSid,
        provider: 'anthropic',
        model: 'claude-4',
        usedTokens: 50000,
        usedSource: 'last_api_request',
        measurement: { tokens: 50000, source: 'last_api_request', updatedAt: 3000 },
        messages: { semantic: { chat: { tokens: 50000 } } },
      },
    });
    await Promise.resolve();
  });
  assert.deepEqual(drawn(), ['50k']);

  // 4. Prefetch measurement identity: matching updatedAt/route deduplicates to 1 IPC; mismatched updatedAt or route revalidates.
  await act(async () => root.render(null));
  const matchSid = 'prefetch-identity-match';
  const askedBeforeMatch = asked.length;
  const releaseMatch = prefetchContextStatus(matchSid);
  t.after(releaseMatch);
  await act(async () => {
    resolvers.shift()({
      value: {
        sessionId: matchSid,
        provider: 'openai',
        model: 'gpt-5',
        usedTokens: 40000,
        usedSource: 'last_api_request',
        measurement: { tokens: 40000, source: 'last_api_request', updatedAt: 5000 },
        messages: { semantic: { system: { tokens: 10000 }, chat: { tokens: 30000 } } },
      },
    });
    await Promise.resolve();
  });
  await act(async () =>
    root.render(
      renderSection({
        sessionId: matchSid,
        provider: 'openai',
        model: 'gpt-5',
        stats: { currentContextTokens: 40000, currentContextSource: 'last_api_request', currentContextUpdatedAt: 5000 },
      })
    )
  );
  assert.equal(asked.length, askedBeforeMatch + 1, 'matching prefetch measurement and route consumes in 1 IPC');
  assert.deepEqual(drawn().sort(), ['10k', '30k']);

  await act(async () => root.render(null));
  const staleTsSid = 'prefetch-identity-ts-mismatch';
  const askedBeforeStaleTs = asked.length;
  const releaseStaleTs = prefetchContextStatus(staleTsSid);
  t.after(releaseStaleTs);
  await act(async () => {
    resolvers.shift()({
      value: {
        sessionId: staleTsSid,
        provider: 'openai',
        model: 'gpt-5',
        usedTokens: 40000,
        usedSource: 'last_api_request',
        measurement: { tokens: 40000, source: 'last_api_request', updatedAt: 5000 },
        messages: { semantic: { system: { tokens: 10000 }, chat: { tokens: 30000 } } },
      },
    });
    await Promise.resolve();
  });
  await act(async () =>
    root.render(
      renderSection({
        sessionId: staleTsSid,
        provider: 'openai',
        model: 'gpt-5',
        stats: { currentContextTokens: 40000, currentContextSource: 'last_api_request', currentContextUpdatedAt: 6000 },
      })
    )
  );
  assert.equal(asked.length, askedBeforeStaleTs + 2, 'mismatched prefetch updatedAt triggers correcting IPC');
  assert.deepEqual(drawn().sort(), ['10k', '30k'], 'same-route prefetch stays drawn provisionally while revalidating');
  assert.equal(contextBox()?.getAttribute('data-refreshing'), 'true');
  await act(async () => {
    resolvers.shift()({
      value: {
        sessionId: staleTsSid,
        provider: 'openai',
        model: 'gpt-5',
        usedTokens: 40000,
        usedSource: 'last_api_request',
        measurement: { tokens: 40000, source: 'last_api_request', updatedAt: 6000 },
        messages: { semantic: { chat: { tokens: 40000 } } },
      },
    });
    await Promise.resolve();
  });
  assert.deepEqual(drawn(), ['40k']);

  await act(async () => root.render(null));
  const staleRouteSid = 'prefetch-identity-route-mismatch';
  const askedBeforeStaleRoute = asked.length;
  const releaseStaleRoute = prefetchContextStatus(staleRouteSid);
  t.after(releaseStaleRoute);
  await act(async () => {
    resolvers.shift()({
      value: {
        sessionId: staleRouteSid,
        provider: 'openai',
        model: 'gpt-5',
        usedTokens: 40000,
        usedSource: 'last_api_request',
        measurement: { tokens: 40000, source: 'last_api_request', updatedAt: 7000 },
        messages: { semantic: { system: { tokens: 10000 }, chat: { tokens: 30000 } } },
      },
    });
    await Promise.resolve();
  });
  await act(async () =>
    root.render(
      renderSection({
        sessionId: staleRouteSid,
        provider: 'anthropic',
        model: 'claude-4',
        stats: { currentContextTokens: 40000, currentContextSource: 'last_api_request', currentContextUpdatedAt: 7000 },
      })
    )
  );
  assert.equal(asked.length, askedBeforeStaleRoute + 2, 'mismatched prefetch route triggers correcting IPC');
  assert.equal(drawn().length, 0, 'mismatched prefetch route is not drawn as fallback');
  await act(async () => {
    resolvers.shift()({
      value: {
        sessionId: staleRouteSid,
        provider: 'anthropic',
        model: 'claude-4',
        usedTokens: 40000,
        usedSource: 'last_api_request',
        measurement: { tokens: 40000, source: 'last_api_request', updatedAt: 7000 },
        messages: { semantic: { chat: { tokens: 40000 } } },
      },
    });
    await Promise.resolve();
  });
  assert.deepEqual(drawn(), ['40k']);
});

test('Context handles unavailable null-reading refreshes, consecutive advances, catalog catch-up during refresh, direct reply identity, and header compaction fencing', async (t) => {
  const { ContextSection, prefetchContextStatus } = await import('./session-rail-info.tsx');
  const { contextMetrics } = await import('./transcript-status.tsx');
  const { publishSessionGlances } = await import('./session-glance-store.ts');
  t.after(() => publishSessionGlances([]));
  const asked = [];
  const pending = [];
  const renderSection = (snapshot) =>
    React.createElement(ContextSection, {
      open: true,
      onToggle() {},
      snapshot: { contextTokens: 200000, ...snapshot },
      onViewDetails() {},
    });
  const { document, root } = await mount(t, null, {
    invokeCapability: (request) => {
      if (request?.capability !== 'contextStatus') return Promise.resolve({ value: null });
      asked.push(request);
      return new Promise((resolve, reject) => pending.push({ resolve, reject }));
    },
  });
  const drawn = () =>
    [
      ...document.querySelectorAll(
        '[data-category="context"] .session-rail-part .session-rail-num:not(.session-rail-share)'
      ),
    ].map((cell) => cell.textContent);
  const contextBox = () => document.querySelector('[data-category="context"] .session-rail-context');

  // 1. Unavailable (null-reading) session: advancing updatedAt keeps rows drawn as refreshing without blinking.
  const unavailSid = 'unavailable-null-refresh';
  await act(async () =>
    root.render(
      renderSection({
        sessionId: unavailSid,
        provider: 'openai',
        model: 'gpt-5',
        stats: { currentContextTokens: null, currentContextSource: 'unavailable', currentContextUpdatedAt: 100 },
      })
    )
  );
  await act(async () => {
    pending.shift().resolve({
      value: {
        sessionId: unavailSid,
        provider: 'openai',
        model: 'gpt-5',
        measurement: { tokens: null, source: 'unavailable', updatedAt: 100 },
        messages: { semantic: { system: { tokens: 10000 }, chat: { tokens: 20000 } } },
      },
    });
    await Promise.resolve();
  });
  assert.deepEqual(drawn().sort(), ['10k', '20k']);
  const askedBeforeUnavailRefresh = asked.length;
  await act(async () =>
    root.render(
      renderSection({
        sessionId: unavailSid,
        provider: 'openai',
        model: 'gpt-5',
        stats: { currentContextTokens: null, currentContextSource: 'unavailable', currentContextUpdatedAt: 200 },
      })
    )
  );
  assert.equal(asked.length, askedBeforeUnavailRefresh + 1);
  assert.deepEqual(
    drawn().sort(),
    ['10k', '20k'],
    'unavailable null-reading refresh keeps rows drawn without blinking'
  );
  assert.ok(document.querySelector('[data-category="context"] .session-rail-meter-held'));
  assert.equal(contextBox()?.getAttribute('data-refreshing'), 'true');
  await act(async () => {
    pending.shift().resolve({
      value: {
        sessionId: unavailSid,
        provider: 'openai',
        model: 'gpt-5',
        measurement: { tokens: null, source: 'unavailable', updatedAt: 200 },
        messages: { semantic: { system: { tokens: 10000 }, chat: { tokens: 30000 } } },
      },
    });
    await Promise.resolve();
  });
  assert.deepEqual(drawn().sort(), ['10k', '30k']);
  assert.equal(contextBox()?.getAttribute('data-refreshing'), null);

  // 2. Structured unavailable prefetch with an older timestamp must revalidate instead of settling as exact.
  await act(async () => root.render(null));
  const unavailPrefetchSid = 'unavailable-prefetch-ts';
  const askedBeforeUnavailPrefetch = asked.length;
  const releaseUnavailPrefetch = prefetchContextStatus(unavailPrefetchSid);
  t.after(releaseUnavailPrefetch);
  await act(async () => {
    pending.shift().resolve({
      value: {
        sessionId: unavailPrefetchSid,
        provider: 'openai',
        model: 'gpt-5',
        measurement: { tokens: null, source: 'unavailable', updatedAt: 100 },
        messages: { semantic: { system: { tokens: 10000 }, chat: { tokens: 20000 } } },
      },
    });
    await Promise.resolve();
  });
  await act(async () =>
    root.render(
      renderSection({
        sessionId: unavailPrefetchSid,
        provider: 'openai',
        model: 'gpt-5',
        stats: { currentContextTokens: null, currentContextSource: 'unavailable', currentContextUpdatedAt: 200 },
      })
    )
  );
  assert.equal(
    asked.length,
    askedBeforeUnavailPrefetch + 2,
    'older unavailable prefetch timestamp triggers a fresh IPC instead of consuming as exact'
  );
  assert.deepEqual(drawn().sort(), ['10k', '20k']);
  assert.equal(contextBox()?.getAttribute('data-refreshing'), 'true');
  await act(async () => {
    pending.shift().resolve({
      value: {
        sessionId: unavailPrefetchSid,
        provider: 'openai',
        model: 'gpt-5',
        measurement: { tokens: null, source: 'unavailable', updatedAt: 200 },
        messages: { semantic: { chat: { tokens: 35000 } } },
      },
    });
    await Promise.resolve();
  });
  assert.deepEqual(drawn(), ['35k']);
  assert.equal(contextBox()?.getAttribute('data-refreshing'), null);

  // 3. Second usage advance after a mismatched prefetch keeps compatible proportions drawn (no blink to 0 rows).
  await act(async () => root.render(null));
  const secondMoveSid = 'prefetch-second-advance';
  const releaseSecondMove = prefetchContextStatus(secondMoveSid);
  t.after(releaseSecondMove);
  await act(async () => {
    pending.shift().resolve({
      value: {
        sessionId: secondMoveSid,
        provider: 'openai',
        model: 'gpt-5',
        usedTokens: 40000,
        usedSource: 'last_api_request',
        measurement: { tokens: 40000, source: 'last_api_request', updatedAt: 100 },
        messages: { semantic: { system: { tokens: 10000 }, chat: { tokens: 30000 } } },
      },
    });
    await Promise.resolve();
  });
  await act(async () =>
    root.render(
      renderSection({
        sessionId: secondMoveSid,
        provider: 'openai',
        model: 'gpt-5',
        stats: { currentContextTokens: 45000, currentContextSource: 'last_api_request', currentContextUpdatedAt: 200 },
      })
    )
  );
  assert.equal(drawn().length, 2, 'first advance after mismatched prefetch draws provisional rows');
  assert.equal(contextBox()?.getAttribute('data-refreshing'), 'true');
  // Advance again before the 45k revalidation settles.
  await act(async () =>
    root.render(
      renderSection({
        sessionId: secondMoveSid,
        provider: 'openai',
        model: 'gpt-5',
        stats: { currentContextTokens: 50000, currentContextSource: 'last_api_request', currentContextUpdatedAt: 300 },
      })
    )
  );
  assert.deepEqual(
    drawn().sort(),
    ['13k', '38k'],
    'second advance before revalidation settles retains compatible proportions over the new 50k reading'
  );
  assert.equal(contextBox()?.getAttribute('data-refreshing'), 'true');
  // Drain superseded 45k request and settle 50k.
  pending.shift().resolve({ value: null });
  await act(async () => {
    pending.shift().resolve({
      value: {
        sessionId: secondMoveSid,
        provider: 'openai',
        model: 'gpt-5',
        usedTokens: 50000,
        usedSource: 'last_api_request',
        measurement: { tokens: 50000, source: 'last_api_request', updatedAt: 300 },
        messages: { semantic: { system: { tokens: 5000 }, chat: { tokens: 45000 } } },
      },
    });
    await Promise.resolve();
  });
  assert.deepEqual(drawn().sort(), ['45k', '5.0k']);
  assert.equal(contextBox()?.getAttribute('data-refreshing'), null);

  // 4. Catalog compactCount catch-up during an in-flight refresh never strands the refresh in aria-busy.
  await act(async () => root.render(null));
  const catchupSid = 'catalog-catchup-during-refresh';
  publishSessionGlances([{ id: catchupSid, title: 'C', preview: '', working: false, compactCount: 0 }]);
  await act(async () =>
    root.render(
      renderSection({
        sessionId: catchupSid,
        provider: 'openai',
        model: 'gpt-5',
        stats: { currentContextTokens: 40000, currentContextSource: 'last_api_request', currentContextUpdatedAt: 10 },
      })
    )
  );
  await act(async () => {
    pending.shift().resolve({
      value: {
        sessionId: catchupSid,
        provider: 'openai',
        model: 'gpt-5',
        usedTokens: 40000,
        usedSource: 'last_api_request',
        measurement: { tokens: 40000, source: 'last_api_request', updatedAt: 10 },
        compaction: { compactCount: 1 },
        messages: { semantic: { system: { tokens: 10000 }, chat: { tokens: 30000 } } },
      },
    });
    await Promise.resolve();
  });
  assert.equal(drawn().length, 2);
  // Advance to 50k while catalog epoch is still 0.
  await act(async () =>
    root.render(
      renderSection({
        sessionId: catchupSid,
        provider: 'openai',
        model: 'gpt-5',
        stats: { currentContextTokens: 50000, currentContextSource: 'last_api_request', currentContextUpdatedAt: 20 },
      })
    )
  );
  assert.equal(pending.length, 1);
  assert.equal(contextBox()?.getAttribute('aria-busy'), 'true');
  // Catalog catches up to compactCount 1 (already reflected in effective observed epoch 1) while 50k IPC is in flight:
  // the in-flight 50k IPC is preserved without detaching or stranding, and rejecting it clears rows and aria-busy.
  await act(async () => {
    publishSessionGlances([{ id: catchupSid, title: 'C', preview: '', working: false, compactCount: 1 }]);
  });
  assert.equal(pending.length, 1, 'catalog catch-up to an already-observed epoch preserves the in-flight refresh IPC');
  await act(async () => {
    pending.shift().reject(new Error('in-flight 50k failed'));
    await Promise.resolve();
  });
  assert.equal(drawn().length, 0, 'failed refresh clears stale rows');
  assert.equal(contextBox()?.getAttribute('aria-busy'), null, 'failed refresh never stays stranded in aria-busy');

  // 5. Ordinary direct IPC reply identity: older reply is not cached as an exact hit; wrong-route reply does not stick busy.
  await act(async () => root.render(null));
  const replyIdSid = 'direct-reply-identity';
  await act(async () =>
    root.render(
      renderSection({
        sessionId: replyIdSid,
        provider: 'openai',
        model: 'gpt-5',
        stats: { currentContextTokens: 50000, currentContextSource: 'last_api_request', currentContextUpdatedAt: 3 },
      })
    )
  );
  // Backend replies with an older 45k@2 measurement on the same route.
  await act(async () => {
    pending.shift().resolve({
      value: {
        sessionId: replyIdSid,
        provider: 'openai',
        model: 'gpt-5',
        usedTokens: 45000,
        usedSource: 'last_api_request',
        measurement: { tokens: 45000, source: 'last_api_request', updatedAt: 2 },
        messages: { semantic: { system: { tokens: 15000 }, chat: { tokens: 30000 } } },
      },
    });
    await Promise.resolve();
  });
  assert.equal(drawn().length, 2);
  assert.equal(contextBox()?.getAttribute('aria-busy'), null, 'no fictitious loading state after IPC settles');
  // Remounting at 50k@3 must NOT treat 45k@2 as an exact cache hit: it refreshes provisionally.
  await act(async () => root.render(null));
  await act(async () =>
    root.render(
      renderSection({
        sessionId: replyIdSid,
        provider: 'openai',
        model: 'gpt-5',
        stats: { currentContextTokens: 50000, currentContextSource: 'last_api_request', currentContextUpdatedAt: 3 },
      })
    )
  );
  assert.equal(
    contextBox()?.getAttribute('data-refreshing'),
    'true',
    '45k@2 reply kept its own identity and is not treated as an exact hit for 50k@3'
  );
  // Now backend returns a wrong-route reply: rows clear and aria-busy clears without looping.
  const askedBeforeWrongRoute = asked.length;
  await act(async () => {
    pending.shift().resolve({
      value: {
        sessionId: replyIdSid,
        provider: 'anthropic',
        model: 'claude-4',
        usedTokens: 50000,
        usedSource: 'last_api_request',
        measurement: { tokens: 50000, source: 'last_api_request', updatedAt: 3 },
        messages: { semantic: { chat: { tokens: 50000 } } },
      },
    });
    await Promise.resolve();
  });
  assert.equal(drawn().length, 0, 'wrong-route direct reply is never drawn');
  assert.equal(
    contextBox()?.getAttribute('aria-busy'),
    null,
    'wrong-route direct reply does not leave aria-busy stuck'
  );
  assert.equal(asked.length, askedBeforeWrongRoute, 'wrong-route reply does not trigger an infinite retry loop');

  // 6. Header remembered usage (contextMetrics) uses effective sessionProvider/sessionModel and fences compaction.
  const headerSid = 'header-remembered-compaction-fence';
  publishSessionGlances([{ id: headerSid, title: 'H', preview: '', working: false, compactCount: 0 }]);
  const recorded = contextMetrics({
    sessionId: headerSid,
    contextTokens: 200000,
    provider: 'fallback',
    model: 'other',
    sessionProvider: 'openai',
    sessionModel: 'gpt-5',
    stats: { currentContextTokens: 150000, currentContextSource: 'last_api_request' },
  });
  assert.equal(recorded.used, 150000);
  const bridged = contextMetrics({
    sessionId: headerSid,
    contextTokens: 200000,
    provider: 'fallback',
    model: 'other',
    sessionProvider: 'openai',
    sessionModel: 'gpt-5',
  });
  assert.equal(bridged.used, 150000, 'stats-less frame on the same effective route restores remembered usage');
  const otherRoute = contextMetrics({
    sessionId: headerSid,
    contextTokens: 200000,
    provider: 'fallback',
    model: 'other',
    sessionProvider: 'anthropic',
    sessionModel: 'claude-4',
  });
  assert.equal(
    otherRoute.used,
    null,
    'stats-less frame on a different sessionProvider/sessionModel does not reuse old total'
  );
  publishSessionGlances([{ id: headerSid, title: 'H', preview: '', working: false, compactCount: 1 }]);
  // Even if the mounted rail re-renders with the unchanged pre-compaction stats right after epoch advance,
  // a subsequent stats-less frame must not restore the invalidated 150k total.
  contextMetrics({
    sessionId: headerSid,
    contextTokens: 200000,
    provider: 'fallback',
    model: 'other',
    sessionProvider: 'openai',
    sessionModel: 'gpt-5',
    stats: { currentContextTokens: 150000, currentContextSource: 'last_api_request' },
  });
  const afterCompact = contextMetrics({
    sessionId: headerSid,
    contextTokens: 200000,
    provider: 'fallback',
    model: 'other',
    sessionProvider: 'openai',
    sessionModel: 'gpt-5',
  });
  assert.equal(
    afterCompact.used,
    null,
    'unchanged pre-compaction rerender after epoch advance does not re-arm invalidated total'
  );
  contextMetrics({
    sessionId: headerSid,
    contextTokens: 200000,
    provider: 'fallback',
    model: 'other',
    sessionProvider: 'openai',
    sessionModel: 'gpt-5',
    stats: { currentContextTokens: 25000, currentContextSource: 'last_api_request' },
  });
  const bridgedPostCompact = contextMetrics({
    sessionId: headerSid,
    contextTokens: 200000,
    provider: 'fallback',
    model: 'other',
    sessionProvider: 'openai',
    sessionModel: 'gpt-5',
  });
  assert.equal(
    bridgedPostCompact.used,
    25000,
    'a genuinely new post-compaction measurement bridges subsequent stats-less frames'
  );
});

test('Context isolates prefetched replies per generation, keeps compaction fences monotonic, avoids split-pane catch-up stranding, and preserves targeted dispatch timestamps', async (t) => {
  const { ContextSection, contextRouteKey, prefetchContextStatus } = await import('./session-rail-info.tsx');
  const { publishSessionGlances } = await import('./session-glance-store.ts');
  t.after(() => publishSessionGlances([]));
  const asked = [];
  const pending = [];
  const renderSection = (snapshot, key = undefined) =>
    React.createElement(ContextSection, {
      key,
      open: true,
      onToggle() {},
      snapshot: { contextTokens: 200000, ...snapshot },
      onViewDetails() {},
    });
  const { document, root } = await mount(t, null, {
    invokeCapability: (request) => {
      if (request?.capability !== 'contextStatus') return Promise.resolve({ value: null });
      asked.push(request);
      return new Promise((resolve, reject) => pending.push({ resolve, reject }));
    },
  });
  const partKeys = (container = document) =>
    [...container.querySelectorAll('[data-category="context"] .session-rail-part')].map((row) =>
      row.getAttribute('data-context-key')
    );

  // 1. Two owners share a route-A prefetch; one pane switches to route B and writes a route-less direct reply.
  // The second route-A pane must adopt its own generation's Messages reply, never route B's System reply.
  const genSid = 'prefetch-generation-isolation';
  const ownerA1 = {};
  const ownerA2 = {};
  const routeA = contextRouteKey('openai', 'gpt-5');
  const releaseA1 = prefetchContextStatus(genSid, 40000, {
    source: 'last_api_request',
    updatedAt: 100,
    routeKey: routeA,
    owner: ownerA1,
  });
  const releaseA2 = prefetchContextStatus(genSid, 40000, {
    source: 'last_api_request',
    updatedAt: 100,
    routeKey: routeA,
    owner: ownerA2,
  });
  t.after(releaseA1);
  t.after(releaseA2);
  await act(async () => {
    pending.shift().resolve({
      value: {
        sessionId: genSid,
        provider: 'openai',
        model: 'gpt-5',
        usedTokens: 40000,
        usedSource: 'last_api_request',
        measurement: { tokens: 40000, source: 'last_api_request', updatedAt: 100 },
        messages: { semantic: { chat: { tokens: 40000 } } },
      },
    });
    await Promise.resolve();
  });
  // Pane 1 mounts on route B and receives a direct reply omitting provider/model (System only).
  await act(async () =>
    root.render(
      renderSection(
        {
          sessionId: genSid,
          provider: 'anthropic',
          model: 'claude-4',
          stats: {
            currentContextTokens: 40000,
            currentContextSource: 'last_api_request',
            currentContextUpdatedAt: 100,
          },
        },
        'pane-b'
      )
    )
  );
  await act(async () => {
    pending.shift().resolve({
      value: {
        messages: { semantic: { system: { tokens: 40000 } } },
      },
    });
    await Promise.resolve();
  });
  assert.deepEqual(partKeys(), ['system']);
  // Pane 2 now mounts on route A and adopts the route-A prefetch without issuing a correcting IPC.
  const askedBeforePaneA = asked.length;
  await act(async () =>
    root.render(
      renderSection(
        {
          sessionId: genSid,
          provider: 'openai',
          model: 'gpt-5',
          stats: {
            currentContextTokens: 40000,
            currentContextSource: 'last_api_request',
            currentContextUpdatedAt: 100,
          },
        },
        'pane-a'
      )
    )
  );
  assert.equal(
    asked.length,
    askedBeforePaneA,
    'second route-A pane consumes its own generation prefetch with 0 extra IPCs'
  );
  assert.deepEqual(partKeys(), ['messages'], 'second route-A pane draws route A Messages, never route B System');

  // 2. Observed status compaction epoch never moves backward while catalog epoch lags behind.
  await act(async () => root.render(null));
  const monoSid = 'monotonic-observed-epoch';
  publishSessionGlances([{ id: monoSid, title: 'M', preview: '', working: false, compactCount: 0 }]);
  await act(async () =>
    root.render(
      renderSection({
        sessionId: monoSid,
        provider: 'openai',
        model: 'gpt-5',
        stats: { currentContextTokens: 40000, currentContextSource: 'last_api_request', currentContextUpdatedAt: 10 },
      })
    )
  );
  await act(async () => {
    pending.shift().resolve({
      value: {
        sessionId: monoSid,
        provider: 'openai',
        model: 'gpt-5',
        usedTokens: 40000,
        usedSource: 'last_api_request',
        compaction: { compactCount: 1 },
        messages: { semantic: { chat: { tokens: 40000 } } },
      },
    });
    await Promise.resolve();
  });
  assert.deepEqual(partKeys(), ['messages']);
  await act(async () =>
    root.render(
      renderSection({
        sessionId: monoSid,
        provider: 'openai',
        model: 'gpt-5',
        stats: { currentContextTokens: 50000, currentContextSource: 'last_api_request', currentContextUpdatedAt: 20 },
      })
    )
  );
  // Stale epoch-0 reply arrives while catalog is still 0: must be rejected, never replacing epoch-1 proportions.
  await act(async () => {
    pending.shift().resolve({
      value: {
        sessionId: monoSid,
        provider: 'openai',
        model: 'gpt-5',
        usedTokens: 50000,
        usedSource: 'last_api_request',
        compaction: { compactCount: 0 },
        messages: { semantic: { system: { tokens: 50000 } } },
      },
    });
    await Promise.resolve();
  });
  assert.deepEqual(partKeys(), [], 'stale epoch-0 reply is rejected after observing epoch 1');
  assert.equal(
    document.querySelector('[data-category="context"] .session-rail-context')?.getAttribute('aria-busy'),
    null
  );

  // 3. Live null -> 40k -> null before the 40k IPC settles never resurrects the first post-compaction estimate.
  await act(async () => root.render(null));
  const doubleCompactSid = 'double-compact-numeric-to-null';
  await act(async () =>
    root.render(
      renderSection({
        sessionId: doubleCompactSid,
        stats: { currentContextTokens: null, currentContextSource: 'pending' },
      })
    )
  );
  await act(async () => {
    pending.shift().resolve({
      value: {
        usedTokens: 12000,
        usedSource: 'post_compact',
        messages: { semantic: { system: { tokens: 12000 } } },
      },
    });
    await Promise.resolve();
  });
  assert.deepEqual(partKeys(), ['system']);
  // Turn advances to 40k (IPC stays pending), then compacts again back to null before 40k settles.
  await act(async () =>
    root.render(
      renderSection({
        sessionId: doubleCompactSid,
        stats: { currentContextTokens: 40000, currentContextSource: 'last_api_request' },
      })
    )
  );
  await act(async () =>
    root.render(
      renderSection({
        sessionId: doubleCompactSid,
        stats: { currentContextTokens: null, currentContextSource: 'pending' },
      })
    )
  );
  assert.deepEqual(
    partKeys(),
    [],
    'crossing 40k -> null before 40k settles does not resurrect the first post-compact estimate'
  );
  assert.equal(
    document.querySelector('[data-category="context"] .session-rail-context')?.getAttribute('aria-busy'),
    'true'
  );
  // Drain superseded 40k IPC and settle the second post-compact IPC.
  pending.shift().resolve({
    value: {
      usedTokens: 40000,
      usedSource: 'last_api_request',
      messages: { semantic: { system: { tokens: 40000 } } },
    },
  });
  await act(async () => {
    pending.shift().resolve({
      value: {
        usedTokens: 8000,
        usedSource: 'post_compact',
        messages: { semantic: { chat: { tokens: 8000 } } },
      },
    });
    await Promise.resolve();
  });
  assert.deepEqual(partKeys(), ['messages']);
  assert.equal(
    document.querySelector('[data-category="context"] .session-rail-context')?.getAttribute('aria-busy'),
    null
  );

  // 4. Split-pane catalog catch-up adopts sibling's exact cache entry instead of stranding a provisional read.
  await act(async () => root.render(null));
  const splitCatchupSid = 'split-pane-catchup-adopt';
  publishSessionGlances([{ id: splitCatchupSid, title: 'S', preview: '', working: false, compactCount: 0 }]);
  const releaseSplitPrefetch = prefetchContextStatus(splitCatchupSid, 40000, {
    source: 'last_api_request',
    updatedAt: 1,
    routeKey: routeA,
    owner: {},
  });
  t.after(releaseSplitPrefetch);
  await act(async () => {
    pending.shift().resolve({
      value: {
        sessionId: splitCatchupSid,
        provider: 'openai',
        model: 'gpt-5',
        usedTokens: 40000,
        usedSource: 'last_api_request',
        measurement: { tokens: 40000, source: 'last_api_request', updatedAt: 1 },
        compaction: { compactCount: 1 },
        messages: { semantic: { system: { tokens: 40000 } } },
      },
    });
    await Promise.resolve();
  });
  const splitSnapshot = {
    sessionId: splitCatchupSid,
    provider: 'openai',
    model: 'gpt-5',
    stats: { currentContextTokens: 50000, currentContextSource: 'last_api_request', currentContextUpdatedAt: 2 },
  };
  await act(async () =>
    root.render(
      React.createElement(
        React.Fragment,
        null,
        React.createElement('div', { id: 'split-pane-1' }, renderSection(splitSnapshot, 'sp-1')),
        React.createElement('div', { id: 'split-pane-2' }, renderSection(splitSnapshot, 'sp-2'))
      )
    )
  );
  const pane1El = () => document.getElementById('split-pane-1');
  const pane2El = () => document.getElementById('split-pane-2');
  assert.deepEqual(partKeys(pane1El()), ['system'], 'pane 1 starts with provisional prefetch fallback');
  assert.equal(pane1El().querySelector('.session-rail-context')?.getAttribute('aria-busy'), 'true');
  // Pane 2 settles exact 50k@2 Messages into cache while pane 1's IPC is still pending.
  const pane1Pending = pending.shift();
  const pane2Pending = pending.shift();
  await act(async () => {
    pane2Pending.resolve({
      value: {
        sessionId: splitCatchupSid,
        provider: 'openai',
        model: 'gpt-5',
        usedTokens: 50000,
        usedSource: 'last_api_request',
        measurement: { tokens: 50000, source: 'last_api_request', updatedAt: 2 },
        compaction: { compactCount: 1 },
        messages: { semantic: { chat: { tokens: 50000 } } },
      },
    });
    await Promise.resolve();
  });
  assert.deepEqual(partKeys(pane2El()), ['messages']);
  // Catalog catches up to compactCount 1, then pane 1's detached IPC completes.
  await act(async () => {
    publishSessionGlances([{ id: splitCatchupSid, title: 'S', preview: '', working: false, compactCount: 1 }]);
  });
  await act(async () => {
    pane1Pending.resolve({
      value: {
        sessionId: splitCatchupSid,
        provider: 'openai',
        model: 'gpt-5',
        usedTokens: 50000,
        usedSource: 'last_api_request',
        measurement: { tokens: 50000, source: 'last_api_request', updatedAt: 2 },
        compaction: { compactCount: 1 },
        messages: { semantic: { chat: { tokens: 50000 } } },
      },
    });
    await Promise.resolve();
  });
  assert.deepEqual(partKeys(pane1El()), ['messages'], 'pane 1 adopts sibling exact cache on catalog catch-up');
  assert.equal(
    pane1El().querySelector('.session-rail-context')?.getAttribute('aria-busy'),
    null,
    'pane 1 is not stranded in aria-busy after catch-up'
  );

  // 5. Targeted prefetch preserves dispatch updatedAt/source even when the reply omits measurement metadata.
  await act(async () => root.render(null));
  const dispatchTsSid = 'targeted-prefetch-dispatch-ts';
  const askedBeforeDispatchTs = asked.length;
  const releaseDispatchTs = prefetchContextStatus(dispatchTsSid, 40000, {
    source: 'last_api_request',
    updatedAt: 100,
    routeKey: routeA,
    owner: {},
  });
  t.after(releaseDispatchTs);
  await act(async () => {
    pending.shift().resolve({
      value: {
        sessionId: dispatchTsSid,
        provider: 'openai',
        model: 'gpt-5',
        usedTokens: 40000,
        usedSource: 'last_api_request',
        messages: { semantic: { system: { tokens: 40000 } } },
      },
    });
    await Promise.resolve();
  });
  await act(async () =>
    root.render(
      renderSection({
        sessionId: dispatchTsSid,
        provider: 'openai',
        model: 'gpt-5',
        stats: { currentContextTokens: 40000, currentContextSource: 'last_api_request', currentContextUpdatedAt: 200 },
      })
    )
  );
  assert.equal(
    asked.length,
    askedBeforeDispatchTs + 2,
    'targeted 40k@100 reply omitting updatedAt is not consumed as exact for 40k@200'
  );
  assert.equal(
    document.querySelector('[data-category="context"] .session-rail-context')?.getAttribute('data-refreshing'),
    'true'
  );
  await act(async () => {
    pending.shift().resolve({
      value: {
        sessionId: dispatchTsSid,
        provider: 'openai',
        model: 'gpt-5',
        usedTokens: 40000,
        usedSource: 'last_api_request',
        measurement: { tokens: 40000, source: 'last_api_request', updatedAt: 200 },
        messages: { semantic: { chat: { tokens: 40000 } } },
      },
    });
    await Promise.resolve();
  });
  assert.deepEqual(partKeys(), ['messages']);
  assert.equal(
    document.querySelector('[data-category="context"] .session-rail-context')?.getAttribute('data-refreshing'),
    null
  );

  // 6. Foreign-session prefetch reply never poisons a session's compaction fence.
  await act(async () => root.render(null));
  const foreignSid = 'foreign-epoch-poison-guard';
  const releaseForeign = prefetchContextStatus(foreignSid, 40000, {
    source: 'last_api_request',
    routeKey: routeA,
    owner: {},
  });
  await act(async () => {
    pending.shift().resolve({
      value: {
        sessionId: 'different-session-id',
        provider: 'openai',
        model: 'gpt-5',
        usedTokens: 40000,
        usedSource: 'last_api_request',
        compaction: { compactCount: 99 },
        messages: { semantic: { system: { tokens: 40000 } } },
      },
    });
    await Promise.resolve();
  });
  releaseForeign();
  await act(async () =>
    root.render(
      renderSection({
        sessionId: foreignSid,
        provider: 'openai',
        model: 'gpt-5',
        stats: { currentContextTokens: 40000, currentContextSource: 'last_api_request' },
      })
    )
  );
  await act(async () => {
    pending.shift().resolve({
      value: {
        sessionId: foreignSid,
        provider: 'openai',
        model: 'gpt-5',
        usedTokens: 40000,
        usedSource: 'last_api_request',
        compaction: { compactCount: 1 },
        messages: { semantic: { chat: { tokens: 40000 } } },
      },
    });
    await Promise.resolve();
  });
  assert.deepEqual(partKeys(), ['messages'], 'valid epoch-1 reply is accepted after ignoring foreign epoch-99 reply');

  // 7. Observed compaction epoch is reactive across sibling panes and stays pinned under eviction.
  await act(async () => root.render(null));
  const reactiveEpochSid = 'reactive-observed-epoch-split';
  publishSessionGlances([{ id: reactiveEpochSid, title: 'R', preview: '', working: false, compactCount: 0 }]);
  await act(async () =>
    root.render(
      React.createElement(
        React.Fragment,
        null,
        React.createElement(
          'div',
          { id: 'obs-pane-1' },
          renderSection(
            {
              sessionId: reactiveEpochSid,
              provider: 'openai',
              model: 'gpt-5',
              stats: {
                currentContextTokens: 40000,
                currentContextSource: 'last_api_request',
                currentContextUpdatedAt: 1,
              },
            },
            'obs-1'
          )
        ),
        React.createElement(
          'div',
          { id: 'obs-pane-2' },
          renderSection(
            {
              sessionId: reactiveEpochSid,
              provider: 'openai',
              model: 'gpt-5',
              stats: {
                currentContextTokens: 40000,
                currentContextSource: 'last_api_request',
                currentContextUpdatedAt: 1,
              },
            },
            'obs-2'
          )
        )
      )
    )
  );
  const obsPane1 = () => document.getElementById('obs-pane-1');
  const obsPane2 = () => document.getElementById('obs-pane-2');
  const obsReq1 = pending.shift();
  const obsReq2 = pending.shift();
  await act(async () => {
    obsReq1.resolve({
      value: {
        sessionId: reactiveEpochSid,
        provider: 'openai',
        model: 'gpt-5',
        usedTokens: 40000,
        usedSource: 'last_api_request',
        measurement: { tokens: 40000, source: 'last_api_request', updatedAt: 1 },
        compaction: { compactCount: 0 },
        messages: { semantic: { system: { tokens: 40000 } } },
      },
    });
    await Promise.resolve();
  });
  assert.deepEqual(partKeys(obsPane1()), ['system']);
  // Sibling pane receives epoch 1 while catalog stays at 0: pane 1 must update reactively and not stay on epoch-0 System.
  await act(async () => {
    obsReq2.resolve({
      value: {
        sessionId: reactiveEpochSid,
        provider: 'openai',
        model: 'gpt-5',
        usedTokens: 40000,
        usedSource: 'last_api_request',
        measurement: { tokens: 40000, source: 'last_api_request', updatedAt: 1 },
        compaction: { compactCount: 1 },
        messages: { semantic: { chat: { tokens: 40000 } } },
      },
    });
    await Promise.resolve();
  });
  assert.deepEqual(partKeys(obsPane2()), ['messages']);
  assert.deepEqual(
    partKeys(obsPane1()),
    ['messages'],
    'sibling pane reactively adopts epoch-1 status without waiting for catalog'
  );
  // Advance 135 other sessions in the catalog to exercise eviction; active session must retain its observed epoch-1 fence.
  const churnGlances = [{ id: reactiveEpochSid, title: 'R', preview: '', working: false, compactCount: 0 }];
  for (let i = 0; i < 135; i += 1) {
    churnGlances.push({ id: `evict-churn-${i}`, title: 'X', preview: '', working: false, compactCount: 1 });
  }
  await act(async () => {
    publishSessionGlances(churnGlances);
  });
  await act(async () =>
    root.render(
      renderSection({
        sessionId: reactiveEpochSid,
        provider: 'openai',
        model: 'gpt-5',
        stats: { currentContextTokens: 50000, currentContextSource: 'last_api_request', currentContextUpdatedAt: 2 },
      })
    )
  );
  await act(async () => {
    pending.shift().resolve({
      value: {
        sessionId: reactiveEpochSid,
        provider: 'openai',
        model: 'gpt-5',
        usedTokens: 50000,
        usedSource: 'last_api_request',
        measurement: { tokens: 50000, source: 'last_api_request', updatedAt: 2 },
        compaction: { compactCount: 0 },
        messages: { semantic: { system: { tokens: 50000 } } },
      },
    });
    await Promise.resolve();
  });
  assert.deepEqual(
    partKeys(),
    [],
    'active session retains its observed epoch fence even after >128 other sessions advance'
  );

  // 8. Concurrent route-specific prefetch leases settle independently without clobbering each other.
  await act(async () => root.render(null));
  const { hasDrawableContextStatus, onContextStatusPrefetchSettled } = await import('./session-rail-info.tsx');
  const dualRouteSid = 'concurrent-dual-route-prefetch';
  const routeB = contextRouteKey('anthropic', 'claude-4');
  const relRouteA = prefetchContextStatus(dualRouteSid, 40000, {
    source: 'last_api_request',
    routeKey: routeA,
    owner: {},
  });
  const relRouteB = prefetchContextStatus(dualRouteSid, 40000, {
    source: 'last_api_request',
    routeKey: routeB,
    owner: {},
  });
  t.after(relRouteA);
  t.after(relRouteB);
  let settledA = 0;
  let settledB = 0;
  onContextStatusPrefetchSettled(
    dualRouteSid,
    (reason) => {
      if (reason === 'settled') settledA += 1;
    },
    40000,
    { source: 'last_api_request', routeKey: routeA }
  );
  onContextStatusPrefetchSettled(
    dualRouteSid,
    (reason) => {
      if (reason === 'settled') settledB += 1;
    },
    40000,
    { source: 'last_api_request', routeKey: routeB }
  );
  const reqA = pending.shift();
  const reqB = pending.shift();
  await act(async () => {
    reqA.resolve({
      value: {
        sessionId: dualRouteSid,
        provider: 'openai',
        model: 'gpt-5',
        usedTokens: 40000,
        usedSource: 'last_api_request',
        messages: { semantic: { chat: { tokens: 40000 } } },
      },
    });
    await Promise.resolve();
  });
  assert.equal(settledA, 1);
  assert.equal(settledB, 0);
  assert.equal(hasDrawableContextStatus(dualRouteSid, 40000, { source: 'last_api_request', routeKey: routeA }), true);
  assert.equal(hasDrawableContextStatus(dualRouteSid, 40000, { source: 'last_api_request', routeKey: routeB }), false);
  await act(async () => {
    reqB.resolve({
      value: {
        sessionId: dualRouteSid,
        provider: 'anthropic',
        model: 'claude-4',
        usedTokens: 40000,
        usedSource: 'last_api_request',
        messages: { semantic: { system: { tokens: 40000 } } },
      },
    });
    await Promise.resolve();
  });
  assert.equal(settledB, 1);
  assert.equal(hasDrawableContextStatus(dualRouteSid, 40000, { source: 'last_api_request', routeKey: routeB }), true);

  // 9. Mounted ContextUsageIndicator clears stale remembered total reactively on epoch advance,
  // and replaying an older timestamp does not re-arm the invalidated cache.
  const { ContextUsageIndicator, contextMetrics } = await import('./transcript-status.tsx');
  const indicatorSid = 'indicator-reactive-epoch-and-ts';
  publishSessionGlances([{ id: indicatorSid, title: 'I', preview: '', working: false, compactCount: 0 }]);
  contextMetrics({
    sessionId: indicatorSid,
    contextTokens: 200000,
    sessionProvider: 'openai',
    sessionModel: 'gpt-5',
    stats: { currentContextTokens: 40000, currentContextSource: 'last_api_request', currentContextUpdatedAt: 20 },
  });
  await act(async () =>
    root.render(
      React.createElement(ContextUsageIndicator, {
        snapshot: {
          sessionId: indicatorSid,
          contextTokens: 200000,
          sessionProvider: 'openai',
          sessionModel: 'gpt-5',
        },
      })
    )
  );
  assert.equal(
    document.querySelector('.session-context-indicator .context-usage-value')?.getAttribute('stroke-dasharray'),
    '20 100',
    'stats-less indicator bridges 40k/200k (20%) before compaction'
  );
  await act(async () => {
    publishSessionGlances([{ id: indicatorSid, title: 'I', preview: '', working: false, compactCount: 1 }]);
  });
  assert.equal(
    document.querySelector('.session-context-indicator .context-usage-value')?.getAttribute('stroke-dasharray'),
    '0 100',
    'mounted stats-less ContextUsageIndicator reactively clears stale percentage on epoch advance'
  );
  // Replaying an older timestamp (30k@10 < invalidated 40k@20) must not re-arm remembered header usage,
  // even after an intervening undated pending frame.
  contextMetrics({
    sessionId: indicatorSid,
    contextTokens: 200000,
    sessionProvider: 'openai',
    sessionModel: 'gpt-5',
    stats: { currentContextTokens: null, currentContextSource: 'pending' },
  });
  contextMetrics({
    sessionId: indicatorSid,
    contextTokens: 200000,
    sessionProvider: 'openai',
    sessionModel: 'gpt-5',
    stats: { currentContextTokens: 30000, currentContextSource: 'last_api_request', currentContextUpdatedAt: 10 },
  });
  const afterOlderReplay = contextMetrics({
    sessionId: indicatorSid,
    contextTokens: 200000,
    sessionProvider: 'openai',
    sessionModel: 'gpt-5',
  });
  assert.equal(
    afterOlderReplay.used,
    null,
    'older timestamp replay after an undated pending frame still does not re-arm remembered header usage'
  );
  contextMetrics({
    sessionId: indicatorSid,
    contextTokens: 200000,
    sessionProvider: 'openai',
    sessionModel: 'gpt-5',
    stats: { currentContextTokens: 25000, currentContextSource: 'last_api_request', currentContextUpdatedAt: 30 },
  });
  const afterNewerPostCompact = contextMetrics({
    sessionId: indicatorSid,
    contextTokens: 200000,
    sessionProvider: 'openai',
    sessionModel: 'gpt-5',
  });
  assert.equal(afterNewerPostCompact.used, 25000, 'newer post-compaction timestamp updates remembered header usage');

  // 10. Zero-token measured status against a pending lane still draws its rows and estimated head,
  // but never exact-matches a positive numeric target reading.
  await act(async () => root.render(null));
  const zeroMeasuredSid = 'zero-measured-pending-lane';
  await act(async () =>
    root.render(
      renderSection({
        sessionId: zeroMeasuredSid,
        stats: { currentContextTokens: null, currentContextSource: 'pending' },
      })
    )
  );
  await act(async () => {
    pending.shift().resolve({
      value: {
        sessionId: zeroMeasuredSid,
        usedTokens: 0,
        usedSource: 'last_api_request',
        measurement: { tokens: 0, source: 'last_api_request', updatedAt: 50 },
        messages: { semantic: { system: { tokens: 10000 } } },
      },
    });
    await Promise.resolve();
  });
  assert.deepEqual(partKeys(), ['system'], 'zero-token measured status draws its rows over a pending lane');
  assert.match(
    document.querySelector('[data-category="context"]')?.textContent ?? '',
    /10k \/ 200k/,
    'zero-token measured status draws estimated head instead of blanking to —'
  );
  await act(async () => root.render(null));
  const zeroExactSid = 'zero-measured-no-positive-exact';
  const askedBeforeZeroExact = asked.length;
  const relZeroExact = prefetchContextStatus(zeroExactSid, 40000, {
    source: 'last_api_request',
    updatedAt: 50,
    owner: {},
  });
  t.after(relZeroExact);
  await act(async () => {
    pending.shift().resolve({
      value: {
        sessionId: zeroExactSid,
        usedTokens: 0,
        usedSource: 'last_api_request',
        measurement: { tokens: 0, source: 'last_api_request', updatedAt: 50 },
        messages: { semantic: { system: { tokens: 10000 } } },
      },
    });
    await Promise.resolve();
  });
  assert.equal(
    hasDrawableContextStatus(zeroExactSid, 40000, { source: 'last_api_request', updatedAt: 50 }),
    false,
    'zero-token measured reply dispatched for 40k does not exact-match 40k'
  );
  await act(async () =>
    root.render(
      renderSection({
        sessionId: zeroExactSid,
        stats: { currentContextTokens: 40000, currentContextSource: 'last_api_request', currentContextUpdatedAt: 50 },
      })
    )
  );
  assert.equal(
    asked.length,
    askedBeforeZeroExact + 2,
    'mounting at 40k dispatches a fresh IPC instead of treating 0-token measurement as exact'
  );
  await act(async () => {
    pending.shift().resolve({
      value: {
        sessionId: zeroExactSid,
        usedTokens: 40000,
        usedSource: 'last_api_request',
        measurement: { tokens: 40000, source: 'last_api_request', updatedAt: 50 },
        messages: { semantic: { chat: { tokens: 40000 } } },
      },
    });
    await Promise.resolve();
  });
  assert.deepEqual(partKeys(), ['messages']);

  // 11. Prefetch reply carrying a newer compaction epoch never self-evicts its own in-flight entry or waiters.
  await act(async () => root.render(null));
  const selfEpochSid = 'prefetch-newer-epoch-no-self-evict';
  publishSessionGlances([{ id: selfEpochSid, title: 'S', preview: '', working: false, compactCount: 0 }]);
  const askedBeforeSelfEpoch = asked.length;
  const relSelfEpoch = prefetchContextStatus(selfEpochSid, 40000, {
    source: 'last_api_request',
    routeKey: routeA,
    owner: {},
  });
  const selfEpochReasons = [];
  onContextStatusPrefetchSettled(
    selfEpochSid,
    (reason) => {
      selfEpochReasons.push(reason);
    },
    40000,
    { source: 'last_api_request', routeKey: routeA }
  );
  await act(async () => {
    pending.shift().resolve({
      value: {
        sessionId: selfEpochSid,
        provider: 'openai',
        model: 'gpt-5',
        usedTokens: 40000,
        usedSource: 'last_api_request',
        compaction: { compactCount: 1 },
        messages: { semantic: { chat: { tokens: 40000 } } },
      },
    });
    await Promise.resolve();
  });
  assert.deepEqual(
    selfEpochReasons,
    ['settled'],
    'newer-epoch reply settles its own waiter instead of self-cancelling'
  );
  assert.equal(
    hasDrawableContextStatus(selfEpochSid, 40000, { source: 'last_api_request', routeKey: routeA }),
    true,
    'newer-epoch reply remains drawable in prefetched cache'
  );
  await act(async () =>
    root.render(
      renderSection({
        sessionId: selfEpochSid,
        provider: 'openai',
        model: 'gpt-5',
        stats: { currentContextTokens: 40000, currentContextSource: 'last_api_request' },
      })
    )
  );
  assert.equal(asked.length, askedBeforeSelfEpoch + 1, 'mounting consumes the newer-epoch prefetch with 1 IPC total');
  assert.deepEqual(partKeys(), ['messages']);
  relSelfEpoch();

  // 12. Distinct targeted prefetches never share an untargeted cold request or settle each other's waiters.
  await act(async () => root.render(null));
  const { isContextStatusPrefetchSettled } = await import('./session-rail-info.tsx');
  const coldIsoSid = 'cold-untargeted-target-isolation';
  const relColdUntargeted = prefetchContextStatus(coldIsoSid, undefined, { owner: {} });
  const relColdTargetA = prefetchContextStatus(coldIsoSid, 40000, {
    source: 'last_api_request',
    routeKey: routeA,
    owner: {},
  });
  const relColdTargetB = prefetchContextStatus(coldIsoSid, 50000, {
    source: 'last_api_request',
    routeKey: routeB,
    owner: {},
  });
  t.after(() => {
    relColdUntargeted();
    relColdTargetA();
    relColdTargetB();
  });
  let coldSettledA = 0;
  let coldSettledB = 0;
  onContextStatusPrefetchSettled(
    coldIsoSid,
    (reason) => {
      if (reason === 'settled') coldSettledA += 1;
    },
    40000,
    { source: 'last_api_request', routeKey: routeA }
  );
  onContextStatusPrefetchSettled(
    coldIsoSid,
    (reason) => {
      if (reason === 'settled') coldSettledB += 1;
    },
    50000,
    { source: 'last_api_request', routeKey: routeB }
  );
  const coldReq0 = pending.shift();
  const coldReqA = pending.shift();
  const coldReqB = pending.shift();
  await act(async () => {
    coldReq0.resolve({
      value: {
        sessionId: coldIsoSid,
        provider: 'openai',
        model: 'gpt-5',
        usedTokens: 40000,
        usedSource: 'last_api_request',
        messages: { semantic: { system: { tokens: 40000 } } },
      },
    });
    coldReqA.resolve({
      value: {
        sessionId: coldIsoSid,
        provider: 'openai',
        model: 'gpt-5',
        usedTokens: 40000,
        usedSource: 'last_api_request',
        messages: { semantic: { system: { tokens: 40000 } } },
      },
    });
    await Promise.resolve();
  });
  assert.equal(coldSettledA, 1, 'target A waiter settles when target A resolves');
  assert.equal(coldSettledB, 0, 'target B waiter does not settle from cold untargeted or target A reply');
  assert.equal(
    isContextStatusPrefetchSettled(coldIsoSid, 50000, { source: 'last_api_request', routeKey: routeB }),
    false,
    'target B stays unsettled until its own IPC resolves'
  );
  await act(async () => {
    coldReqB.resolve({
      value: {
        sessionId: coldIsoSid,
        provider: 'anthropic',
        model: 'claude-4',
        usedTokens: 50000,
        usedSource: 'last_api_request',
        messages: { semantic: { chat: { tokens: 50000 } } },
      },
    });
    await Promise.resolve();
  });
  assert.equal(coldSettledB, 1, 'target B waiter settles when its own IPC resolves');

  // 13. Another pane mounting on a different target never wipes a sibling pane's leased prefetched entry.
  await act(async () => root.render(null));
  const peerPreserveSid = 'peer-mount-preserves-leased-prefetch';
  const relPeerA = prefetchContextStatus(peerPreserveSid, 40000, {
    source: 'last_api_request',
    routeKey: routeA,
    owner: {},
  });
  t.after(relPeerA);
  await act(async () => {
    pending.shift().resolve({
      value: {
        sessionId: peerPreserveSid,
        provider: 'openai',
        model: 'gpt-5',
        usedTokens: 40000,
        usedSource: 'last_api_request',
        messages: { semantic: { system: { tokens: 40000 } } },
      },
    });
    await Promise.resolve();
  });
  assert.equal(
    hasDrawableContextStatus(peerPreserveSid, 40000, { source: 'last_api_request', routeKey: routeA }),
    true
  );
  // Pane B mounts for route B 50k and runs its fallback scan; Pane A's leased route A entry must remain drawable.
  await act(async () =>
    root.render(
      renderSection({
        sessionId: peerPreserveSid,
        provider: 'anthropic',
        model: 'claude-4',
        stats: { currentContextTokens: 50000, currentContextSource: 'last_api_request' },
      })
    )
  );
  assert.equal(
    hasDrawableContextStatus(peerPreserveSid, 40000, { source: 'last_api_request', routeKey: routeA }),
    true,
    'mounting a different-route pane preserves sibling pane leased prefetch'
  );
  await act(async () => {
    pending.shift().resolve({
      value: {
        sessionId: peerPreserveSid,
        provider: 'anthropic',
        model: 'claude-4',
        usedTokens: 50000,
        usedSource: 'last_api_request',
        messages: { semantic: { chat: { tokens: 50000 } } },
      },
    });
    await Promise.resolve();
  });

  // 14. First mount binds an untargeted in-flight prefetch so an incompatible mount never shares it as exact.
  await act(async () => root.render(null));
  const bindAdoptSid = 'untargeted-bind-on-first-adopt';
  const askedBeforeBind = asked.length;
  const relBind = prefetchContextStatus(bindAdoptSid, undefined, { owner: {} });
  t.after(relBind);
  await act(async () =>
    root.render(
      React.createElement(
        React.Fragment,
        null,
        React.createElement(
          'div',
          { id: 'bind-pane-a' },
          renderSection(
            {
              sessionId: bindAdoptSid,
              provider: 'openai',
              model: 'gpt-5',
              stats: { currentContextTokens: 40000, currentContextSource: 'last_api_request' },
            },
            'bind-a'
          )
        ),
        React.createElement(
          'div',
          { id: 'bind-pane-b' },
          renderSection(
            {
              sessionId: bindAdoptSid,
              provider: 'anthropic',
              model: 'claude-4',
              stats: { currentContextTokens: 50000, currentContextSource: 'last_api_request' },
            },
            'bind-b'
          )
        )
      )
    )
  );
  assert.equal(
    asked.length,
    askedBeforeBind + 2,
    'incompatible second mount dispatches its own IPC instead of sharing the first mount bound untargeted request'
  );
  await act(async () => {
    pending.shift().resolve({ value: { messages: { semantic: { system: { tokens: 40000 } } } } });
    pending.shift().resolve({ value: { messages: { semantic: { chat: { tokens: 50000 } } } } });
    await Promise.resolve();
  });
  assert.deepEqual(partKeys(document.getElementById('bind-pane-a')), ['system']);
  assert.deepEqual(partKeys(document.getElementById('bind-pane-b')), ['messages']);

  // 15. Header invalidation listens to observed compact epochs and preserves invalidated undated signatures across undated updates.
  await act(async () => root.render(null));
  const obsHeaderSid = 'header-observed-epoch-and-undated-fence';
  publishSessionGlances([{ id: obsHeaderSid, title: 'O', preview: '', working: false, compactCount: 0 }]);
  contextMetrics({
    sessionId: obsHeaderSid,
    contextTokens: 200000,
    sessionProvider: 'openai',
    sessionModel: 'gpt-5',
    stats: { currentContextTokens: 40000, currentContextSource: 'last_api_request' },
  });
  await act(async () =>
    root.render(
      React.createElement(ContextUsageIndicator, {
        snapshot: {
          sessionId: obsHeaderSid,
          contextTokens: 200000,
          sessionProvider: 'openai',
          sessionModel: 'gpt-5',
        },
      })
    )
  );
  assert.equal(
    document.querySelector('.session-context-indicator .context-usage-value')?.getAttribute('stroke-dasharray'),
    '20 100'
  );
  // A status reply advances observed epoch to 1 while catalog remains at 0: header clears reactively.
  const relObsHeader = prefetchContextStatus(obsHeaderSid, 40000, {
    source: 'last_api_request',
    routeKey: routeA,
    owner: {},
  });
  t.after(relObsHeader);
  await act(async () => {
    pending.shift().resolve({
      value: {
        sessionId: obsHeaderSid,
        provider: 'openai',
        model: 'gpt-5',
        usedTokens: 40000,
        usedSource: 'last_api_request',
        compaction: { compactCount: 1 },
        messages: { semantic: { chat: { tokens: 40000 } } },
      },
    });
    await Promise.resolve();
  });
  assert.equal(
    document.querySelector('.session-context-indicator .context-usage-value')?.getAttribute('stroke-dasharray'),
    '0 100',
    'observed compact epoch from status reply reactively clears stats-less header indicator'
  );
  // Undated 25k is accepted, and replaying the old invalidated undated 40k still stays blocked.
  contextMetrics({
    sessionId: obsHeaderSid,
    contextTokens: 200000,
    sessionProvider: 'openai',
    sessionModel: 'gpt-5',
    stats: { currentContextTokens: 25000, currentContextSource: 'last_api_request' },
  });
  contextMetrics({
    sessionId: obsHeaderSid,
    contextTokens: 200000,
    sessionProvider: 'openai',
    sessionModel: 'gpt-5',
    stats: { currentContextTokens: 40000, currentContextSource: 'last_api_request' },
  });
  const afterUndatedReplay = contextMetrics({
    sessionId: obsHeaderSid,
    contextTokens: 200000,
    sessionProvider: 'openai',
    sessionModel: 'gpt-5',
  });
  assert.equal(
    afterUndatedReplay.used,
    25000,
    'replaying old undated 40k after an intervening undated 25k does not restore 40k'
  );

  // 16. Fallback selection picks the newest compatible timestamp consistently in render and effect (never reverses to older).
  await act(async () => root.render(null));
  const fallbackOrderSid = 'fallback-newest-ts-order';
  const relNewer = prefetchContextStatus(fallbackOrderSid, 40000, {
    source: 'last_api_request',
    updatedAt: 200,
    routeKey: routeA,
    owner: {},
  });
  const relOlder = prefetchContextStatus(fallbackOrderSid, 30000, {
    source: 'last_api_request',
    updatedAt: 100,
    routeKey: routeA,
    owner: {},
  });
  t.after(() => {
    relNewer();
    relOlder();
  });
  const newerReq = pending.shift();
  const olderReq = pending.shift();
  await act(async () => {
    newerReq.resolve({
      value: {
        sessionId: fallbackOrderSid,
        provider: 'openai',
        model: 'gpt-5',
        usedTokens: 40000,
        usedSource: 'last_api_request',
        measurement: { tokens: 40000, source: 'last_api_request', updatedAt: 200 },
        messages: { semantic: { chat: { tokens: 40000 } } },
      },
    });
    olderReq.resolve({
      value: {
        sessionId: fallbackOrderSid,
        provider: 'openai',
        model: 'gpt-5',
        usedTokens: 30000,
        usedSource: 'last_api_request',
        measurement: { tokens: 30000, source: 'last_api_request', updatedAt: 100 },
        messages: { semantic: { system: { tokens: 30000 } } },
      },
    });
    await Promise.resolve();
  });
  await act(async () =>
    root.render(
      renderSection({
        sessionId: fallbackOrderSid,
        provider: 'openai',
        model: 'gpt-5',
        stats: { currentContextTokens: 50000, currentContextSource: 'last_api_request', currentContextUpdatedAt: 300 },
      })
    )
  );
  assert.deepEqual(
    partKeys(),
    ['messages'],
    'effect fallback keeps newer Messages (@200) instead of reversing to older System (@100)'
  );
  await act(async () => {
    pending.shift().resolve({
      value: {
        sessionId: fallbackOrderSid,
        provider: 'openai',
        model: 'gpt-5',
        usedTokens: 50000,
        usedSource: 'last_api_request',
        measurement: { tokens: 50000, source: 'last_api_request', updatedAt: 300 },
        messages: { semantic: { chat: { tokens: 50000 } } },
      },
    });
    await Promise.resolve();
  });

  // 17. Targeted undated 40k reply (no response timestamp) does not become an exact hit for 40k@200.
  await act(async () => root.render(null));
  const undatedExactSid = 'targeted-undated-not-exact-for-ts';
  const askedBeforeUndatedExact = asked.length;
  const relUndatedExact = prefetchContextStatus(undatedExactSid, 40000, {
    source: 'last_api_request',
    updatedAt: null,
    routeKey: routeA,
    owner: {},
  });
  t.after(relUndatedExact);
  await act(async () => {
    pending.shift().resolve({
      value: {
        sessionId: undatedExactSid,
        provider: 'openai',
        model: 'gpt-5',
        usedTokens: 40000,
        usedSource: 'last_api_request',
        messages: { semantic: { system: { tokens: 40000 } } },
      },
    });
    await Promise.resolve();
  });
  assert.equal(
    hasDrawableContextStatus(undatedExactSid, 40000, {
      source: 'last_api_request',
      updatedAt: 200,
      routeKey: routeA,
    }),
    false,
    'targeted undated 40k prefetch is not an exact hit for 40k@200'
  );
  await act(async () =>
    root.render(
      renderSection({
        sessionId: undatedExactSid,
        provider: 'openai',
        model: 'gpt-5',
        stats: { currentContextTokens: 40000, currentContextSource: 'last_api_request', currentContextUpdatedAt: 200 },
      })
    )
  );
  assert.equal(
    asked.length,
    askedBeforeUndatedExact + 2,
    'mounting at 40k@200 revalidates instead of consuming undated 40k as exact'
  );
  assert.deepEqual(partKeys(), ['system'], 'undated 40k stays drawn provisionally while revalidating');
  await act(async () => {
    pending.shift().resolve({
      value: {
        sessionId: undatedExactSid,
        provider: 'openai',
        model: 'gpt-5',
        usedTokens: 40000,
        usedSource: 'last_api_request',
        measurement: { tokens: 40000, source: 'last_api_request', updatedAt: 200 },
        messages: { semantic: { chat: { tokens: 40000 } } },
      },
    });
    await Promise.resolve();
  });
  assert.deepEqual(partKeys(), ['messages']);

  // 18. Capacity eviction over 64 prefetched sessions never cancels live-leased entries.
  const capLeaseReleases = [];
  t.after(() => {
    for (const release of capLeaseReleases) release();
  });
  for (let i = 0; i < 65; i += 1) {
    const sid = `cap-leased-session-${i}`;
    capLeaseReleases.push(
      prefetchContextStatus(sid, 40000, { source: 'last_api_request', routeKey: routeA, owner: {} })
    );
    await act(async () => {
      pending.shift().resolve({
        value: {
          sessionId: sid,
          provider: 'openai',
          model: 'gpt-5',
          usedTokens: 40000,
          usedSource: 'last_api_request',
          messages: { semantic: { chat: { tokens: 40000 } } },
        },
      });
      await Promise.resolve();
    });
  }
  assert.equal(
    hasDrawableContextStatus('cap-leased-session-0', 40000, { source: 'last_api_request', routeKey: routeA }),
    true,
    'first live-leased prefetched session stays drawable even after 65 distinct leased prefetches settle'
  );

  // 19. Per-owner compaction boundary floor blocks pre-boundary reuse across 40k->pending->40k (even with peer lease)
  // and pending->40k->pending (single owner).
  const sharedBounceSid = 'owner-boundary-floor-shared-40k';
  const askedBeforeSharedBounce = asked.length;
  const bounceOwnerA = {};
  const bounceOwnerB = {};
  const relBounceA40 = prefetchContextStatus(sharedBounceSid, 40000, {
    source: 'last_api_request',
    routeKey: routeA,
    owner: bounceOwnerA,
  });
  const relBounceB40 = prefetchContextStatus(sharedBounceSid, 40000, {
    source: 'last_api_request',
    routeKey: routeA,
    owner: bounceOwnerB,
  });
  t.after(() => {
    relBounceA40();
    relBounceB40();
  });
  const relBounceANull = prefetchContextStatus(sharedBounceSid, null, {
    source: 'pending',
    routeKey: routeA,
    owner: bounceOwnerA,
  });
  t.after(relBounceANull);
  await act(async () => {
    pending.shift().resolve({
      value: {
        sessionId: sharedBounceSid,
        provider: 'openai',
        model: 'gpt-5',
        usedTokens: 40000,
        usedSource: 'last_api_request',
        messages: { semantic: { system: { tokens: 40000 } } },
      },
    });
    await Promise.resolve();
  });
  assert.equal(
    hasDrawableContextStatus(sharedBounceSid, 40000, {
      source: 'last_api_request',
      routeKey: routeA,
      owner: bounceOwnerB,
    }),
    true,
    'peer owner that did not cross pending still sees its leased 40k reply'
  );
  assert.equal(
    hasDrawableContextStatus(sharedBounceSid, 40000, {
      source: 'last_api_request',
      routeKey: routeA,
      owner: bounceOwnerA,
    }),
    false,
    'owner that crossed pending does not see pre-boundary 40k reply as drawable'
  );
  const relBounceAPost40 = prefetchContextStatus(sharedBounceSid, 40000, {
    source: 'last_api_request',
    routeKey: routeA,
    owner: bounceOwnerA,
  });
  t.after(relBounceAPost40);
  assert.equal(
    asked.length,
    askedBeforeSharedBounce + 3,
    'ownerA dispatches a fresh post-boundary 40k IPC instead of reusing peer-leased pre-boundary 40k'
  );
  pending.shift().resolve({ value: null });
  pending.shift().resolve({ value: null });

  const pendBounceSid = 'owner-boundary-floor-pending-40k-pending';
  const askedBeforePendBounce = asked.length;
  const pendOwner = {};
  const relPend1 = prefetchContextStatus(pendBounceSid, null, {
    source: 'pending',
    routeKey: routeA,
    owner: pendOwner,
  });
  const relPendUntargeted = prefetchContextStatus(pendBounceSid, undefined, { owner: pendOwner });
  t.after(() => {
    relPend1();
    relPendUntargeted();
  });
  await act(async () => {
    pending.shift().resolve({
      value: {
        sessionId: pendBounceSid,
        provider: 'openai',
        model: 'gpt-5',
        usedTokens: 9000,
        usedSource: 'post_compact',
        messages: { semantic: { system: { tokens: 9000 } } },
      },
    });
    await Promise.resolve();
  });
  const relPend40 = prefetchContextStatus(pendBounceSid, 40000, {
    source: 'last_api_request',
    routeKey: routeA,
    owner: pendOwner,
  });
  t.after(relPend40);
  const relPend2 = prefetchContextStatus(pendBounceSid, null, {
    source: 'pending',
    routeKey: routeA,
    owner: pendOwner,
  });
  t.after(relPend2);
  assert.equal(
    asked.length,
    askedBeforePendBounce + 3,
    'pending -> 40k -> pending dispatches a fresh second pending IPC instead of reusing the first pending reply'
  );
  pending.shift().resolve({ value: null });
  pending.shift().resolve({ value: null });

  // 20. Settled untargeted metadata-free prefetch binds on first mount consumption so an incompatible mount cannot share it.
  await act(async () => root.render(null));
  const settledBindSid = 'settled-untargeted-bind-on-first-mount';
  const askedBeforeSettledBind = asked.length;
  const relSettledBind1 = prefetchContextStatus(settledBindSid, undefined, { owner: {} });
  const relSettledBind2 = prefetchContextStatus(settledBindSid, undefined, { owner: {} });
  t.after(() => {
    relSettledBind1();
    relSettledBind2();
  });
  await act(async () => {
    pending.shift().resolve({
      value: { messages: { semantic: { system: { tokens: 40000 } } } },
    });
    await Promise.resolve();
  });
  await act(async () =>
    root.render(
      React.createElement(
        React.Fragment,
        null,
        React.createElement(
          'div',
          { id: 'settled-bind-a' },
          renderSection(
            {
              sessionId: settledBindSid,
              provider: 'openai',
              model: 'gpt-5',
              stats: { currentContextTokens: 40000, currentContextSource: 'last_api_request' },
            },
            'sb-a'
          )
        ),
        React.createElement(
          'div',
          { id: 'settled-bind-b' },
          renderSection(
            {
              sessionId: settledBindSid,
              provider: 'anthropic',
              model: 'claude-4',
              stats: { currentContextTokens: 50000, currentContextSource: 'last_api_request' },
            },
            'sb-b'
          )
        )
      )
    )
  );
  assert.equal(
    asked.length,
    askedBeforeSettledBind + 2,
    'incompatible second mount dispatches a fresh IPC instead of consuming the settled untargeted reply bound to route A'
  );
  assert.deepEqual(partKeys(document.getElementById('settled-bind-a')), ['system']);
  assert.deepEqual(partKeys(document.getElementById('settled-bind-b')), []);
  await act(async () => {
    pending.shift().resolve({
      value: {
        sessionId: settledBindSid,
        provider: 'anthropic',
        model: 'claude-4',
        usedTokens: 50000,
        usedSource: 'last_api_request',
        messages: { semantic: { chat: { tokens: 50000 } } },
      },
    });
    await Promise.resolve();
  });
  assert.deepEqual(partKeys(document.getElementById('settled-bind-b')), ['messages']);

  // 21. Same-session compaction count is recorded even when a direct reply has a mismatched route.
  await act(async () => root.render(null));
  const { effectiveSessionCompactEpoch } = await import('./session-glance-store.ts');
  const routeMismatchEpochSid = 'route-mismatch-still-records-epoch';
  publishSessionGlances([{ id: routeMismatchEpochSid, title: 'M', preview: '', working: false, compactCount: 0 }]);
  await act(async () =>
    root.render(
      renderSection({
        sessionId: routeMismatchEpochSid,
        provider: 'openai',
        model: 'gpt-5',
        stats: { currentContextTokens: 40000, currentContextSource: 'last_api_request' },
      })
    )
  );
  await act(async () => {
    pending.shift().resolve({
      value: {
        sessionId: routeMismatchEpochSid,
        provider: 'anthropic',
        model: 'claude-4',
        usedTokens: 40000,
        usedSource: 'last_api_request',
        compaction: { compactCount: 2 },
        messages: { semantic: { system: { tokens: 40000 } } },
      },
    });
    await Promise.resolve();
  });
  assert.deepEqual(partKeys(), [], 'mismatched route B rows are still rejected');
  assert.equal(
    effectiveSessionCompactEpoch(routeMismatchEpochSid),
    2,
    'same-session compactCount 2 is recorded even when the reply route mismatches'
  );
  // Drain the reactive epoch-2 refresh dispatched when observed compactEpoch advanced from 0 to 2.
  while (pending.length > 0) {
    pending.shift().resolve({ value: null });
  }

  // 22. Targeted route A dispatch returning a route B payload does not become an exact hit for route B.
  const routeShiftSid = 'targeted-route-a-reply-route-b';
  const relRouteShift = prefetchContextStatus(routeShiftSid, 40000, {
    source: 'last_api_request',
    routeKey: routeA,
    owner: {},
  });
  t.after(relRouteShift);
  await act(async () => {
    pending.shift().resolve({
      value: {
        sessionId: routeShiftSid,
        provider: 'anthropic',
        model: 'claude-4',
        usedTokens: 40000,
        usedSource: 'last_api_request',
        messages: { semantic: { chat: { tokens: 40000 } } },
      },
    });
    await Promise.resolve();
  });
  assert.equal(
    hasDrawableContextStatus(routeShiftSid, 40000, { source: 'last_api_request', routeKey: routeA }),
    false,
    'route A targeted entry with route B reply is not drawable for route A'
  );
  assert.equal(
    hasDrawableContextStatus(routeShiftSid, 40000, { source: 'last_api_request', routeKey: routeB }),
    false,
    'route A targeted entry with route B reply is not an exact hit for route B'
  );

  // 23. Older fallback reply (@100) settling while refreshing target @300 never replaces newer Messages (@200).
  await act(async () => root.render(null));
  const replyFallbackSid = 'older-fallback-reply-keeps-newer';
  await act(async () =>
    root.render(
      renderSection({
        sessionId: replyFallbackSid,
        provider: 'openai',
        model: 'gpt-5',
        stats: { currentContextTokens: 40000, currentContextSource: 'last_api_request', currentContextUpdatedAt: 200 },
      })
    )
  );
  await act(async () => {
    pending.shift().resolve({
      value: {
        sessionId: replyFallbackSid,
        provider: 'openai',
        model: 'gpt-5',
        usedTokens: 40000,
        usedSource: 'last_api_request',
        measurement: { tokens: 40000, source: 'last_api_request', updatedAt: 200 },
        messages: { semantic: { chat: { tokens: 40000 } } },
      },
    });
    await Promise.resolve();
  });
  assert.deepEqual(partKeys(), ['messages']);
  await act(async () =>
    root.render(
      renderSection({
        sessionId: replyFallbackSid,
        provider: 'openai',
        model: 'gpt-5',
        stats: { currentContextTokens: 50000, currentContextSource: 'last_api_request', currentContextUpdatedAt: 300 },
      })
    )
  );
  await act(async () => {
    pending.shift().resolve({
      value: {
        sessionId: replyFallbackSid,
        provider: 'openai',
        model: 'gpt-5',
        usedTokens: 30000,
        usedSource: 'last_api_request',
        measurement: { tokens: 30000, source: 'last_api_request', updatedAt: 100 },
        messages: { semantic: { system: { tokens: 30000 } } },
      },
    });
    await Promise.resolve();
  });
  assert.deepEqual(partKeys(), ['messages'], 'older System @100 fallback reply does not replace newer Messages @200');

  // 24. A dated post-compaction header write never erases the fence against replaying an invalidated undated reading.
  const datedFenceSid = 'header-dated-write-keeps-undated-fence';
  publishSessionGlances([{ id: datedFenceSid, title: 'D', preview: '', working: false, compactCount: 0 }]);
  contextMetrics({
    sessionId: datedFenceSid,
    contextTokens: 200000,
    sessionProvider: 'openai',
    sessionModel: 'gpt-5',
    stats: { currentContextTokens: 40000, currentContextSource: 'last_api_request' },
  });
  publishSessionGlances([{ id: datedFenceSid, title: 'D', preview: '', working: false, compactCount: 1 }]);
  contextMetrics({
    sessionId: datedFenceSid,
    contextTokens: 200000,
    sessionProvider: 'openai',
    sessionModel: 'gpt-5',
    stats: { currentContextTokens: 25000, currentContextSource: 'last_api_request', currentContextUpdatedAt: 100 },
  });
  contextMetrics({
    sessionId: datedFenceSid,
    contextTokens: 200000,
    sessionProvider: 'openai',
    sessionModel: 'gpt-5',
    stats: { currentContextTokens: 40000, currentContextSource: 'last_api_request' },
  });
  const afterDatedFenceReplay = contextMetrics({
    sessionId: datedFenceSid,
    contextTokens: 200000,
    sessionProvider: 'openai',
    sessionModel: 'gpt-5',
  });
  assert.equal(
    afterDatedFenceReplay.used,
    25000,
    'replaying old undated 40k after dated 25k@100 still keeps remembered header usage at 25k'
  );

  // 25. After 40k->pending->40k with a peer lease, fresh post-boundary Messages beats later-settling peer System on mount.
  await act(async () => root.render(null));
  const peerWinSid = 'peer-preboundary-cannot-win-mount';
  const ownerMountA = {};
  const ownerMountB = {};
  const relWinA1 = prefetchContextStatus(peerWinSid, 40000, {
    source: 'last_api_request',
    routeKey: routeA,
    owner: ownerMountA,
  });
  const relWinB1 = prefetchContextStatus(peerWinSid, 40000, {
    source: 'last_api_request',
    routeKey: routeA,
    owner: ownerMountB,
  });
  const relWinANull = prefetchContextStatus(peerWinSid, null, {
    source: 'pending',
    routeKey: routeA,
    owner: ownerMountA,
  });
  const relWinA2 = prefetchContextStatus(peerWinSid, 40000, {
    source: 'last_api_request',
    routeKey: routeA,
    owner: ownerMountA,
  });
  t.after(() => {
    relWinA1();
    relWinB1();
    relWinANull();
    relWinA2();
  });
  const oldPeerReq = pending.shift();
  const nullPeerReq = pending.shift();
  const freshPostReq = pending.shift();
  // Settle fresh post-boundary 40k (Messages) FIRST, then peer-leased old 40k (System) SECOND.
  await act(async () => {
    freshPostReq.resolve({
      value: {
        sessionId: peerWinSid,
        provider: 'openai',
        model: 'gpt-5',
        usedTokens: 40000,
        usedSource: 'last_api_request',
        messages: { semantic: { chat: { tokens: 40000 } } },
      },
    });
    await Promise.resolve();
    oldPeerReq.resolve({
      value: {
        sessionId: peerWinSid,
        provider: 'openai',
        model: 'gpt-5',
        usedTokens: 40000,
        usedSource: 'last_api_request',
        messages: { semantic: { system: { tokens: 40000 } } },
      },
    });
    nullPeerReq.resolve({ value: null });
    await Promise.resolve();
  });
  await act(async () =>
    root.render(
      React.createElement(ContextSection, {
        open: true,
        onToggle() {},
        prefetchOwner: ownerMountA,
        snapshot: {
          sessionId: peerWinSid,
          contextTokens: 200000,
          provider: 'openai',
          model: 'gpt-5',
          stats: { currentContextTokens: 40000, currentContextSource: 'last_api_request' },
        },
        onViewDetails() {},
      })
    )
  );
  assert.deepEqual(
    partKeys(),
    ['messages'],
    'mounting after 40k->pending->40k paints fresh post-boundary Messages even when old peer System settled later'
  );

  // 26. A superseded direct reply from an older route still records its same-session compaction count.
  await act(async () => root.render(null));
  const supersededEpochSid = 'superseded-direct-reply-records-epoch';
  publishSessionGlances([{ id: supersededEpochSid, title: 'S', preview: '', working: false, compactCount: 0 }]);
  await act(async () =>
    root.render(
      renderSection({
        sessionId: supersededEpochSid,
        provider: 'openai',
        model: 'gpt-5',
        stats: { currentContextTokens: 40000, currentContextSource: 'last_api_request' },
      })
    )
  );
  const oldRouteDirectReq = pending.shift();
  // Switch route before the old request finishes so oldRouteDirectReq is superseded.
  await act(async () =>
    root.render(
      renderSection({
        sessionId: supersededEpochSid,
        provider: 'anthropic',
        model: 'claude-4',
        stats: { currentContextTokens: 40000, currentContextSource: 'last_api_request' },
      })
    )
  );
  await act(async () => {
    oldRouteDirectReq.resolve({
      value: {
        sessionId: supersededEpochSid,
        provider: 'openai',
        model: 'gpt-5',
        usedTokens: 40000,
        usedSource: 'last_api_request',
        compaction: { compactCount: 2 },
        messages: { semantic: { system: { tokens: 40000 } } },
      },
    });
    await Promise.resolve();
  });
  assert.equal(
    effectiveSessionCompactEpoch(supersededEpochSid),
    2,
    'superseded direct reply still advances same-session effective compact epoch to 2'
  );
  while (pending.length > 0) pending.shift().resolve({ value: null });

  // 27. Two incompatible panes mounting in the same first commit never both paint a settled metadata-free untargeted reply.
  await act(async () => root.render(null));
  const { flushSync } = await import('react-dom');
  const firstCommitBindSid = 'first-commit-untargeted-bind';
  const relFc1 = prefetchContextStatus(firstCommitBindSid, undefined, { owner: {} });
  const relFc2 = prefetchContextStatus(firstCommitBindSid, undefined, { owner: {} });
  t.after(() => {
    relFc1();
    relFc2();
  });
  await act(async () => {
    pending.shift().resolve({ value: { messages: { semantic: { system: { tokens: 40000 } } } } });
    await Promise.resolve();
  });
  let firstCommitA = [];
  let firstCommitB = [];
  await act(async () => {
    flushSync(() => {
      root.render(
        React.createElement(
          React.Fragment,
          null,
          React.createElement(
            'div',
            { id: 'fc-pane-a' },
            renderSection(
              {
                sessionId: firstCommitBindSid,
                provider: 'openai',
                model: 'gpt-5',
                stats: { currentContextTokens: 40000, currentContextSource: 'last_api_request' },
              },
              'fc-a'
            )
          ),
          React.createElement(
            'div',
            { id: 'fc-pane-b' },
            renderSection(
              {
                sessionId: firstCommitBindSid,
                provider: 'anthropic',
                model: 'claude-4',
                stats: { currentContextTokens: 50000, currentContextSource: 'last_api_request' },
              },
              'fc-b'
            )
          )
        )
      );
    });
    firstCommitA = partKeys(document.getElementById('fc-pane-a'));
    firstCommitB = partKeys(document.getElementById('fc-pane-b'));
  });
  assert.deepEqual(firstCommitA, ['system'], 'first pane claims untargeted reply on first commit');
  assert.deepEqual(firstCommitB, [], 'incompatible second pane never paints the untargeted reply even on first commit');
  while (pending.length > 0) pending.shift().resolve({ value: null });

  // 28. Wrong-route reply to a targeted prefetch does not settle handover and never shows provisionally on route B mount.
  await act(async () => root.render(null));
  const wrongRouteWaiterSid = 'wrong-route-no-settle-no-provisional';
  const relWrongRoute = prefetchContextStatus(wrongRouteWaiterSid, 40000, {
    source: 'last_api_request',
    routeKey: routeA,
    owner: {},
  });
  t.after(relWrongRoute);
  const wrongRouteReasons = [];
  onContextStatusPrefetchSettled(
    wrongRouteWaiterSid,
    (reason) => {
      wrongRouteReasons.push(reason);
    },
    40000,
    { source: 'last_api_request', routeKey: routeA }
  );
  await act(async () => {
    pending.shift().resolve({
      value: {
        sessionId: wrongRouteWaiterSid,
        provider: 'anthropic',
        model: 'claude-4',
        usedTokens: 40000,
        usedSource: 'last_api_request',
        messages: { semantic: { system: { tokens: 40000 } } },
      },
    });
    await Promise.resolve();
  });
  assert.deepEqual(wrongRouteReasons, ['cancelled'], 'wrong-route reply does not report settled for route A waiter');
  assert.equal(
    hasDrawableContextStatus(wrongRouteWaiterSid, 40000, { source: 'last_api_request', routeKey: routeA }),
    false
  );
  assert.equal(
    hasDrawableContextStatus(wrongRouteWaiterSid, 40000, { source: 'last_api_request', routeKey: routeB }),
    false
  );
  await act(async () =>
    root.render(
      renderSection({
        sessionId: wrongRouteWaiterSid,
        provider: 'anthropic',
        model: 'claude-4',
        stats: { currentContextTokens: 40000, currentContextSource: 'last_api_request' },
      })
    )
  );
  assert.deepEqual(partKeys(), [], 'route B mount does not provisionally render route A targeted wrong-route entry');
  while (pending.length > 0) pending.shift().resolve({ value: null });

  // 29. Newer prefetched fallback (@200) kept over older reply (@100) survives lease release and warm remount.
  await act(async () => root.render(null));
  const warmFallbackSid = 'newer-fallback-survives-warm-remount';
  const relWarm200 = prefetchContextStatus(warmFallbackSid, 40000, {
    source: 'last_api_request',
    updatedAt: 200,
    routeKey: routeA,
    owner: {},
  });
  await act(async () => {
    pending.shift().resolve({
      value: {
        sessionId: warmFallbackSid,
        provider: 'openai',
        model: 'gpt-5',
        usedTokens: 40000,
        usedSource: 'last_api_request',
        measurement: { tokens: 40000, source: 'last_api_request', updatedAt: 200 },
        messages: { semantic: { chat: { tokens: 40000 } } },
      },
    });
    await Promise.resolve();
  });
  await act(async () =>
    root.render(
      renderSection({
        sessionId: warmFallbackSid,
        provider: 'openai',
        model: 'gpt-5',
        stats: { currentContextTokens: 50000, currentContextSource: 'last_api_request', currentContextUpdatedAt: 300 },
      })
    )
  );
  // Server returns older System @100 while target is 50k@300: Messages @200 must win in both state and cache.
  await act(async () => {
    pending.shift().resolve({
      value: {
        sessionId: warmFallbackSid,
        provider: 'openai',
        model: 'gpt-5',
        usedTokens: 30000,
        usedSource: 'last_api_request',
        measurement: { tokens: 30000, source: 'last_api_request', updatedAt: 100 },
        messages: { semantic: { system: { tokens: 30000 } } },
      },
    });
    await Promise.resolve();
  });
  assert.deepEqual(partKeys(), ['messages']);
  relWarm200();
  await act(async () => root.render(null));
  await act(async () =>
    root.render(
      renderSection({
        sessionId: warmFallbackSid,
        provider: 'openai',
        model: 'gpt-5',
        stats: { currentContextTokens: 50000, currentContextSource: 'last_api_request', currentContextUpdatedAt: 300 },
      })
    )
  );
  assert.deepEqual(
    partKeys(),
    ['messages'],
    'warm remount after releasing prefetch lease still draws Messages @200, not System @100'
  );
  while (pending.length > 0) pending.shift().resolve({ value: null });

  // 30. Header multi-compaction fences keep prior undated signatures blocked while never fencing pending frames.
  const multiCompactSid = 'header-multi-compact-undated-and-pending';
  publishSessionGlances([{ id: multiCompactSid, title: 'MC', preview: '', working: false, compactCount: 0 }]);
  contextMetrics({
    sessionId: multiCompactSid,
    contextTokens: 200000,
    sessionProvider: 'openai',
    sessionModel: 'gpt-5',
    stats: { currentContextTokens: 40000, currentContextSource: 'last_api_request' },
  });
  publishSessionGlances([{ id: multiCompactSid, title: 'MC', preview: '', working: false, compactCount: 1 }]);
  contextMetrics({
    sessionId: multiCompactSid,
    contextTokens: 200000,
    sessionProvider: 'openai',
    sessionModel: 'gpt-5',
    stats: { currentContextTokens: 25000, currentContextSource: 'last_api_request' },
  });
  publishSessionGlances([{ id: multiCompactSid, title: 'MC', preview: '', working: false, compactCount: 2 }]);
  contextMetrics({
    sessionId: multiCompactSid,
    contextTokens: 200000,
    sessionProvider: 'openai',
    sessionModel: 'gpt-5',
    stats: { currentContextTokens: 40000, currentContextSource: 'last_api_request' },
  });
  assert.equal(
    contextMetrics({
      sessionId: multiCompactSid,
      contextTokens: 200000,
      sessionProvider: 'openai',
      sessionModel: 'gpt-5',
    }).used,
    null,
    'second compaction still blocks replaying the first compaction undated 40k reading'
  );

  // Pending before epoch advance #1 must never fence pending during compaction #2.
  const pendingTwiceSid = 'header-pending-never-fenced-across-compactions';
  publishSessionGlances([{ id: pendingTwiceSid, title: 'PT', preview: '', working: false, compactCount: 0 }]);
  contextMetrics({
    sessionId: pendingTwiceSid,
    contextTokens: 200000,
    sessionProvider: 'openai',
    sessionModel: 'gpt-5',
    stats: { currentContextTokens: null, currentContextSource: 'pending' },
  });
  publishSessionGlances([{ id: pendingTwiceSid, title: 'PT', preview: '', working: false, compactCount: 1 }]);
  contextMetrics({
    sessionId: pendingTwiceSid,
    contextTokens: 200000,
    sessionProvider: 'openai',
    sessionModel: 'gpt-5',
    stats: { currentContextTokens: 30000, currentContextSource: 'last_api_request', currentContextUpdatedAt: 200 },
  });
  // Compaction #2 publishes pending before epoch 2 arrives: pending must overwrite 30k in remembered header memory.
  contextMetrics({
    sessionId: pendingTwiceSid,
    contextTokens: 200000,
    sessionProvider: 'openai',
    sessionModel: 'gpt-5',
    stats: { currentContextTokens: null, currentContextSource: 'pending' },
  });
  assert.equal(
    contextMetrics({
      sessionId: pendingTwiceSid,
      contextTokens: 200000,
      sessionProvider: 'openai',
      sessionModel: 'gpt-5',
    }).used,
    null,
    'second compaction pending reading overwrites remembered 30k instead of being fenced by first compaction pending'
  );

  // 31. Peer B consuming its older pre-boundary System lease after Pane A mounted fresh post-boundary Messages
  // must not roll back the shared cache for subsequent warm remounts.
  await act(async () => root.render(null));
  const peerRollbackSid = 'peer-lease-cannot-rollback-shared-cache';
  const peerOwnerA = {};
  const peerOwnerB = {};
  const relRbA1 = prefetchContextStatus(peerRollbackSid, 40000, {
    source: 'last_api_request',
    routeKey: routeA,
    owner: peerOwnerA,
  });
  const relRbB1 = prefetchContextStatus(peerRollbackSid, 40000, {
    source: 'last_api_request',
    routeKey: routeA,
    owner: peerOwnerB,
  });
  const relRbANull = prefetchContextStatus(peerRollbackSid, null, {
    source: 'pending',
    routeKey: routeA,
    owner: peerOwnerA,
  });
  const relRbA2 = prefetchContextStatus(peerRollbackSid, 40000, {
    source: 'last_api_request',
    routeKey: routeA,
    owner: peerOwnerA,
  });
  const rbOldReq = pending.shift();
  const rbNullReq = pending.shift();
  const rbFreshReq = pending.shift();
  await act(async () => {
    rbOldReq.resolve({
      value: {
        sessionId: peerRollbackSid,
        provider: 'openai',
        model: 'gpt-5',
        usedTokens: 40000,
        usedSource: 'last_api_request',
        messages: { semantic: { system: { tokens: 40000 } } },
      },
    });
    rbNullReq.resolve({ value: null });
    rbFreshReq.resolve({
      value: {
        sessionId: peerRollbackSid,
        provider: 'openai',
        model: 'gpt-5',
        usedTokens: 40000,
        usedSource: 'last_api_request',
        messages: { semantic: { chat: { tokens: 40000 } } },
      },
    });
    await Promise.resolve();
  });
  // Pane A mounts and consumes fresh post-boundary Messages (gen 3), then Pane B consumes its own pre-boundary System (gen 1).
  await act(async () =>
    root.render(
      React.createElement(
        React.Fragment,
        null,
        React.createElement(
          'div',
          { id: 'rb-pane-a' },
          React.createElement(ContextSection, {
            open: true,
            onToggle() {},
            prefetchOwner: peerOwnerA,
            snapshot: {
              sessionId: peerRollbackSid,
              contextTokens: 200000,
              provider: 'openai',
              model: 'gpt-5',
              stats: { currentContextTokens: 40000, currentContextSource: 'last_api_request' },
            },
            onViewDetails() {},
          })
        ),
        React.createElement(
          'div',
          { id: 'rb-pane-b' },
          React.createElement(ContextSection, {
            open: true,
            onToggle() {},
            prefetchOwner: peerOwnerB,
            snapshot: {
              sessionId: peerRollbackSid,
              contextTokens: 200000,
              provider: 'openai',
              model: 'gpt-5',
              stats: { currentContextTokens: 40000, currentContextSource: 'last_api_request' },
            },
            onViewDetails() {},
          })
        )
      )
    )
  );
  assert.deepEqual(partKeys(document.getElementById('rb-pane-a')), ['messages']);
  relRbA1();
  relRbB1();
  relRbANull();
  relRbA2();
  await act(async () => root.render(null));
  // Warm remount after both leases are released must still draw fresh Messages, never rolled-back System.
  await act(async () =>
    root.render(
      renderSection({
        sessionId: peerRollbackSid,
        provider: 'openai',
        model: 'gpt-5',
        stats: { currentContextTokens: 40000, currentContextSource: 'last_api_request' },
      })
    )
  );
  assert.deepEqual(
    partKeys(),
    ['messages'],
    'warm remount keeps newer post-boundary Messages after older peer consumed System'
  );

  // 32. Header contextMetrics: stale complete replay after a newer post-compaction reading displays the newer reading,
  // route A -> B -> A stats-less never resurrects visit 1 total, and unlisted session baseline observed compactCount
  // does not falsely invalidate stats-less bridging.
  const displayFenceSid = 'header-display-fence-and-route-revisit';
  publishSessionGlances([{ id: displayFenceSid, title: 'DF', preview: '', working: false, compactCount: 0 }]);
  contextMetrics({
    sessionId: displayFenceSid,
    contextTokens: 200000,
    sessionProvider: 'openai',
    sessionModel: 'gpt-5',
    stats: { currentContextTokens: 40000, currentContextSource: 'last_api_request', currentContextUpdatedAt: 20 },
  });
  publishSessionGlances([{ id: displayFenceSid, title: 'DF', preview: '', working: false, compactCount: 1 }]);
  const strictlyOlderBeforePost = contextMetrics({
    sessionId: displayFenceSid,
    contextTokens: 200000,
    sessionProvider: 'openai',
    sessionModel: 'gpt-5',
    stats: { currentContextTokens: 30000, currentContextSource: 'last_api_request', currentContextUpdatedAt: 10 },
  });
  assert.equal(
    strictlyOlderBeforePost.used,
    null,
    'provably older 30k@10 snapshot after 40k@20 compaction returns pending before post-compaction reading arrives'
  );
  contextMetrics({
    sessionId: displayFenceSid,
    contextTokens: 200000,
    sessionProvider: 'openai',
    sessionModel: 'gpt-5',
    stats: { currentContextTokens: 25000, currentContextSource: 'last_api_request', currentContextUpdatedAt: 30 },
  });
  const staleAfterPost = contextMetrics({
    sessionId: displayFenceSid,
    contextTokens: 200000,
    sessionProvider: 'openai',
    sessionModel: 'gpt-5',
    stats: { currentContextTokens: 40000, currentContextSource: 'last_api_request', currentContextUpdatedAt: 20 },
  });
  assert.equal(
    staleAfterPost.used,
    25000,
    'stale pre-compaction complete replay after 25k@30 displays 25k instead of flickering 40k'
  );
  assert.equal(
    contextMetrics({
      sessionId: displayFenceSid,
      contextTokens: 200000,
      sessionProvider: 'openai',
      sessionModel: 'gpt-5',
    }).used,
    25000,
    'subsequent stats-less frame stays at 25k'
  );

  // Retained peer re-rendering older route A (40k@20) must not blank live route B (25k@30).
  const peerRouteSid = 'header-peer-retained-route-isolation';
  publishSessionGlances([{ id: peerRouteSid, title: 'PR', preview: '', working: false, compactCount: 0 }]);
  assert.equal(
    contextMetrics({
      sessionId: peerRouteSid,
      contextTokens: 200000,
      sessionProvider: 'anthropic',
      sessionModel: 'claude-4',
      stats: { currentContextTokens: 25000, currentContextSource: 'last_api_request', currentContextUpdatedAt: 30 },
    }).used,
    25000
  );
  contextMetrics({
    sessionId: peerRouteSid,
    contextTokens: 200000,
    sessionProvider: 'openai',
    sessionModel: 'gpt-5',
    stats: { currentContextTokens: 40000, currentContextSource: 'last_api_request', currentContextUpdatedAt: 20 },
  });
  assert.equal(
    contextMetrics({
      sessionId: peerRouteSid,
      contextTokens: 200000,
      sessionProvider: 'anthropic',
      sessionModel: 'claude-4',
    }).used,
    25000,
    'older peer route-A snapshot (40k@20) does not blank live route-B (25k@30) stats-less header'
  );

  // Route A (40k) -> Route B (25k) -> Route A (stats-less) must not resurrect visit 1's 40k.
  const routeBounceSid = 'header-route-a-b-a-no-resurrection';
  publishSessionGlances([{ id: routeBounceSid, title: 'RB', preview: '', working: false, compactCount: 0 }]);
  assert.equal(
    contextMetrics({
      sessionId: routeBounceSid,
      contextTokens: 200000,
      sessionProvider: 'openai',
      sessionModel: 'gpt-5',
      stats: { currentContextTokens: 40000, currentContextSource: 'last_api_request' },
    }).used,
    40000
  );
  assert.equal(
    contextMetrics({
      sessionId: routeBounceSid,
      contextTokens: 200000,
      sessionProvider: 'anthropic',
      sessionModel: 'claude-4',
      stats: { currentContextTokens: 25000, currentContextSource: 'last_api_request' },
    }).used,
    25000
  );
  assert.equal(
    contextMetrics({
      sessionId: routeBounceSid,
      contextTokens: 200000,
      sessionProvider: 'openai',
      sessionModel: 'gpt-5',
    }).used,
    null,
    'returning to route A with a stats-less frame after visiting route B does not resurrect visit 1 40k'
  );

  // Unlisted session (absent from catalog): matching baseline observed compactCount: 1 preserves valid 30k,
  // a contradicting post_compact observed reply invalidates stale 40k immediately, and 1 -> 2 invalidates 30k.
  const unlistedSid = 'header-unlisted-session-observed-baseline';
  const { recordObservedSessionCompactEpoch, notifyObservedSessionCompactEpoch } = await import(
    './session-glance-store.ts'
  );
  assert.equal(
    contextMetrics({
      sessionId: unlistedSid,
      contextTokens: 200000,
      sessionProvider: 'openai',
      sessionModel: 'gpt-5',
      stats: { currentContextTokens: 30000, currentContextSource: 'last_api_request', currentContextUpdatedAt: 200 },
    }).used,
    30000
  );
  recordObservedSessionCompactEpoch(unlistedSid, 1);
  notifyObservedSessionCompactEpoch(unlistedSid, 1, {
    reading: 30000,
    source: 'last_api_request',
    updatedAt: 200,
  });
  assert.equal(
    contextMetrics({
      sessionId: unlistedSid,
      contextTokens: 200000,
      sessionProvider: 'openai',
      sessionModel: 'gpt-5',
    }).used,
    30000,
    'matching baseline observed compactCount: 1 for an unlisted session preserves stats-less bridging of its valid 30k reading'
  );
  recordObservedSessionCompactEpoch(unlistedSid, 2);
  notifyObservedSessionCompactEpoch(unlistedSid, 2);
  assert.equal(
    contextMetrics({
      sessionId: unlistedSid,
      contextTokens: 200000,
      sessionProvider: 'openai',
      sessionModel: 'gpt-5',
    }).used,
    null,
    'subsequent observed advance 1 -> 2 DOES invalidate stats-less bridging of the prior 30k@200 reading'
  );

  // Unlisted session bridging 40k@20 invalidated by a real prefetch returning post_compact (9k, compactCount: 1):
  // BOTH the exact contradicted complete snapshot and a stats-less frame must clear immediately.
  while (pending.length > 0) pending.shift().resolve({ value: null });
  const unlistedContradictedSid = 'header-unlisted-contradicted-by-prefetch';
  const contradictedSnapshot = {
    sessionId: unlistedContradictedSid,
    contextTokens: 200000,
    sessionProvider: 'openai',
    sessionModel: 'gpt-5',
    stats: { currentContextTokens: 40000, currentContextSource: 'last_api_request', currentContextUpdatedAt: 20 },
  };
  assert.equal(contextMetrics(contradictedSnapshot).used, 40000);
  const relUnlisted = prefetchContextStatus(unlistedContradictedSid, undefined, { owner: {} });
  t.after(relUnlisted);
  assert.equal(pending.length, 1);
  await act(async () => {
    pending.shift().resolve({
      value: {
        sessionId: unlistedContradictedSid,
        provider: 'openai',
        model: 'gpt-5',
        usedTokens: 9000,
        usedSource: 'post_compact',
        compaction: { compactCount: 1 },
        messages: { semantic: { chat: { tokens: 9000 } } },
      },
    });
    await Promise.resolve();
    await Promise.resolve();
  });
  assert.equal(
    contextMetrics(contradictedSnapshot).used,
    null,
    'contradicting post_compact prefetch reply clears the exact contradicted complete snapshot immediately'
  );
  assert.equal(
    contextMetrics({
      sessionId: unlistedContradictedSid,
      contextTokens: 200000,
      sessionProvider: 'openai',
      sessionModel: 'gpt-5',
    }).used,
    null,
    'contradicting post_compact prefetch reply invalidates unlisted session stats-less header bridging immediately'
  );

  // Catalog-first order: catalog establishes epoch 1 alone (preserving the complete reading for lagging-catalog flows),
  // then a contradicting post_compact status reply arrives at epoch 1 and clears the mounted complete indicator immediately.
  const catalogFirstSid = 'header-catalog-first-then-contradicting-reply';
  publishSessionGlances([{ id: catalogFirstSid, title: 'CF', preview: '', working: false, compactCount: 0 }]);
  const catalogFirstSnapshot = {
    sessionId: catalogFirstSid,
    contextTokens: 200000,
    sessionProvider: 'openai',
    sessionModel: 'gpt-5',
    stats: { currentContextTokens: 40000, currentContextSource: 'last_api_request', currentContextUpdatedAt: 20 },
  };
  await act(async () => root.render(React.createElement(ContextUsageIndicator, { snapshot: catalogFirstSnapshot })));
  const indicatorDash = () =>
    document.querySelector('.session-context-indicator .context-usage-value')?.getAttribute('stroke-dasharray') ?? '';
  assert.equal(indicatorDash(), '20 100', 'mounted complete indicator initially shows 20%');
  await act(async () => {
    publishSessionGlances([{ id: catalogFirstSid, title: 'CF', preview: '', working: false, compactCount: 1 }]);
  });
  assert.equal(
    indicatorDash(),
    '20 100',
    'catalog advancing to epoch 1 alone preserves the complete snapshot reading for lagging-catalog flows'
  );
  while (pending.length > 0) pending.shift().resolve({ value: null });
  const relCatalogFirst = prefetchContextStatus(catalogFirstSid, undefined, { owner: {} });
  t.after(relCatalogFirst);
  assert.equal(pending.length, 1);
  await act(async () => {
    pending.shift().resolve({
      value: {
        sessionId: catalogFirstSid,
        provider: 'openai',
        model: 'gpt-5',
        usedTokens: 9000,
        usedSource: 'post_compact',
        compaction: { compactCount: 1 },
        messages: { semantic: { chat: { tokens: 9000 } } },
      },
    });
    await Promise.resolve();
    await Promise.resolve();
  });
  assert.equal(
    indicatorDash(),
    '0 100',
    'contradicting post_compact status reply at epoch 1 clears the mounted complete indicator immediately without replacing its snapshot prop'
  );
  assert.equal(contextMetrics(catalogFirstSnapshot).used, null);
});

test('Context preserves entry prefetch while usage limit hydrates and notifies handover waiters accurately', async (t) => {
  const { ContextSection, prefetchContextStatus, isContextStatusPrefetchSettled, onContextStatusPrefetchSettled } =
    await import('./session-rail-info.tsx');
  const asked = [];
  const resolvers = [];
  const { document, root } = await mount(
    t,
    React.createElement(ContextSection, {
      open: true,
      onToggle() {},
      snapshot: { sessionId: 'hydrate-prefetch-session' },
      onViewDetails() {},
    }),
    {
      invokeCapability: (request) => {
        asked.push(request);
        return new Promise((resolve) => resolvers.push(resolve));
      },
    }
  );
  // Start entry prefetch while usage.limit is still 0 (!shown): ContextSection must not cancel it.
  const cancelHydrate = prefetchContextStatus('hydrate-prefetch-session');
  t.after(cancelHydrate);
  assert.equal(asked.length, 1);
  assert.equal(isContextStatusPrefetchSettled('hydrate-prefetch-session'), false);
  let settledCount = 0;
  const unsub = onContextStatusPrefetchSettled('hydrate-prefetch-session', () => {
    settledCount += 1;
  });
  t.after(unsub);
  // Re-render while still !shown (limit 0) to confirm the effect neither cancels nor discards the prefetch.
  await act(async () => {
    root.render(
      React.createElement(ContextSection, {
        open: true,
        onToggle() {},
        snapshot: { sessionId: 'hydrate-prefetch-session', contextTokens: 0 },
        onViewDetails() {},
      })
    );
  });
  assert.equal(isContextStatusPrefetchSettled('hydrate-prefetch-session'), false);
  assert.equal(settledCount, 0);
  await act(async () => {
    resolvers.shift()({
      value: {
        messages: { semantic: { system: { tokens: 2000 }, chat: { tokens: 8000 } } },
      },
    });
    await Promise.resolve();
  });
  assert.equal(isContextStatusPrefetchSettled('hydrate-prefetch-session'), true);
  assert.equal(settledCount, 1);
  // Once snapshot hydrates with a window limit, ContextSection paints the prefetched rows on its first shown render.
  await act(async () => {
    root.render(
      React.createElement(ContextSection, {
        open: true,
        onToggle() {},
        snapshot: {
          sessionId: 'hydrate-prefetch-session',
          contextTokens: 200000,
          stats: { currentContextTokens: 10000, currentContextSource: 'last_api_request' },
        },
        onViewDetails() {},
      })
    );
  });
  assert.equal(asked.length, 1, 'hydrated ContextSection consumes the preserved entry prefetch without a second IPC');
  assert.equal(document.querySelectorAll('[data-category="context"] .session-rail-part').length, 2);
  assert.ok(document.querySelector('[data-category="context"] .session-rail-meter-held'));

  // Cancelling an in-flight prefetch settles its waiters; re-prefetching while the old request is still on the wire
  // starts a fresh request whose waiters wait for the new request rather than the abandoned one.
  const sid = 'reenter-inflight-prefetch';
  const cancelFirst = prefetchContextStatus(sid);
  assert.equal(asked.length, 2);
  let firstSettled = 0;
  onContextStatusPrefetchSettled(sid, () => {
    firstSettled += 1;
  });
  cancelFirst();
  assert.equal(firstSettled, 1);
  assert.equal(isContextStatusPrefetchSettled(sid), true);
  const cancelSecond = prefetchContextStatus(sid);
  t.after(cancelSecond);
  assert.equal(asked.length, 3, 're-entering after cancel starts a fresh prefetch');
  assert.equal(isContextStatusPrefetchSettled(sid), false);
  let secondSettled = 0;
  onContextStatusPrefetchSettled(sid, () => {
    secondSettled += 1;
  });
  // Resolving the abandoned first request must not settle the second prefetch.
  await act(async () => {
    resolvers.shift()({ value: { messages: { semantic: { chat: { tokens: 1000 } } } } });
    await Promise.resolve();
  });
  assert.equal(secondSettled, 0);
  assert.equal(isContextStatusPrefetchSettled(sid), false);
  await act(async () => {
    resolvers.shift()({ value: { messages: { semantic: { chat: { tokens: 5000 } } } } });
    await Promise.resolve();
  });
  assert.equal(secondSettled, 1);
  assert.equal(isContextStatusPrefetchSettled(sid), true);
});

test('Context prefetch scopes leases/waiters per request, caches null replies, and revalidates mismatched readings', async (t) => {
  const { ContextSection, prefetchContextStatus, isContextStatusPrefetchSettled, onContextStatusPrefetchSettled } =
    await import('./session-rail-info.tsx');
  const asked = [];
  const resolvers = [];
  const { document, root } = await mount(t, null, {
    invokeCapability: (request) => {
      asked.push(request);
      return new Promise((resolve) => resolvers.push(resolve));
    },
  });

  // 1. Split-pane lease isolation: cancelling the first lease keeps the shared prefetch and second waiter alive.
  const splitSid = 'split-pane-lease-session';
  const releasePane1 = prefetchContextStatus(splitSid);
  const releasePane2 = prefetchContextStatus(splitSid);
  t.after(releasePane2);
  assert.equal(asked.length, 1, 'two panes leasing the same cold session share one IPC');
  let pane2Settled = 0;
  const unsubPane2 = onContextStatusPrefetchSettled(splitSid, () => {
    pane2Settled += 1;
  });
  t.after(unsubPane2);
  releasePane1();
  assert.equal(isContextStatusPrefetchSettled(splitSid), false, 'leaving pane 1 must not cancel pane 2 prefetch');
  assert.equal(pane2Settled, 0);
  await act(async () => {
    resolvers.shift()({
      value: { messages: { semantic: { system: { tokens: 1000 }, chat: { tokens: 9000 } } } },
    });
    await Promise.resolve();
  });
  assert.equal(pane2Settled, 1);
  assert.equal(isContextStatusPrefetchSettled(splitSid), true);
  // Pane 1 releasing after settlement also leaves the prefetched result intact for pane 2.
  releasePane1();
  await act(async () =>
    root.render(
      React.createElement(ContextSection, {
        open: true,
        onToggle() {},
        snapshot: {
          sessionId: splitSid,
          contextTokens: 200000,
          stats: { currentContextTokens: 10000, currentContextSource: 'last_api_request' },
        },
        onViewDetails() {},
      })
    )
  );
  assert.equal(asked.length, 1, 'pane 2 consumes the shared prefetched breakdown without a second IPC');
  assert.equal(document.querySelectorAll('[data-category="context"] .session-rail-part').length, 2);

  // Stale unsubscribe from a cancelled request cannot delete a replacement request's waiter.
  const swapSid = 'request-scoped-waiter-session';
  const releaseOld = prefetchContextStatus(swapSid);
  const unsubOld = onContextStatusPrefetchSettled(swapSid, () => {});
  releaseOld();
  const releaseNew = prefetchContextStatus(swapSid);
  t.after(releaseNew);
  let newSettled = 0;
  onContextStatusPrefetchSettled(swapSid, () => {
    newSettled += 1;
  });
  unsubOld();
  await act(async () => {
    resolvers.shift()({ value: { messages: { semantic: { chat: { tokens: 1000 } } } } });
    resolvers.shift()({ value: { messages: { semantic: { chat: { tokens: 2000 } } } } });
    await Promise.resolve();
  });
  assert.equal(newSettled, 1, 'old waiter unsubscribe does not detach replacement request waiters');

  // 2. Successful `{ value: null }` prefetch is cached so mount does not issue a duplicate IPC.
  const nullSid = 'null-reply-prefetch-session';
  const askedBeforeNull = asked.length;
  const releaseNull = prefetchContextStatus(nullSid);
  t.after(releaseNull);
  assert.equal(asked.length, askedBeforeNull + 1);
  await act(async () => {
    resolvers.shift()({ value: null });
    await Promise.resolve();
  });
  await act(async () =>
    root.render(
      React.createElement(ContextSection, {
        open: true,
        onToggle() {},
        snapshot: {
          sessionId: nullSid,
          contextTokens: 200000,
          stats: { currentContextTokens: 12000, currentContextSource: 'last_api_request' },
        },
        onViewDetails() {},
      })
    )
  );
  assert.equal(asked.length, askedBeforeNull + 1, 'null contextStatus reply is consumed without a duplicate IPC');

  // 3. Reading advanced during preparation: prefetched rows stay drawn temporarily AND trigger a correcting IPC.
  const movedSid = 'reading-moved-during-prefetch';
  const askedBeforeMoved = asked.length;
  const releaseMoved = prefetchContextStatus(movedSid);
  t.after(releaseMoved);
  await act(async () => {
    resolvers.shift()({
      value: {
        usedTokens: 40000,
        usedSource: 'last_api_request',
        messages: { semantic: { system: { tokens: 10000 }, chat: { tokens: 30000 } } },
      },
    });
    await Promise.resolve();
  });
  await act(async () =>
    root.render(
      React.createElement(ContextSection, {
        open: true,
        onToggle() {},
        snapshot: {
          sessionId: movedSid,
          contextTokens: 200000,
          stats: { currentContextTokens: 80000, currentContextSource: 'last_api_request' },
        },
        onViewDetails() {},
      })
    )
  );
  assert.equal(asked.length, askedBeforeMoved + 2, 'mismatched reading fires a correcting IPC instead of sticking');
  assert.equal(
    document.querySelectorAll('[data-category="context"] .session-rail-part').length,
    2,
    'prefetched proportions stay drawn while correcting IPC is in flight'
  );
  await act(async () => {
    resolvers.shift()({
      value: {
        usedTokens: 80000,
        usedSource: 'last_api_request',
        messages: { semantic: { chat: { tokens: 80000 } } },
      },
    });
    await Promise.resolve();
  });
  assert.equal(document.querySelectorAll('[data-category="context"] .session-rail-part').length, 1);

  // 4. Compaction during preparation: pre-compaction last_api_request prefetch is refused for null reading and revalidated.
  const compactSid = 'compacted-during-prefetch';
  const askedBeforeCompact = asked.length;
  const releaseCompact = prefetchContextStatus(compactSid);
  t.after(releaseCompact);
  await act(async () => {
    resolvers.shift()({
      value: {
        usedTokens: 150000,
        usedSource: 'last_api_request',
        messages: { semantic: { system: { tokens: 10000 }, chat: { tokens: 140000 } } },
      },
    });
    await Promise.resolve();
  });
  await act(async () =>
    root.render(
      React.createElement(ContextSection, {
        open: true,
        onToggle() {},
        snapshot: {
          sessionId: compactSid,
          contextTokens: 200000,
          stats: { currentContextTokens: null, currentContextSource: 'pending' },
        },
        onViewDetails() {},
      })
    )
  );
  assert.equal(
    document.querySelectorAll('[data-category="context"] .session-rail-part').length,
    0,
    'pre-compaction prefetch never supplies a post-compaction estimate'
  );
  assert.equal(asked.length, askedBeforeCompact + 2, 'compaction mismatch triggers a fresh contextStatus IPC');
  await act(async () => {
    resolvers.shift()({
      value: {
        usedTokens: 12000,
        usedSource: 'post_compact',
        messages: { semantic: { chat: { tokens: 12000 } } },
      },
    });
    await Promise.resolve();
  });
  assert.equal(
    document.querySelector(
      '[data-category="context"] .session-rail-part[data-context-key="messages"] .session-rail-num'
    )?.textContent,
    '12k'
  );

  // 5. Concurrent split-pane mounts share an in-flight prefetch without duplicate IPC, and an existing pane's
  // reading update never cancels another pane's live prefetch lease.
  const sharedInflightSid = 'shared-inflight-split-mount';
  const askedBeforeShared = asked.length;
  const ownerA = {};
  const ownerB = {};
  const releaseA = prefetchContextStatus(sharedInflightSid, 30000, { owner: ownerA });
  const releaseB = prefetchContextStatus(sharedInflightSid, 30000, { owner: ownerB });
  t.after(() => {
    releaseA();
    releaseB();
  });
  assert.equal(asked.length, askedBeforeShared + 1, 'two owners share one in-flight prefetch');
  await act(async () =>
    root.render(
      React.createElement(
        React.Fragment,
        null,
        React.createElement(ContextSection, {
          key: 'pane-a',
          open: true,
          onToggle() {},
          snapshot: {
            sessionId: sharedInflightSid,
            contextTokens: 200000,
            stats: { currentContextTokens: 30000, currentContextSource: 'last_api_request' },
          },
          onViewDetails() {},
        }),
        React.createElement(ContextSection, {
          key: 'pane-b',
          open: true,
          onToggle() {},
          snapshot: {
            sessionId: sharedInflightSid,
            contextTokens: 200000,
            stats: { currentContextTokens: 30000, currentContextSource: 'last_api_request' },
          },
          onViewDetails() {},
        })
      )
    )
  );
  assert.equal(
    asked.length,
    askedBeforeShared + 1,
    'two ContextSections mounting while prefetch is in flight share the single IPC'
  );
  await act(async () => {
    resolvers.shift()({
      value: {
        usedTokens: 30000,
        usedSource: 'last_api_request',
        messages: { semantic: { system: { tokens: 10000 }, chat: { tokens: 20000 } } },
      },
    });
    await Promise.resolve();
  });
  assert.equal(
    document.querySelectorAll('[data-category="context"] .session-rail-part').length,
    4,
    'both mounted ContextSections paint their rows from the shared in-flight reply'
  );

  // An already-mounted pane updating while another pane holds a live prefetch lease must not cancel that lease.
  const peerLeaseSid = 'peer-live-lease-preserved';
  const askedBeforePeer = asked.length;
  await act(async () =>
    root.render(
      React.createElement(ContextSection, {
        key: 'mounted-peer',
        open: true,
        onToggle() {},
        snapshot: {
          sessionId: peerLeaseSid,
          contextTokens: 200000,
          stats: { currentContextTokens: 20000, currentContextSource: 'last_api_request' },
        },
        onViewDetails() {},
      })
    )
  );
  await act(async () => {
    resolvers.shift()({
      value: {
        usedTokens: 20000,
        usedSource: 'last_api_request',
        messages: { semantic: { chat: { tokens: 20000 } } },
      },
    });
    await Promise.resolve();
  });
  const releasePeer = prefetchContextStatus(peerLeaseSid, null, { source: 'pending', owner: {} });
  t.after(releasePeer);
  let peerSettled = 0;
  onContextStatusPrefetchSettled(peerLeaseSid, () => {
    peerSettled += 1;
  });
  // Existing mounted pane updates its reading (initialForSession === false) while peer's null prefetch is in flight.
  await act(async () =>
    root.render(
      React.createElement(ContextSection, {
        key: 'mounted-peer',
        open: true,
        onToggle() {},
        snapshot: {
          sessionId: peerLeaseSid,
          contextTokens: 200000,
          stats: { currentContextTokens: 25000, currentContextSource: 'last_api_request' },
        },
        onViewDetails() {},
      })
    )
  );
  assert.equal(peerSettled, 0, 'existing pane update does not cancel another pane live prefetch lease');
  assert.equal(isContextStatusPrefetchSettled(peerLeaseSid), false);
  // Drain both pending IPCs cleanly.
  assert.equal(asked.length, askedBeforePeer + 3);
  await act(async () => {
    resolvers.shift()({
      value: { usedTokens: 10000, usedSource: 'post_compact', messages: { semantic: { chat: { tokens: 10000 } } } },
    });
    resolvers.shift()({
      value: { usedTokens: 25000, usedSource: 'last_api_request', messages: { semantic: { chat: { tokens: 25000 } } } },
    });
    await Promise.resolve();
  });
  assert.equal(peerSettled, 1, 'peer prefetch settles on its own IPC completion');
});

const worktreeProject = 'C:/work/app';
const worktreeWorkspace = (extra = {}) => ({
  cwd: worktreeProject,
  branch: 'main',
  repoCommonDir: `${worktreeProject}/.git`,
  worktreeId: null,
  revision: 3,
  transition: { state: 'idle', txId: null },
  ...extra,
});

const noRepository = () =>
  worktreeWorkspace({ branch: null, repoCommonDir: null, baseCommit: null, mergeTarget: null });
const noRepositoryMenu = () => ({ branches: [], occupancy: [], retainedWorktree: null });

test('a session moved out of its repository shows no branch from the old one', async (t) => {
  const { BranchIslandSegment, clearBranchSegmentCache } = await import('./WorktreeIslandSegment.tsx');
  clearBranchSegmentCache();
  const menu = {
    workspace: worktreeWorkspace(),
    branches: [{ name: 'main' }],
    occupancy: [{ branch: 'main', kind: 'current' }],
    retainedWorktree: null,
  };
  const element = (workspace, projectPath) =>
    React.createElement(BranchIslandSegment, { sessionId: LEAD, workspace, projectPath });
  let moved = false;
  const { document, root } = await mount(t, element(worktreeWorkspace(), worktreeProject), {
    invokeCapability: async ({ capability }) =>
      capability === 'getBranchMenu' && !moved ? { value: menu } : { value: null },
  });
  await act(async () => new Promise((resolve) => setTimeout(resolve, 20)));
  assert.ok(document.querySelector('.composer-island-seg-branch'));
  moved = true;
  // Outside a repository the workspace holds only the move's own fields.
  await act(async () => root.render(element({ pendingProjectMove: null }, '')));
  await act(async () => new Promise((resolve) => setTimeout(resolve, 20)));
  assert.equal(document.querySelector('.composer-island-seg-branch'), null);
});

for (const [label, live, answer] of [
  ['its menu read', null, async () => ({ value: { ...noRepositoryMenu(), workspace: noRepository() } })],
  [
    'its workspace, the menu read failing',
    () => noRepository(),
    async () => {
      throw new Error('offline');
    },
  ],
]) {
  test(`a folder told to be no repository any more by ${label} loses its last known branch, for later mounts too; an unknown one keeps it`, async (t) => {
    const { BranchIslandSegment, clearBranchSegmentCache } = await import('./WorktreeIslandSegment.tsx');
    clearBranchSegmentCache();
    let reply = async () => {
      throw new Error('offline');
    };
    const element = (workspace) =>
      React.createElement(BranchIslandSegment, { sessionId: LEAD, workspace, projectPath: worktreeProject });
    const { document, root } = await mount(t, element(worktreeWorkspace()), {
      invokeCapability: async ({ capability }) => (capability === 'getBranchMenu' ? reply() : { value: null }),
    });
    const settle = () => act(async () => new Promise((resolve) => setTimeout(resolve, 20)));
    const branch = () => document.querySelector('.composer-island-seg-branch')?.textContent ?? null;
    const render = async (workspace) => {
      await act(async () => root.render(element(workspace)));
      await settle();
    };
    await render(null);
    assert.equal(branch(), 'main', 'no workspace and a failed read tell nothing');
    await act(async () => root.render(null));
    reply = answer;
    await render(live?.() ?? null);
    assert.equal(branch(), null, 'the confirmed none');
    await act(async () => root.render(null));
    reply = async () => {
      throw new Error('offline');
    };
    await render(null);
    assert.equal(branch(), null, 'a later mount');
    await render(worktreeWorkspace({ branch: 'again' }));
    assert.equal(branch(), 'again');
  });
}

test("a branch row's menu, portalled out of the panel's branch tab, works: a press in it does not close the tab", async (t) => {
  const { BranchIslandSegment, clearBranchSegmentCache } = await import('./WorktreeIslandSegment.tsx');
  clearBranchSegmentCache();
  const menu = {
    workspace: worktreeWorkspace(),
    branches: [{ name: 'main' }, { name: 'feature' }],
    occupancy: [
      { branch: 'main', kind: 'current' },
      { branch: 'feature', kind: 'session', sessionId: 'other', path: `${worktreeProject}-wt/feature` },
    ],
    retainedWorktree: null,
  };
  const opened = [];
  const { document } = await mount(
    t,
    React.createElement(BranchIslandSegment, {
      sessionId: LEAD,
      workspace: worktreeWorkspace(),
      projectPath: worktreeProject,
      renderTrigger: (button) =>
        React.createElement('button', { ...button, type: 'button', className: 'probe-branch-row' }, 'Branch'),
    }),
    {
      invokeCapability: async ({ capability }) => {
        if (capability === 'getBranchMenu') return { value: menu };
        if (capability === 'inspectProjectBranch')
          return { value: { kind: 'managed', path: `${worktreeProject}-wt/feature`, target: 'main', commit: 'abc' } };
        return { value: null };
      },
      openLocalFileLink: async (...args) => opened.push(args),
    }
  );
  const settle = () => act(async () => new Promise((resolve) => setTimeout(resolve, 20)));
  await act(async () => document.querySelector('.probe-branch-row').click());
  await settle();
  const more = document.querySelector('[aria-label="Actions for feature"]');
  assert.ok(more, 'the tab lists the worktree branch');
  await act(async () => more.click());
  await settle();
  const item = [...document.querySelectorAll('[role="menuitem"]')].find((node) =>
    node.textContent.includes('Open folder')
  );
  assert.ok(item);
  await act(async () => item.dispatchEvent(new window.PointerEvent('pointerdown', { bubbles: true })));
  assert.ok(item.isConnected, 'the press did not unmount the menu');
  assert.ok(document.querySelector('[aria-label="Actions for feature"]'), 'nor close the tab');
  await act(async () => item.click());
  await settle();
  assert.deepEqual(opened, [[`${worktreeProject}-wt/feature`, '.']]);
  // A press outside the tab still closes it.
  await act(async () => document.body.dispatchEvent(new window.PointerEvent('pointerdown', { bubbles: true })));
  assert.equal(document.querySelector('[aria-label="Actions for feature"]'), null);
});

test("the Branch row's tab is a popup in the body: its row and its own presses or scrolls keep it; a press outside, Escape or a scroll outside closes it", async (t) => {
  const { BranchIslandSegment, clearBranchSegmentCache } = await import('./WorktreeIslandSegment.tsx');
  clearBranchSegmentCache();
  const menu = {
    workspace: worktreeWorkspace(),
    branches: [{ name: 'main' }, { name: 'feature' }],
    occupancy: [{ branch: 'main', kind: 'current' }],
    retainedWorktree: null,
  };
  const { document } = await mount(
    t,
    React.createElement(
      'div',
      { className: 'probe-info' },
      React.createElement(BranchIslandSegment, {
        sessionId: LEAD,
        workspace: worktreeWorkspace(),
        projectPath: worktreeProject,
        renderTrigger: (button) =>
          React.createElement('button', { ...button, type: 'button', className: 'probe-branch-row' }, 'Branch'),
      })
    ),
    { invokeCapability: async ({ capability }) => ({ value: capability === 'getBranchMenu' ? menu : null }) }
  );
  const settle = () => act(async () => new Promise((resolve) => setTimeout(resolve, 20)));
  const row = () => document.querySelector('.probe-branch-row');
  const host = () => document.querySelector('.branch-tab-host');
  const open = async () => {
    await act(async () => row().click());
    await settle();
    assert.ok(host(), 'open');
  };
  const dispatch = (target, event) => act(async () => target.dispatchEvent(event));
  await open();
  // Portalled out of the row's section, the island's own branch panel in it.
  assert.equal(host().parentElement, document.body);
  assert.equal(document.querySelector('.probe-info .branch-tab-host'), null, 'nothing drawn inside the section');
  assert.ok(host().querySelector(':scope > section.composer-island-panel.composer-island-branch-panel'));
  // No head and no close button: Escape, a press outside or a scroll outside close it.
  assert.equal(host().querySelector('.composer-island-phead, .composer-island-close'), null);
  assert.equal(row().getAttribute('aria-expanded'), 'true');
  // Its own presses and wheel, and a press on its row's way to toggling it, keep it.
  await dispatch(host().querySelector('section'), new window.PointerEvent('pointerdown', { bubbles: true }));
  await dispatch(host().querySelector('section'), new window.WheelEvent('wheel', { bubbles: true, deltaY: 40 }));
  await dispatch(row(), new window.PointerEvent('pointerdown', { bubbles: true }));
  assert.ok(host(), 'its own presses, its own scroll and its row keep it');
  // A user scroll outside closes it.
  await dispatch(document.body, new window.WheelEvent('wheel', { bubbles: true, deltaY: 40 }));
  assert.equal(host(), null, 'a wheel outside');
  await open();
  await dispatch(document.body, new window.PointerEvent('pointerdown', { bubbles: true }));
  assert.equal(host(), null, 'a press outside');
  await open();
  await dispatch(
    host().querySelector('section'),
    new window.KeyboardEvent('keydown', { key: 'Escape', bubbles: true })
  );
  assert.equal(host(), null, 'Escape');
});

test("Escape closes the Branch row's popup with the focus on the row or anywhere else, and leaves it on the row", async (t) => {
  const { BranchIslandSegment, clearBranchSegmentCache } = await import('./WorktreeIslandSegment.tsx');
  clearBranchSegmentCache();
  const menu = {
    workspace: worktreeWorkspace(),
    branches: [{ name: 'main' }, { name: 'feature' }],
    occupancy: [{ branch: 'main', kind: 'current' }],
    retainedWorktree: null,
  };
  const segment = React.createElement(BranchIslandSegment, {
    sessionId: LEAD,
    workspace: worktreeWorkspace(),
    projectPath: worktreeProject,
    renderTrigger: (button) =>
      React.createElement('button', { ...button, type: 'button', className: 'probe-branch-row' }, 'Branch'),
  });
  const { document } = await mount(t, React.createElement('div', null, segment, React.createElement('textarea')), {
    invokeCapability: async ({ capability }) => ({ value: capability === 'getBranchMenu' ? menu : null }),
  });
  const row = document.querySelector('.probe-branch-row');
  const press = async (target, init) => {
    const event = new window.KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true, ...init });
    await act(async () => target.dispatchEvent(event));
    return { open: document.querySelector('.branch-tab-host') !== null, taken: event.defaultPrevented };
  };
  for (const from of [row, document.querySelector('textarea')]) {
    await act(async () => row.click());
    await act(async () => new Promise((resolve) => setTimeout(resolve, 20)));
    from.focus();
    assert.deepEqual(await press(from, { isComposing: true }), { open: true, taken: false }, 'a syllable’s own');
    assert.deepEqual(await press(from), { open: false, taken: true }, from.tagName);
    assert.equal(document.activeElement, row, from.tagName);
  }
});

test('the Branch popup and the goal editor close with the panel’s surface, with no press (a dock covering the panel), and stay closed when it is shown again', async (t) => {
  const { BranchIslandSegment, clearBranchSegmentCache } = await import('./WorktreeIslandSegment.tsx');
  const { useSessionGoal } = await import('./SessionGoalIsland.tsx');
  const { GoalSection } = await import('./session-rail-goal.tsx');
  const { SurfaceActiveContext } = await import('./surface-activity.ts');
  clearBranchSegmentCache();
  const menu = {
    workspace: worktreeWorkspace(),
    branches: [{ name: 'main' }, { name: 'feature' }],
    occupancy: [{ branch: 'main', kind: 'current' }],
    retainedWorktree: null,
  };
  function Goal() {
    const model = useSessionGoal(goalSnapshot(goalOf('active')));
    return React.createElement(GoalSection, { model, open: true, onToggle() {} });
  }
  const panel = (active) =>
    React.createElement(
      SurfaceActiveContext.Provider,
      { value: active },
      React.createElement(
        'div',
        { className: 'probe-panel' },
        React.createElement(BranchIslandSegment, {
          sessionId: LEAD,
          workspace: worktreeWorkspace(),
          projectPath: worktreeProject,
          renderTrigger: (button) =>
            React.createElement('button', { ...button, type: 'button', className: 'probe-branch-row' }, 'Branch'),
        }),
        React.createElement(Goal)
      )
    );
  const { document, root } = await mount(t, panel(true), {
    invokeCapability: async ({ capability }) => ({ value: capability === 'getBranchMenu' ? menu : null }),
  });
  const settle = () => act(async () => new Promise((resolve) => setTimeout(resolve, 20)));
  const popup = () => document.querySelector('.branch-tab-host');
  const editor = () => document.querySelector('.composer-goal-dialog');
  await act(async () => document.querySelector('.probe-branch-row').click());
  await settle();
  assert.ok(popup(), 'the Branch popup is open');
  await act(async () => root.render(panel(false)));
  assert.equal(popup(), null, 'covered: the popup closes');
  await act(async () => root.render(panel(true)));
  await settle();
  assert.equal(popup(), null, 'shown again: still closed');
  assert.equal(document.querySelector('.probe-branch-row').getAttribute('aria-expanded'), 'false');

  await act(async () => document.querySelector('[data-category="goal"] [aria-label="Edit goal"]').click());
  assert.ok(editor(), 'the goal editor is open');
  await act(async () => root.render(panel(false)));
  assert.equal(editor(), null, 'covered: the editor closes');
  await act(async () => root.render(panel(true)));
  assert.equal(editor(), null, 'shown again: still closed');
});

test("the Changes head reads the island's files head: Files N and the lines added and removed, with no count; its foot's View changes carries an icon", async (context) => {
  const { ChangesSection } = await import('./session-rail-changes.tsx');
  const entry = (additions, deletions) => ({
    additions,
    deletions,
    lineStats: true,
    status: 'M',
    binary: false,
    parts: [],
  });
  const files = new Map([
    ['README.md', entry(1, 0)],
    ['src/app/main.ts', entry(9, 3)],
    ['src/app/util.ts', entry(2, 1)],
  ]);
  const view = {
    label: 'Uncommitted',
    fileCount: 3,
    files,
    headlineStats: { additions: 12, deletions: 4, hasLineStats: true },
    emptyText: '',
  };
  const opened = [];
  const { document } = await mount(
    context,
    React.createElement(ChangesSection, {
      view,
      cwd: 'C:/work/app',
      open: true,
      onToggle() {},
      onOpenChanges: () => opened.push('changes'),
      onOpenChangeFile: (path) => opened.push(path),
    })
  );
  const section = document.querySelector('[data-category="changes"]');
  assert.deepEqual(
    [...section.querySelector('.session-rail-sm').children].map((part) => part.textContent),
    ['Files 3', '+12', '−4']
  );
  assert.equal(section.querySelector('.session-rail-tg .session-rail-ct'), null);
  // No source menu: the foot's View changes, its icon before its words.
  assert.equal(section.querySelector('[aria-haspopup]'), null);
  const viewChanges = section.querySelector('.session-rail-ft button.composer-island-button');
  assert.deepEqual(
    [...viewChanges.children].map((part) => part.tagName.toLowerCase()),
    ['svg', 'span']
  );
  assert.equal(viewChanges.textContent, t('Island: View changes'));
  await act(async () => viewChanges.click());
  // The island's file rows, sorted deterministically by path so line-count updates never reshuffle rows.
  const rows = [...section.querySelectorAll('.session-rail-bd > .session-rail-row')];
  assert.deepEqual(
    rows.map((row) => [
      row.querySelector('.turn-review-files-path > .turn-review-files-dir')?.textContent ?? '',
      row.querySelector('.turn-review-files-path > .turn-review-files-name').textContent,
      row.querySelector('.diff-stats').textContent,
    ]),
    [
      ['', 'README.md', '+1'],
      ['src/app/', 'main.ts', '+9 −3'],
      ['src/app/', 'util.ts', '+2 −1'],
    ]
  );
  // Each row starts with the plain file mark (14px, the rows' mark), then the path.
  for (const row of rows) {
    const mark = row.firstElementChild;
    assert.equal(mark.tagName.toLowerCase(), 'svg');
    assert.match(mark.getAttribute('class'), /\bsession-rail-ic\b/);
    assert.match(mark.getAttribute('class'), /\blucide-file\b/);
    assert.equal(mark.getAttribute('width'), '14');
    assert.equal(mark.nextElementSibling.className, 'turn-review-files-path');
  }
  await act(async () => rows[0].click());
  assert.deepEqual(opened, ['changes', 'README.md']);
});

test('ChangesSection is omitted when there are no changed files even on an ahead or non-default branch', async (context) => {
  const { ChangesSection } = await import('./session-rail-changes.tsx');
  const view = {
    label: 'Uncommitted',
    fileCount: 0,
    files: new Map(),
    headlineStats: { additions: 0, deletions: 0, hasLineStats: false },
    emptyText: 'No changes',
  };
  const { document } = await mount(
    context,
    React.createElement(ChangesSection, {
      view,
      cwd: 'C:/work/app',
      open: true,
      onToggle() {},
      onOpenChanges() {},
      onOpenChangeFile() {},
    })
  );
  assert.equal(document.querySelector('[data-category="changes"]'), null);
});

test('a clean branch with commits not pushed keeps Git and its actions', async (context) => {
  const { GitSection } = await import('./session-rail-changes.tsx');
  const cwd = 'C:/work/ahead';
  const status = (ahead) => ({
    repository: true,
    root: cwd,
    branch: 'main',
    detached: false,
    unborn: false,
    upstream: true,
    upstreamName: 'origin/main',
    remote: true,
    ahead,
    behind: 0,
    operation: '',
    files: [],
  });
  const Host = () => {
    const [open, setOpen] = React.useState(false);
    return React.createElement(GitSection, { sessionId: LEAD, cwd, open, onToggle: () => setOpen(!open) });
  };
  const { document } = await mount(context, React.createElement(Host), {
    gitStatus: async () => status(2),
    gitReview: async () => ({ repository: true, root: cwd, base: 'HEAD', files: [] }),
  });
  await act(async () => new Promise((resolve) => setTimeout(resolve, 50)));
  const section = document.querySelector('[data-category="git"]');
  assert.ok(section, 'two commits ahead: the category stays');
  // The closed head shows the commits to push, with no file count and without the branch's name (Info's row).
  const head = section.querySelector('.session-rail-tg');
  assert.equal(head.querySelector('.session-rail-sm').textContent, '↑2');
  assert.doesNotMatch(head.textContent, /main/);
  const run = () => section.querySelector('.session-rail-hd > .composer-island-git-run');
  // Folded: the button of the picked action, named by it, stands at the head's end, after the count.
  assert.equal(run().textContent, t('Commit'), 'closed: the picked action is shown');
  // Open: the actions as one choice (Commit until another is picked), and the one Run at the head's end.
  await act(async () => head.click());
  const picks = () =>
    [...section.querySelectorAll('.composer-island-git-row')].map((row) => [
      row.dataset.action,
      row.getAttribute('role'),
      row.getAttribute('aria-checked'),
      Boolean(row.querySelector('.session-rail-git-on')),
    ]);
  assert.deepEqual(picks(), [
    ['pr', 'radio', 'false', false],
    ['commit-push', 'radio', 'false', false],
    ['commit', 'radio', 'true', true],
  ]);
  assert.equal(run().textContent, t('Commit'));
  assert.equal(head.querySelector('.session-rail-sm').textContent, '', 'open: the action stands where the count stood');
  await act(async () => section.querySelector('.composer-island-git-row[data-action="pr"]').click());
  assert.deepEqual(
    picks().map(([action, , checked]) => [action, checked]),
    [
      ['pr', 'true'],
      ['commit-push', 'false'],
      ['commit', 'false'],
    ]
  );
  assert.equal(run().textContent, t('Create PR'));
});

// ── A New Task's panel: panes whose conversations are the real composer dock ──

const RAIL_MODEL = {
  provider: 'openai',
  model: 'gpt-rail-draft',
  display: 'Rail draft model',
  effortOptions: [
    { value: 'high', label: 'High' },
    { value: 'low', label: 'Low' },
  ],
  fastCapable: false,
  fastEfforts: [],
  fastPreferred: false,
  modelParameterOptions: [],
  parameterVariants: [],
  defaultModelParameters: {},
  savedModelParameters: {},
};
const RAIL_PROJECTS = [
  { path: 'C:/work/app', name: 'app' },
  { path: 'C:/work/other', name: 'other' },
];
const railBranch = (name, current = false) => ({ name, current, remote: false, upstream: '' });
const RAIL_PROJECT_MENU = {
  workspace: {
    projectPath: 'C:/work/app',
    repoCommonDir: 'C:/work/app/.git',
    cwd: 'C:/work/app',
    worktreeId: null,
    branch: 'main',
    baseCommit: null,
    mergeTarget: 'main',
    revision: 0,
    transition: { state: 'idle', txId: null },
  },
  branches: [railBranch('main', true), railBranch('dev')],
  occupancy: [
    { branch: 'main', kind: 'current' },
    { branch: 'dev', kind: 'free' },
  ],
  retainedWorktree: null,
};

/** Panes of a cell each: the session panel and the pane's conversation (the composer dock), with a retained one behind
 *  it when asked. `calls` records what the draft's controls staged. */
async function railPanes(t, projectMenu = () => RAIL_PROJECT_MENU) {
  const { ConversationComposerDock } = await import('./conversation-pane-composer-dock.tsx');
  const { SessionRailCard } = await import('./SessionRailCard.tsx');
  const { SurfaceActiveContext } = await import('./surface-activity.ts');
  const { storeWorkflowOptions } = await import('./workflow-options-cache.ts');
  const { clearBranchMenuCache } = await import('./branch-menu.tsx');
  // The dock loads the panel's body lazily: loaded here, it resolves within a render's settling.
  await import('./SessionRail.tsx');
  const calls = [];
  const noop = () => {};
  const mounted = await mount(
    t,
    null,
    {
      rendererDiagnostic: noop,
      listProviderModels: async () => [RAIL_MODEL],
      sessionStreamPosition: async () => ({ epoch: 'unfed', seq: 1, order: 1 }),
      invokeCapability: async (request) => {
        if (request.capability === 'getProviderSetup')
          return { value: { api: [{ id: 'openai', authenticated: true }] } };
        if (request.capability === 'getProjectBranchMenu') return { value: await projectMenu() };
        return { value: null };
      },
    },
    (window) => {
      window.HTMLElement.prototype.scrollIntoView ??= noop;
      // React's input-event fallback for an engine without `input` events, which jsdom looks like to it.
      window.HTMLElement.prototype.attachEvent ??= noop;
      window.HTMLElement.prototype.detachEvent ??= noop;
      if (!globalThis.ResizeObserver) {
        globalThis.ResizeObserver = class {
          observe() {}
          unobserve() {}
          disconnect() {}
        };
        t.after(() => delete globalThis.ResizeObserver);
      }
    }
  );
  clearBranchMenuCache();
  storeWorkflowOptions([
    { value: 'default', label: 'Default', active: true },
    { value: 'review', label: 'Review', active: false },
  ]);
  const actionCache = new Map();
  const actions = new Proxy(
    {},
    {
      get: (_, name) => {
        if (!actionCache.has(name))
          actionCache.set(name, name === 'composerInvokeResult' ? (action) => action() : noop);
        return actionCache.get(name);
      },
    }
  );
  const island = {
    wrapSubmit: (submit) => submit,
    approval: null,
    islandFlash: null,
    quotaCard: null,
    quotaResume: null,
  };
  const submission = {
    goalSubmissionId: '',
    reviewItems: [],
    steerItems: [],
    pendingPromptIds: [],
    holdSlashCommand: noop,
    actions,
  };
  const conversation = (selection, leafId) => {
    const draft = selection.kind === 'new';
    const snapshot = draft ? {} : { sessionId: selection.id, ...selection.route };
    return React.createElement(ConversationComposerDock, {
      snapshot,
      routeSnapshot: snapshot,
      sessionAddress: draft ? '' : selection.id,
      promotedDraftId: selection.promotedDraftId,
      transitioning: false,
      composerFocusRequest: 0,
      projects: RAIL_PROJECTS,
      showProjectSelector: draft,
      activeProjectPath: selection.projectPath ?? 'C:/work/app',
      activeProjectLabel: 'app',
      onClearProject: () => calls.push(['clear']),
      onSelectProject: (path) => calls.push(['project', path]),
      draftWorkflow: null,
      onDraftWorkflow: draft ? (workflow) => calls.push(['workflow', workflow]) : undefined,
      draftOrchestrationMode: draft ? 'none' : null,
      onDraftOrchestrationMode: draft ? (mode) => calls.push(['mode', mode]) : undefined,
      draftModelSelection: draft ? { provider: RAIL_MODEL.provider, model: RAIL_MODEL.model, effort: 'high' } : null,
      onDraftModelSelection: draft ? (selected) => calls.push(['model', selected]) : undefined,
      contextIndicator: null,
      usageReadout: null,
      goalIsland: null,
      onAddProject: (onAdded) => {
        calls.push(['add']);
        onAdded?.('C:/work/new');
      },
      onMoveSessionToProject: async (sessionId, path) => {
        calls.push(['move', sessionId, path]);
      },
      paneLeafId: leafId,
      draftMode: draft,
      draftId: draft ? selection.draftId : '',
      agentMode: false,
      reviewActive: true,
      dropTargetRef: { current: null },
      routeProject: snapshot.currentProject ?? 'C:/work/app',
      island,
      submission,
      settledItems: [],
      openFile: noop,
      recoveryScope: `${leafId}:${draft ? selection.draftId : selection.id}`,
      hasConversation: !draft,
    });
  };
  /** One pane: `selection` its shown tab; `retained` a conversation kept behind it; `rail` false for no panel;
   *  `covered` its panel under a dock at the pane's side. */
  const pane = ({ leafId, selection, retained = null, rail = true, covered = false }) =>
    React.createElement(
      'div',
      { key: leafId, className: 'probe-cell', 'data-leaf': leafId },
      rail &&
        React.createElement(SessionRailCard, {
          leafId,
          sessionId: selection.kind === 'session' ? selection.id : '',
          draftId: selection.kind === 'new' ? selection.draftId : '',
          width: 400,
          reserve: 408,
          covered,
        }),
      React.createElement('div', { 'data-conversation': 'shown' }, conversation(selection, leafId)),
      retained &&
        React.createElement(
          'div',
          { 'data-conversation': 'retained' },
          React.createElement(SurfaceActiveContext.Provider, { value: false }, conversation(retained, leafId))
        )
    );
  const settle = () =>
    act(async () => {
      for (let tick = 0; tick < 5; tick += 1) await new Promise((resolve) => setTimeout(resolve, 0));
    });
  const render = async (...panes) => {
    await act(async () => mounted.root.render(React.createElement(React.Fragment, null, ...panes.map(pane))));
    await settle();
  };
  const cell = (leafId) => mounted.document.querySelector(`[data-leaf="${leafId}"]`);
  const body = (leafId) => cell(leafId).querySelector('.session-rail-body');
  return { ...mounted, calls, pane, render, settle, cell, body };
}

function assertUsageIconOnly(container) {
  const row = container.querySelector('[data-category="info"] .session-rail-usage');
  assert.ok(row?.querySelector('svg.lucide-activity'), 'reserve the usage row with its activity icon');
  assert.equal(row.querySelector('.sr-only')?.textContent, 'Usage');
  assert.equal(row.textContent, 'Usage', 'no visible placeholder or numbers before the first reading');
  assert.equal(row.tagName, 'DIV');
}

const menuItemNamed = (document, label) =>
  [...document.querySelectorAll('[role^="menuitem"]')].find((item) => item.textContent.trim() === label);

test("a New Task's panel holds its Info alone, each row the draft's own; its composer draws none of them", async (t) => {
  const { getBranchIntent } = await import('./worktree-branch-model.ts');
  const view = await railPanes(t);
  const { document, calls } = view;
  const draft = { kind: 'new', draftId: 'd-rows' };
  // Without a panel the draft's composer carries its pickers and its model pill.
  await view.render({ leafId: 'bare', selection: draft, rail: false });
  const composer = () => view.cell('bare').querySelector('[data-conversation="shown"]');
  assert.ok(composer().querySelector('.composer-project-context'), 'the context bar, without a panel');
  assert.ok(composer().querySelector('.model-trigger'), 'the model pill, without a panel');

  await view.render({ leafId: 'bare', selection: draft });
  const rail = view.body('bare');
  assert.deepEqual(
    [...rail.querySelectorAll('[data-category]')].map((section) => section.dataset.category),
    ['info'],
    'Info alone: no Context, Goal, To-do, Agents, Shells, Changes or Git'
  );
  const usage = rail.querySelector('[data-category="info"] .session-rail-usage');
  assert.equal(usage.tagName, 'DIV');
  assert.equal(usage.querySelector('.session-rail-cut').textContent, 'Usage —', 'said beside the icon');
  const row = (title) => rail.querySelector(`button.session-rail-row.session-rail-pick[title="${title}"]`);
  for (const title of ['Branch and worktree', 'Workflow', 'Delegation mode']) {
    assert.ok(row(title), `the ${title} row`);
    assert.ok(row(title).querySelector(':scope > svg.session-rail-ic'), `${title}: the 14px mark`);
    assert.ok(row(title).querySelector(':scope > .session-rail-pk'), `${title}: the pick mark`);
  }
  // Project: the composer's project select, its folder mark before the draft's project.
  const project = rail.querySelector(
    '[data-category="info"] > .session-rail-bd > .session-rail-select button.mx-select-trigger'
  );
  assert.equal(project.getAttribute('role'), 'combobox');
  assert.equal(project.getAttribute('aria-label'), 'Project');
  assert.ok(project.querySelector('.mx-select-leading > svg'));
  assert.equal(project.querySelector('.mx-select-value').textContent, 'app');
  assert.equal(row('Workflow').querySelector('.session-rail-cut').textContent, 'Default');
  assert.equal(row('Delegation mode').querySelector('.session-rail-cut').textContent, 'Solo');
  assert.match(
    rail.querySelector('.session-rail-model button').textContent,
    /Rail draft model/,
    "the Model row: the draft's model"
  );
  // The composer draws none of it a second time.
  assert.equal(composer().querySelector('.composer-project-context'), null, 'no context bar');
  assert.equal(composer().querySelector('.composer-model-line'), null);
  assert.equal(composer().querySelector('.model-trigger'), null, 'no model pill');
  assert.ok(composer().querySelector('form.composer'), 'the composer itself');

  // Project: an arrow key opens its listbox in the body; a pick, no project and a new one stage the draft's.
  await act(async () =>
    project.dispatchEvent(new window.KeyboardEvent('keydown', { key: 'ArrowDown', bubbles: true }))
  );
  assert.equal(project.getAttribute('aria-expanded'), 'true');
  assert.equal(document.querySelector('.mx-menu[role="listbox"]').parentElement, document.body);
  assert.deepEqual(
    [...document.querySelectorAll('.mx-menu [role="option"]')].map((option) => option.textContent.trim()),
    ['No project', 'app', 'other', 'New project…']
  );
  await act(async () => optionNamed(document, 'other').click());
  await act(async () => project.click());
  await act(async () => optionNamed(document, 'No project').click());
  await act(async () => project.click());
  await act(async () => optionNamed(document, 'New project…').click());
  assert.deepEqual(calls.splice(0), [['project', 'C:/work/other'], ['clear'], ['add'], ['project', 'C:/work/new']]);

  // Workflow and delegation: the draft's own.
  await act(async () => row('Workflow').click());
  await act(async () => menuItemNamed(document, 'Review').click());
  await act(async () => row('Delegation mode').click());
  const swarm = [...document.querySelectorAll('[role^="menuitem"]')].find((item) => item.textContent.includes('Swarm'));
  await act(async () => swarm.click());
  assert.deepEqual(calls.splice(0), [
    ['workflow', { id: 'review', name: 'Review' }],
    ['mode', 'swarm'],
  ]);

  // Branch: the New Task branch tab; a pick is the draft's branch.
  await act(async () => row('Branch and worktree').click());
  await act(async () => document.querySelector('.branch-tab-host [data-branch="dev"]').click());
  assert.equal(getBranchIntent('d-rows')?.branch, 'dev');

  // Model: a picker request is the panel's Model row's; a pick stages the draft's route.
  let answered;
  await act(async () => {
    answered = requestOpenModelPicker();
  });
  assert.equal(answered, true);
  const effort = [...document.querySelectorAll('.route-sheet-row')].find((button) =>
    button.textContent.includes('Reasoning effort')
  );
  await act(async () => effort.click());
  await act(async () => menuItemNamed(document, 'Low').click());
  assert.equal(calls.at(-1)[0], 'model');
  assert.equal(calls.at(-1)[1].effort, 'low');
  await act(async () => view.root.render(null));
});

test('a draft changing projects keeps its Branch row while the new menu is loading', async (t) => {
  const next = Promise.withResolvers();
  let menu = RAIL_PROJECT_MENU;
  const view = await railPanes(t, () => menu);
  const draft = { kind: 'new', draftId: 'd-branch' };
  const show = (projectPath) => view.render({ leafId: 'branch', selection: { ...draft, projectPath } });
  await show('C:/work/app');
  const row = () => view.body('branch').querySelector('.session-rail-row:has(.lucide-git-branch)');
  assert.match(row().textContent, /main/);
  menu = next.promise;
  await show('C:/work/other');
  assert.ok(row(), 'loading the new project keeps the slot');
  assert.doesNotMatch(row().textContent, /main/);
  await act(async () => next.resolve({ ...RAIL_PROJECT_MENU, workspace: worktreeWorkspace({ branch: 'dev' }) }));
  assert.match(row().textContent, /dev/);
  await show('');
  assert.equal(row(), null);
});

test('the panel follows the live project before the session list catches up, including a move to no project', async (t) => {
  const view = await railPanes(t);
  const show = (route) => view.render({ leafId: 'move', selection: { kind: 'session', id: 'moving', route } });
  const project = () => view.body('move').querySelector('.session-rail-project .mx-select-value').textContent;
  await show({ currentProject: 'C:/work/other' });
  assert.equal(project(), 'other');
  await show({ currentProject: 'C:/task-workspace' });
  assert.equal(project(), 'No project');
  assert.equal(view.body('move').querySelector('.lucide-git-branch'), null);
});

test("a draft's first message keeps its panel: the same element, width and reserve, its Info now the session's", async (t) => {
  const { flushSync } = await import('react-dom');
  const view = await railPanes(t);
  await view.render({ leafId: 'promote', selection: { kind: 'new', draftId: 'd-send' } });
  const aside = view.cell('promote').querySelector('.session-rail');
  const content = aside.querySelector('.session-rail-content');
  const width = aside.style.width;
  const reserve = view.cell('promote').style.getPropertyValue('--session-rail-reserve');
  assert.ok(view.body('promote').querySelector('[data-category="info"] .session-rail-select'), "the draft's Info");
  assert.equal(view.body('promote').querySelector('.session-rail-project'), null);
  let firstFrame;
  await act(async () => {
    flushSync(() =>
      view.root.render(
        view.pane({ leafId: 'promote', selection: { kind: 'session', id: 'sent-session', promotedDraftId: 'd-send' } })
      )
    );
    // What the commit paints: the panel with its Info, never an empty one.
    firstFrame = {
      aside: view.cell('promote').querySelector('.session-rail'),
      info: Boolean(view.body('promote').querySelector('[data-category="info"]')),
    };
  });
  await view.settle();
  assert.equal(firstFrame.aside, aside, 'the panel element is not remounted');
  assert.ok(aside.querySelector('.session-rail-content') === content, 'the section motion host survives promotion');
  assert.equal(firstFrame.info, true, 'no frame without its Info');
  assert.equal(view.cell('promote').querySelector('.session-rail'), aside);
  assert.equal(aside.style.width, width);
  assert.equal(view.cell('promote').style.getPropertyValue('--session-rail-reserve'), reserve);
  assert.ok(view.body('promote').querySelector('.session-rail-project'), "the session's Project row");
  const composer = view.cell('promote').querySelector('[data-conversation="shown"]');
  assert.equal(composer.querySelector('.model-trigger'), null, 'the composer stays bare');
  await act(async () => view.root.render(null));
});

test("a draft beside a session: each pane's panel draws its own conversation, never a retained or another one", async (t) => {
  const view = await railPanes(t);
  // A draft's Project select stands alone; a session's sits in its move row.
  const draftInfo = (leafId) =>
    Boolean(view.body(leafId).querySelector('.session-rail-select')) &&
    !view.body(leafId).querySelector('.session-rail-project');
  const sessionInfo = (leafId) => Boolean(view.body(leafId).querySelector('.session-rail-project'));
  const infos = (leafId) => view.body(leafId).querySelectorAll('[data-category="info"]').length;
  await view.render(
    { leafId: 'left', selection: { kind: 'new', draftId: 'd-left' } },
    { leafId: 'right', selection: { kind: 'session', id: 's-right' }, retained: { kind: 'new', draftId: 'd-right' } }
  );
  assert.deepEqual([infos('left'), draftInfo('left'), sessionInfo('left')], [1, true, false], 'the draft pane');
  assert.deepEqual(
    [infos('right'), sessionInfo('right')],
    [1, true],
    'the session pane, its retained draft drawing nothing'
  );
  const retainedComposer = view.cell('right').querySelector('[data-conversation="retained"]');
  assert.ok(retainedComposer.querySelector('.model-trigger'), 'the retained draft keeps its own controls');
  // The tabs swap kinds in each pane.
  await view.render(
    { leafId: 'left', selection: { kind: 'session', id: 's-left' } },
    { leafId: 'right', selection: { kind: 'new', draftId: 'd-right' }, retained: { kind: 'session', id: 's-right' } }
  );
  assert.deepEqual([infos('left'), sessionInfo('left')], [1, true]);
  assert.deepEqual([infos('right'), draftInfo('right'), sessionInfo('right')], [1, true, false]);
  await act(async () => view.root.render(null));
});

const HIDDEN_SECTIONS_KEY = 'mixdog.desktop.session-rail-hidden.v1';
const SECTION_NAMES = ['Info', 'Context', 'Goal', 'To-do', 'Agents', 'Shell', 'Outputs', 'Changes', 'Git'];
/** The panel's section list: what the panel shows, the open menu's rows, and a pick in it. */
async function railSections(t, view, leafId) {
  const store = await import('./session-rail-folds.ts');
  t.after(() => {
    for (const id of store.SESSION_RAIL_CATEGORIES)
      if (!store.isSessionRailSectionShown(id)) store.toggleSessionRailSection(id);
    const last = store.SESSION_RAIL_CATEGORIES.at(-1);
    for (const id of store.SESSION_RAIL_CATEGORIES) store.moveSessionRailCategory(id, last, false);
  });
  const menu = () => view.document.querySelector('.dock-scm-context-menu[role="menu"]');
  const rightClick = async (target, init) => {
    const event = new window.MouseEvent('contextmenu', {
      button: 2,
      clientX: 30,
      clientY: 40,
      bubbles: true,
      cancelable: true,
      ...init,
    });
    await act(async () => target.dispatchEvent(event));
    return event;
  };
  return {
    store,
    menu,
    rightClick,
    shown: () => [...view.body(leafId).querySelectorAll('[data-category]')].map((section) => section.dataset.category),
    rows: () =>
      [...menu().querySelectorAll('[role="menuitemcheckbox"]')].map((row) => [
        row.textContent,
        row.getAttribute('aria-checked') === 'true',
      ]),
    choose: async (name) => {
      await act(async () => menuItemNamed(view.document, name).click());
      await view.settle();
    },
  };
}

/** The session's lane holds a context reading, which its Context section shows. */
async function giveContextReading(t, sessionId) {
  const { defaultSessionLaneStore: store } = await import('./session-lane-store.ts');
  store.setShownSessionIds([sessionId]);
  t.after(() => store.setShownSessionIds([]));
  store.apply({
    sessionId,
    snapshot: {
      sessionId,
      contextTokens: 200000,
      stats: { currentContextTokens: 80000, currentContextSource: 'last_api_request' },
    },
    frameSource: 'live',
  });
}

test('a right-click on a section title or the empty panel lists every section; unchecking hides one at once, checking puts it back in its place', async (t) => {
  const view = await railPanes(t);
  await giveContextReading(t, 'pick-session');
  await view.render({ leafId: 'pick', selection: { kind: 'session', id: 'pick-session' } });
  const sections = await railSections(t, view, 'pick');
  await act(async () => sections.store.moveSessionRailCategory('context', 'info', false));
  const before = sections.shown();
  assert.deepEqual(before.slice(0, 2), ['context', 'info']);
  assert.ok(!before.includes('goal'), 'the session has no goal');

  const title = view.body('pick').querySelector('[data-category="context"] .session-rail-tg');
  const click = await sections.rightClick(title);
  assert.equal(click.defaultPrevented, true);
  assert.deepEqual(
    sections.rows(),
    ['Context', 'Info', ...SECTION_NAMES.slice(2)].map((name) => [name, true]),
    'every section in the user’s order, the ones with nothing to show too'
  );
  await sections.choose('Context');
  assert.equal(sections.menu(), null, 'a choice closes the menu');
  assert.deepEqual(
    sections.shown(),
    before.filter((id) => id !== 'context')
  );
  assert.equal(window.localStorage.getItem(HIDDEN_SECTIONS_KEY), '["context"]');

  await sections.rightClick(view.body('pick'));
  assert.deepEqual(sections.rows().slice(0, 2), [
    ['Context', false],
    ['Info', true],
  ]);
  await sections.choose('Context');
  assert.deepEqual(sections.shown(), before, 'back in its place');
  await act(async () => view.root.render(null));
});

test('the context-menu key opens the section list from a section title and gives focus back', async (t) => {
  const view = await railPanes(t);
  await view.render({ leafId: 'keys', selection: { kind: 'session', id: 'keys-session' } });
  const sections = await railSections(t, view, 'keys');
  const title = view.body('keys').querySelector('[data-category="info"] .session-rail-tg');
  const key = async (target, init) => {
    const event = new window.KeyboardEvent('keydown', { bubbles: true, cancelable: true, ...init });
    await act(async () => target.dispatchEvent(event));
    return event;
  };
  for (const init of [{ key: 'ContextMenu' }, { key: 'F10', shiftKey: true }]) {
    title.focus();
    const event = await key(title, init);
    assert.equal(event.defaultPrevented, true);
    assert.equal(view.document.activeElement.dataset.actionId, 'info', 'focus lands on the first section');
    await key(view.document.activeElement, { key: 'ArrowDown' });
    assert.equal(view.document.activeElement.dataset.actionId, 'context');
    await key(view.document.activeElement, { key: 'Escape' });
    assert.equal(sections.menu(), null);
    assert.equal(view.document.activeElement, title);
  }
  await act(async () => view.root.render(null));
});

test('a menu of the section’s own, a link, a field and selected text keep their right-click', async (t) => {
  const view = await railPanes(t);
  await view.render({ leafId: 'own', selection: { kind: 'session', id: 'own-session' } });
  const sections = await railSections(t, view, 'own');
  const body = view.body('own');
  const add = (html) => {
    const host = document.createElement('div');
    host.innerHTML = html;
    body.append(host);
    t.after(() => host.remove());
    return host.firstElementChild;
  };
  const file = add('<span>report.md</span>');
  file.addEventListener('contextmenu', (event) => event.preventDefault());
  await sections.rightClick(file);
  assert.equal(sections.menu(), null, 'a row that opened its own menu');
  for (const html of ['<a href="https://mixdog.test/x">link</a>', '<input value="goal">', '<textarea></textarea>']) {
    const event = await sections.rightClick(add(html));
    assert.equal(sections.menu(), null, html);
    assert.equal(event.defaultPrevented, false, `${html}: the window’s own menu`);
  }
  const text = add('<p>selected words</p>');
  const range = { getClientRects: () => [{ left: 20, top: 30, right: 60, bottom: 50 }] };
  t.mock.method(window, 'getSelection', () => ({ isCollapsed: false, rangeCount: 1, getRangeAt: () => range }));
  const onText = await sections.rightClick(text);
  assert.equal(sections.menu(), null, 'on the selected text: Copy stays reachable');
  assert.equal(onText.defaultPrevented, false);
  await sections.rightClick(text, { clientX: 200 });
  assert.ok(sections.menu(), 'beside the selection');
  await act(async () => view.root.render(null));
});

test('while Info is hidden the composer takes the model and project pickers back; shown again, the panel does', async (t) => {
  const view = await railPanes(t);
  const sections = await railSections(t, view, 'pickers');
  const composer = () => view.cell('pickers').querySelector('[data-conversation="shown"]');
  const pickers = () => ({
    model: Boolean(composer().querySelector('.model-trigger')),
    project: Boolean(composer().querySelector('.composer-project-context')),
  });
  const toggleInfo = async () => {
    await sections.rightClick(view.body('pickers'));
    await sections.choose('Info');
  };
  await view.render({ leafId: 'pickers', selection: { kind: 'new', draftId: 'd-pickers' } });
  assert.deepEqual(pickers(), { model: false, project: false });
  await act(async () => sections.store.toggleSessionRailSection('context'));
  assert.equal(composer().querySelector('.composer-model-line'), null, 'a draft has no context to give back');
  await act(async () => sections.store.toggleSessionRailSection('context'));
  await toggleInfo();
  assert.deepEqual(sections.shown(), [], 'a draft’s panel holds nothing else');
  assert.deepEqual(pickers(), { model: true, project: true });
  await toggleInfo();
  assert.deepEqual(sections.shown(), ['info']);
  assert.deepEqual(pickers(), { model: false, project: false });

  await view.render({ leafId: 'pickers', selection: { kind: 'session', id: 'pickers-session' } });
  assert.equal(pickers().model, false);
  await toggleInfo();
  assert.ok(!sections.shown().includes('info'));
  assert.equal(pickers().model, true, 'the session’s model pill');
  let answered;
  await act(async () => {
    answered = requestOpenModelPicker();
  });
  assert.equal(answered, true, 'the pill answers a picker request');
  assert.ok(!sections.shown().includes('info'), 'and Info stays hidden');
  await act(async () => view.root.render(null));
});

test('beside its panel a new task’s island still shows what the user put there', async (t) => {
  const { applyPreset, getComposerLayout, moveItem, setComposerLayout } = await import('./composer-layout.ts');
  const view = await railPanes(t);
  const plain = applyPreset(getComposerLayout('new-task'), 'basic', 'new-task');
  setComposerLayout(moveItem(plain, 'model', { place: 'island-mid', beside: 0 }), 'new-task');
  const draft = { leafId: 'island', selection: { kind: 'new', draftId: 'd-island' } };
  const composer = () => view.cell('island').querySelector('[data-conversation="shown"]');
  for (const rail of [false, true]) {
    await view.render({ ...draft, rail });
    assert.ok(composer().querySelector('.composer-island .model-trigger'), `panel ${rail}`);
  }
  assert.ok(view.body('island').querySelector('[data-category="info"]'), 'the panel is open');
  assert.deepEqual(
    [...composer().querySelectorAll('.composer-model-line .composer-item')].map((item) => item.dataset.item),
    ['context'],
    'and has the rest of what the line would'
  );
  await act(async () => view.root.render(null));
});
test('with every section hidden the panel stays open and empty, and a right-click there brings them back', async (t) => {
  const view = await railPanes(t);
  const sections = await railSections(t, view, 'empty');
  window.localStorage.setItem(HIDDEN_SECTIONS_KEY, JSON.stringify(sections.store.SESSION_RAIL_CATEGORIES.slice(1)));
  await view.render({ leafId: 'empty', selection: { kind: 'session', id: 'empty-session' } });
  await sections.rightClick(view.body('empty'));
  await sections.choose('Info');
  assert.deepEqual(sections.shown(), []);
  const aside = view.cell('empty').querySelector('.session-rail');
  assert.equal(aside.hidden, false, 'the panel stays open');
  assert.equal(aside.style.width, '400px');
  await sections.rightClick(view.body('empty'));
  assert.deepEqual(
    sections.rows(),
    SECTION_NAMES.map((name) => [name, false])
  );
  await sections.choose('Info');
  assert.deepEqual(sections.shown(), ['info']);
  await act(async () => view.root.render(null));
});

test('a hidden section reads nothing: the context breakdown is asked for only while Context is shown', async (t) => {
  const view = await railPanes(t);
  const sections = await railSections(t, view, 'idle');
  const { invokeCapability } = window.mixdogDesktop;
  const asked = [];
  window.mixdogDesktop.invokeCapability = (request) => {
    asked.push(request.capability);
    return invokeCapability(request);
  };
  sections.store.toggleSessionRailSection('context');
  await giveContextReading(t, 'idle-session');
  await view.render({ leafId: 'idle', selection: { kind: 'session', id: 'idle-session' } });
  assert.ok(sections.shown().includes('info'));
  assert.ok(!asked.includes('contextStatus'), 'hidden: no read');
  await sections.rightClick(view.body('idle'));
  await sections.choose('Context');
  assert.ok(sections.shown().includes('context'));
  assert.ok(asked.includes('contextStatus'), 'shown: its breakdown is read');
  await act(async () => view.root.render(null));
});

test('a panel a dock covers runs nothing: no observer or read while covered; shown again it reads what it missed, its rows where its reader left them', async (t) => {
  const view = await railPanes(t);
  const { defaultSessionLaneStore: store } = await import('./session-lane-store.ts');
  const sessionId = 'covered-rail';
  // Every node an observer watches (the motion's, the edge fades', a row's size), as observe, unobserve and
  // disconnect leave it.
  const observing = new Map();
  const tracked = (Base) =>
    class extends Base {
      observe(target, options) {
        if (!observing.has(this)) observing.set(this, new Set());
        observing.get(this).add(target);
        return super.observe(target, options);
      }
      unobserve(target) {
        observing.get(this)?.delete(target);
        return super.unobserve(target);
      }
      disconnect() {
        observing.delete(this);
        return super.disconnect();
      }
    };
  window.MutationObserver = tracked(window.MutationObserver);
  globalThis.ResizeObserver = tracked(globalThis.ResizeObserver);
  const reads = [];
  const invoke = window.mixdogDesktop.invokeCapability;
  window.mixdogDesktop.invokeCapability = (request) => {
    if (request.capability === 'contextStatus') reads.push(request.sessionId);
    return invoke(request);
  };
  store.setShownSessionIds([sessionId]);
  t.after(() => store.setShownSessionIds([]));
  const reading = (tokens) =>
    store.apply({
      sessionId,
      snapshot: {
        sessionId,
        contextTokens: 200000,
        stats: { currentContextTokens: tokens, currentContextSource: 'last_api_request' },
      },
      frameSource: 'live',
    });
  reading(80000);
  const selection = { kind: 'session', id: sessionId };
  await view.render({ leafId: 'covered', selection });
  const aside = view.cell('covered').querySelector('.session-rail');
  const watched = () =>
    [...observing.values()].filter((targets) => [...targets].some((target) => aside.contains(target))).length;
  const body = view.body('covered');
  const info = body.querySelector('[data-category="info"]');
  assert.ok(body.querySelector('[data-category="context"]'), 'its Context shows the reading');
  assert.deepEqual(reads, [sessionId], 'and reads what the window holds');
  assert.ok(watched() > 0, 'shown, the panel watches its rows');
  body.scrollTop = 180;

  await view.render({ leafId: 'covered', selection, covered: true });
  assert.equal(aside.hidden, true, 'covered: not drawn');
  assert.equal(watched(), 0, 'covered: nothing watches it');
  reads.length = 0;
  await act(async () => reading(120000));
  await view.settle();
  assert.deepEqual(reads, [], 'covered: a new reading reads nothing');

  await view.render({ leafId: 'covered', selection });
  assert.equal(aside.hidden, false);
  assert.deepEqual(reads, [sessionId], 'shown again, it reads what it missed');
  assert.ok(watched() > 0, 'and watches its rows again');
  assert.equal(view.body('covered'), body);
  assert.equal(body.querySelector('[data-category="info"]'), info, 'the same rows');
  assert.equal(body.scrollTop, 180, 'where its reader left them');
  await act(async () => view.root.render(null));
});

test('TodoSection keeps Done collapsed when remaining reaches 0 and preserves DOM identity for surviving tasks', async (t) => {
  const { useSessionGoal } = await import('./SessionGoalIsland.tsx');
  const { TodoSection } = await import('./session-rail-goal.tsx');
  const { useSessionRailFolds } = await import('./session-rail-folds.ts');
  function Host({ snapshot }) {
    const model = useSessionGoal(snapshot);
    const folds = useSessionRailFolds(LEAD);
    return React.createElement(TodoSection, { model, folds, open: true, onToggle() {} });
  }
  const snap = (tasks) =>
    goalSnapshot(goalOf('active'), {
      phases: [{ name: 'Ship', tasks }],
      completed: tasks.filter((item) => item.status === 'completed').length,
      abandoned: 0,
      total: tasks.length,
    });
  const { document, root } = await mount(
    t,
    React.createElement(Host, {
      snapshot: snap([
        { content: 'first', status: 'in_progress' },
        { content: 'second', status: 'pending' },
      ]),
    })
  );
  const secondNode = [...document.querySelectorAll('[data-group="remaining"] .session-rail-row')].find(
    (node) => node.textContent === 'second'
  );
  assert.ok(secondNode);
  await act(async () =>
    root.render(
      React.createElement(Host, {
        snapshot: snap([
          { content: 'first', status: 'completed' },
          { content: 'second', status: 'in_progress' },
        ]),
      })
    )
  );
  const survivingNode = [...document.querySelectorAll('[data-group="remaining"] .session-rail-row')].find(
    (node) => node.textContent === 'second'
  );
  assert.equal(survivingNode, secondNode, 'surviving task keeps its DOM node when an earlier task finishes');
  await act(async () =>
    root.render(
      React.createElement(Host, {
        snapshot: snap([
          { content: 'first', status: 'completed' },
          { content: 'second', status: 'completed' },
        ]),
      })
    )
  );
  assert.equal(document.querySelector('[data-group="remaining"]'), null);
  const doneFold = document.querySelector('[data-category="todo"] [data-fold="done"]');
  assert.equal(doneFold.getAttribute('aria-expanded'), 'false', 'Done stays collapsed when remaining reaches 0');
  assert.equal(document.querySelectorAll('[data-group="done"] .session-rail-row').length, 0);
});

test('TurnReviewBar rail segment keeps cached ChangesSection visible while entryPending revalidates', async (t) => {
  const { TurnReviewBar } = await import('./TurnReview.tsx');
  const { ChangesSection } = await import('./session-rail-changes.tsx');
  const { setSessionChangesSource } = await import('./session-changes-store.ts');
  setSessionChangesSource('uncommitted');
  const cwd = 'C:/work/rail-swr';
  const turnReviewGate = Promise.withResolvers();
  let calls = 0;
  let turnReviewCalls = 0;
  const activeItems = [
    { id: 'u1', kind: 'user', text: 'update alpha' },
    { id: 't1', kind: 'tool', label: 'edit', completedAt: 1 },
  ];
  const renderBar = (busy) =>
    React.createElement(TurnReviewBar, {
      cwd,
      sessionId: 'sess-rail-swr',
      items: activeItems,
      active: true,
      busy,
      variant: 'segment',
      onOpen() {},
      renderSegment: (view) =>
        React.createElement(ChangesSection, { view, open: true, onToggle() {}, onOpenFile() {} }),
    });
  const { document, root } = await mount(t, renderBar(false), {
    gitStatus: async () => ({ repository: true, root: cwd, files: [] }),
    gitReview: async () => {
      calls += 1;
      return {
        repository: true,
        root: cwd,
        base: 'HEAD',
        files: [{ path: 'alpha.ts', status: 'M', additions: 3, deletions: 1, untracked: false, revision: `r${calls}` }],
      };
    },
    invokeCapability: async ({ capability }) => {
      if (capability === 'getTurnReviewDiff') {
        turnReviewCalls += 1;
        return turnReviewGate.promise;
      }
      return { value: null };
    },
  });
  await act(async () => new Promise((resolve) => setTimeout(resolve, 30)));
  // getTurnReviewDiff is genuinely in flight (reviewScope.hasActivity && entryPending === true), yet cached Changes stays visible.
  assert.equal(turnReviewCalls, 1, 'getTurnReviewDiff was requested for the active turn');
  assert.ok(
    document.querySelector('[data-category="changes"]'),
    'Changes section stays mounted while entryPending revalidates'
  );
  await act(async () => {
    turnReviewGate.resolve({ value: { files: [], historyTurns: [] } });
    await new Promise((resolve) => setTimeout(resolve, 30));
  });
  assert.ok(document.querySelector('[data-category="changes"]'), 'Changes section remains mounted after settle');
  await act(async () => root.render(null));
});

test('ContextSection keeps Compact stably mounted and disabled when compaction does not apply, and rail CSS keeps footers and transient shell stops single-row', async (t) => {
  const { ContextSection } = await import('./session-rail-info.tsx');
  const { document } = await mount(
    t,
    React.createElement(ContextSection, {
      open: true,
      onToggle() {},
      snapshot: {
        sessionId: 'sess-no-compact',
        busy: true,
        contextTokens: 200000,
        stats: { currentContextTokens: 40000, currentContextSource: 'last_api_request' },
      },
      onViewDetails() {},
    }),
    {
      invokeCapability: async () => ({
        value: {
          messages: { semantic: { system: { tokens: 10000 }, chat: { tokens: 30000 } } },
          request: { toolSchemaBreakdown: {} },
        },
      }),
    }
  );
  const buttons = [...document.querySelectorAll('[data-category="context"] .session-rail-ft button')];
  assert.equal(buttons.length, 2, 'Compact remains mounted even when compaction does not apply');
  assert.equal(buttons[0].disabled, true, 'Compact is disabled while unavailable');

  const { readFileSync } = await import('node:fs');
  const css = readFileSync(new URL('./session-rail.css', import.meta.url), 'utf8');
  assert.match(css, /\.session-rail-ft\s*\{[^}]*flex-wrap:\s*nowrap;/, 'footers stay single-row without wrapping');
  assert.match(
    css,
    /:has\(\[data-state="unconfirmed"\]\)/,
    'shell 2-row grid expansion is narrowed to unconfirmed termination rows'
  );
  assert.doesNotMatch(
    css,
    /:has\(> \.composer-island-row-actions > :not\(\[data-icon\]\)\)/,
    'transient Stopping/Retry buttons do not trigger 2-row shell expansion'
  );
});

test('SessionRail attaches its motion observer on initial mount and animates subsequent section arrivals and departures', async (t) => {
  const { default: SessionRail } = await import('./SessionRail.tsx');
  const { defaultSessionLaneStore: store } = await import('./session-lane-store.ts');
  const sessionId = 'rail-initial-motion';
  const observedTargets = new Set();
  const animations = [];
  const noop = () => {};

  const { document, root } = await mount(
    t,
    null,
    {
      invokeCapability: async () => ({ value: null }),
    },
    (win) => {
      win.CSS = { supports: () => true };
      const BaseObserver = win.MutationObserver;
      win.MutationObserver = class extends BaseObserver {
        observe(target, options) {
          observedTargets.add(target);
          return super.observe(target, options);
        }
      };
      win.HTMLElement.prototype.animate = function animate(frames) {
        const animation = {
          card: this.dataset.category,
          frames,
          cancelled: false,
          onfinish: null,
          cancel() {
            this.cancelled = true;
          },
          end() {
            this.onfinish?.();
          },
        };
        animations.push(animation);
        return animation;
      };
    }
  );

  store.setShownSessionIds([sessionId]);
  t.after(() => store.setShownSessionIds([]));
  const pushSnapshot = (tasks) =>
    store.apply({
      sessionId,
      snapshot: {
        sessionId,
        todo: tasks.length
          ? { phases: [{ name: 'Ship', tasks }], completed: 0, abandoned: 0, total: tasks.length }
          : null,
      },
      frameSource: 'live',
    });
  pushSnapshot([]);

  await act(async () =>
    root.render(
      React.createElement(SessionRail, {
        sessionId,
        reviewSessionId: sessionId,
        workspace: null,
        projectPath: '',
        projectLabel: '',
        routeProject: '',
        projects: [],
        agentMode: false,
        goalSubmissionId: '',
        reviewItems: [],
        reviewActive: false,
        reviewBusy: false,
        pendingInput: false,
        model: {
          available: false,
          selected: null,
          options: [],
          onSelect: noop,
        },
        sessionChoices: [],
        onOpenCommandSurface: noop,
      })
    )
  );

  const content = document.querySelector('.session-rail-content');
  assert.ok(content, 'SessionRail renders .session-rail-content');
  assert.equal(observedTargets.has(content), true, 'motion MutationObserver must attach on initial mount');
  assert.deepEqual(animations, [], 'initial sections stand without animating');

  await act(async () => {
    pushSnapshot([{ content: 'Ship fix', status: 'in_progress' }]);
    await new Promise((resolve) => setTimeout(resolve, 20));
  });
  assert.ok(document.querySelector('[data-category="todo"]'), 'todo section mounted');
  assert.ok(
    animations.some((a) => a.card === 'todo' && a.frames[0].height === '0px' && a.frames[1].height === 'auto'),
    'subsequent section arrival animates after initial mount'
  );

  await act(async () => {
    for (const animation of animations) animation.end();
    pushSnapshot([]);
    await new Promise((resolve) => setTimeout(resolve, 20));
  });
  assert.ok(
    animations.some((a) => a.card === 'todo' && a.frames[1].height === '0px'),
    'subsequent section departure animates after initial mount'
  );
  await act(async () => root.render(null));
});

test('useSessionRailOpen flips false when a rail slot becomes covered or closes', async (t) => {
  const { root, document } = installTestDom(t, { html: '<!doctype html><div id="root"></div>', rootId: 'root' });
  const { publishSessionRailSlot, useSessionRailOpen } = await import('./session-rail-layout.ts');
  const states = [];
  function Probe() {
    const open = useSessionRailOpen('rail-open-leaf');
    states.push(open);
    return null;
  }
  const el = document.createElement('div');
  t.after(() => publishSessionRailSlot('rail-open-leaf', null));
  await act(async () => {
    root.render(React.createElement(Probe));
  });
  assert.equal(states.at(-1), false, 'closed before a slot is published');
  await act(async () => {
    publishSessionRailSlot('rail-open-leaf', { element: el, sessionId: 's1', draftId: '', covered: false });
  });
  assert.equal(states.at(-1), true, 'open when mounted and uncovered');
  await act(async () => {
    publishSessionRailSlot('rail-open-leaf', { element: el, sessionId: 's1', draftId: '', covered: true });
  });
  assert.equal(states.at(-1), false, 'flips false when covered by a side dock');
  await act(async () => {
    publishSessionRailSlot('rail-open-leaf', { element: el, sessionId: 's1', draftId: '', covered: false });
  });
  assert.equal(states.at(-1), true, 'flips back to true when uncovered');
  await act(async () => {
    publishSessionRailSlot('rail-open-leaf', null);
  });
  assert.equal(states.at(-1), false, 'flips false directly from open when closed');
  await act(async () => root.render(null));
});

test('Context persists per-session row height across restarts without guessing for unseen sessions', async (t) => {
  const { ContextSection, SESSION_RAIL_CONTEXT_PARTS_KEY } = await import('./session-rail-info.tsx');
  let resolveStatus;
  const { document, root } = await mount(
    t,
    React.createElement(ContextSection, {
      open: true,
      onToggle() {},
      snapshot: {
        sessionId: 'reopen-known-session',
        contextTokens: 200000,
        stats: { currentContextTokens: 40000, currentContextSource: 'last_api_request' },
      },
      onViewDetails() {},
    }),
    {
      invokeCapability: () =>
        new Promise((resolve) => {
          resolveStatus = resolve;
        }),
    },
    (win) => {
      win.localStorage.setItem(SESSION_RAIL_CONTEXT_PARTS_KEY, JSON.stringify({ 'reopen-known-session': 5 }));
    }
  );
  const body = () => document.querySelector('[data-category="context"] .session-rail-context');
  assert.equal(body().style.minHeight, '144px', 'known session reserves 14 + 5 * 26 px immediately after restart');

  await act(async () => {
    resolveStatus({
      value: {
        messages: { semantic: { system: { tokens: 2000 }, chat: { tokens: 10000 } } },
        request: { toolSchemaBreakdown: { code: { tokens: 3000 } } },
      },
    });
    await Promise.resolve();
  });
  assert.equal(body().style.minHeight, '', 'minHeight clears once rows render');
  assert.equal(
    JSON.parse(window.localStorage.getItem(SESSION_RAIL_CONTEXT_PARTS_KEY))['reopen-known-session'],
    3,
    'persisted row count updates to latest category count'
  );

  // Truly unseen session still never borrows height from persisted sessions.
  await act(async () => {
    root.render(
      React.createElement(ContextSection, {
        open: true,
        onToggle() {},
        snapshot: {
          sessionId: 'truly-unseen-after-boot',
          contextTokens: 200000,
          stats: { currentContextTokens: 40000, currentContextSource: 'last_api_request' },
        },
        onViewDetails() {},
      })
    );
  });
  assert.equal(body().style.minHeight, '', 'unseen session never guesses minHeight from persisted sessions');
  await act(async () => root.render(null));
});

test('Context persisted row counts enforce bounded LRU cap at 200 sessions and refresh recency on revisit', async (t) => {
  const { ContextSection, SESSION_RAIL_CONTEXT_PARTS_KEY } = await import('./session-rail-info.tsx');
  const seeded = {};
  for (let i = 0; i < 200; i += 1) seeded[`lru-old-${i}`] = 3;

  const threeCategories = {
    value: {
      messages: { semantic: { system: { tokens: 2000 }, chat: { tokens: 10000 } } },
      request: { toolSchemaBreakdown: { code: { tokens: 3000 } } },
    },
  };
  const { root } = await mount(
    t,
    React.createElement(ContextSection, {
      open: true,
      onToggle() {},
      snapshot: {
        sessionId: 'lru-old-0',
        contextTokens: 200000,
        stats: { currentContextTokens: 40000, currentContextSource: 'last_api_request' },
      },
      onViewDetails() {},
    }),
    { invokeCapability: async () => threeCategories },
    (win) => {
      win.localStorage.setItem(SESSION_RAIL_CONTEXT_PARTS_KEY, JSON.stringify(seeded));
    }
  );
  // Revisiting lru-old-0 with the same count (3) refreshes its LRU recency so the next new session evicts lru-old-1.
  await act(async () => {
    root.render(
      React.createElement(ContextSection, {
        open: true,
        onToggle() {},
        snapshot: {
          sessionId: 'lru-newest-200',
          contextTokens: 200000,
          stats: { currentContextTokens: 40000, currentContextSource: 'last_api_request' },
        },
        onViewDetails() {},
      })
    );
    await Promise.resolve();
  });
  const stored = JSON.parse(window.localStorage.getItem(SESSION_RAIL_CONTEXT_PARTS_KEY));
  assert.equal(Object.keys(stored).length, 200, 'bounded LRU keeps at most 200 sessions');
  assert.equal(stored['lru-old-0'], 3, 'revisited session keeps its slot even when row count did not change');
  assert.equal(stored['lru-old-1'], undefined, 'least recently visited entry evicted');
  assert.equal(stored['lru-newest-200'], 3, 'newest entry persisted');
  await act(async () => root.render(null));
});

test('Context persisted row counts prioritize in-memory updates when localStorage is readable but rejects writes', async (t) => {
  const { ContextSection, SESSION_RAIL_CONTEXT_PARTS_KEY } = await import('./session-rail-info.tsx');
  const pending = [];
  const backing = new Map([[SESSION_RAIL_CONTEXT_PARTS_KEY, JSON.stringify({ 'quota-stale-session': 5 })]]);
  const { document, root } = await mount(
    t,
    React.createElement(ContextSection, {
      open: true,
      onToggle() {},
      snapshot: {
        sessionId: 'quota-stale-session',
        provider: 'openai',
        model: 'gpt-5',
        contextTokens: 200000,
        stats: { currentContextTokens: 40000, currentContextSource: 'last_api_request' },
      },
      onViewDetails() {},
    }),
    {
      invokeCapability: (request) => {
        if (request?.capability !== 'contextStatus') return Promise.resolve({ value: null });
        return new Promise((resolve) => {
          pending.push(resolve);
        });
      },
    },
    (win) => {
      const storage = {
        getItem(key) {
          return backing.get(key) ?? null;
        },
        setItem() {
          throw new Error('QuotaExceededError');
        },
      };
      Object.defineProperty(win, 'localStorage', {
        configurable: true,
        get() {
          return storage;
        },
      });
    }
  );
  const body = () => document.querySelector('[data-category="context"] .session-rail-context');
  assert.equal(body().style.minHeight, '144px', 'initial mount reserves the readable persisted 5-row height');

  await act(async () => {
    pending.shift()({
      value: {
        sessionId: 'quota-stale-session',
        provider: 'openai',
        model: 'gpt-5',
        messages: { semantic: { system: { tokens: 2000 }, chat: { tokens: 10000 } } },
        request: { toolSchemaBreakdown: { code: { tokens: 3000 } } },
      },
    });
    await Promise.resolve();
  });
  assert.equal(document.querySelectorAll('[data-category="context"] .session-rail-part').length, 3);

  // Switch routes so cached status is no longer drawable and ContextSection must reserve height while loading.
  await act(async () => {
    root.render(
      React.createElement(ContextSection, {
        open: true,
        onToggle() {},
        snapshot: {
          sessionId: 'quota-stale-session',
          provider: 'anthropic',
          model: 'claude-4',
          contextTokens: 200000,
          stats: { currentContextTokens: 42000, currentContextSource: 'last_api_request' },
        },
        onViewDetails() {},
      })
    );
  });
  assert.equal(
    body().style.minHeight,
    '92px',
    'in-memory 3-row count (14 + 3 * 26) overrides stale persisted 5-row count after failed storage write'
  );

  // Another window adding an unrelated session evicts this session from persisted storage without wiping its in-memory override.
  backing.set('mixdog.desktop.session-rail-context-parts.v1', JSON.stringify({ 'other-window-session': 4 }));
  await act(async () => {
    root.render(
      React.createElement(ContextSection, {
        open: true,
        onToggle() {},
        snapshot: {
          sessionId: 'quota-stale-session',
          provider: 'google',
          model: 'gemini-3',
          contextTokens: 200000,
          stats: { currentContextTokens: 43000, currentContextSource: 'last_api_request' },
        },
        onViewDetails() {},
      })
    );
  });
  assert.equal(
    body().style.minHeight,
    '92px',
    'external storage eviction does not drop the failed-write in-memory override'
  );
  while (pending.length > 0) {
    await act(async () => {
      pending.shift()({ value: null });
      await Promise.resolve();
    });
  }
  await act(async () => root.render(null));
});

test('Context persisted row counts tolerate throwing localStorage', async (t) => {
  const { ContextSection } = await import('./session-rail-info.tsx');
  let resolveThrowing;
  const { document: doc2, root: root2 } = await mount(
    t,
    React.createElement(ContextSection, {
      open: true,
      onToggle() {},
      snapshot: {
        sessionId: 'throwing-storage-session',
        contextTokens: 200000,
        stats: { currentContextTokens: 40000, currentContextSource: 'last_api_request' },
      },
      onViewDetails() {},
    }),
    {
      invokeCapability: () =>
        new Promise((resolve) => {
          resolveThrowing = resolve;
        }),
    },
    (win) => {
      Object.defineProperty(win, 'localStorage', {
        configurable: true,
        get() {
          return {
            getItem() {
              throw new Error('blocked');
            },
            setItem() {
              throw new Error('quota');
            },
          };
        },
      });
    }
  );
  assert.equal(
    doc2.querySelector('[data-category="context"] .session-rail-context').style.minHeight,
    '',
    'throwing storage still renders cleanly'
  );
  await act(async () => {
    resolveThrowing({
      value: {
        messages: { semantic: { system: { tokens: 2000 }, chat: { tokens: 10000 } } },
      },
    });
    await Promise.resolve();
  });
  assert.equal(doc2.querySelectorAll('[data-category="context"] .session-rail-part').length, 2);
  await act(async () => root2.render(null));
});

test('warmSessionContextStatus respects rail visibility and deduplicates with targeted prefetch without duplicate IPC', async (t) => {
  const {
    ContextSection,
    contextRouteKey,
    onContextStatusPrefetchSettled,
    prefetchContextStatus,
    warmSessionContextStatus,
  } = await import('./session-rail-info.tsx');
  const { publishSessionRailSlot } = await import('./session-rail-layout.ts');
  const { defaultSessionLaneStore } = await import('./session-lane-store.ts');
  const { setSessionPanelShown } = await import('./side-panel-preferences.ts');
  const { document, root } = installTestDom(t, {
    rootId: 'root',
    expose: ['HTMLElement', 'Node', 'Event', 'CustomEvent', 'MutationObserver'],
  });
  const asked = [];
  const resolvers = [];
  window.mixdogDesktop = {
    invokeCapability: (request) => {
      if (request?.capability !== 'contextStatus') return Promise.resolve({ value: null });
      asked.push(request);
      return new Promise((resolve) => {
        resolvers.push(resolve);
      });
    },
  };
  const leafId = 'warm-visibility-leaf';
  const railHost = document.createElement('div');
  t.after(() => {
    publishSessionRailSlot(leafId, null);
    defaultSessionLaneStore.clear();
    setSessionPanelShown(true);
  });

  setSessionPanelShown(true);
  // No mounted rail slot: skipped.
  warmSessionContextStatus('unmounted-rail-session', { leafId });
  assert.equal(asked.length, 0, 'unmounted rail slot skips context warmup');

  // Covered rail slot (narrow pane or open right-side dock): skipped even though global preference is enabled.
  publishSessionRailSlot(leafId, { element: railHost, sessionId: 'other', draftId: '', covered: true });
  warmSessionContextStatus('covered-rail-session', { leafId });
  assert.equal(asked.length, 0, 'covered rail slot skips context warmup');

  // Uncovered rail slot still skips rooms and hidden global preference.
  publishSessionRailSlot(leafId, { element: railHost, sessionId: 'other', draftId: '', covered: false });
  warmSessionContextStatus('sess_room_abcdef12', { leafId });
  assert.equal(asked.length, 0, 'group rooms are skipped');

  setSessionPanelShown(false);
  warmSessionContextStatus('hidden-rail-session', { leafId });
  assert.equal(asked.length, 0, 'hidden session rail skips context warmup');

  setSessionPanelShown(true);
  const { toggleSessionRailSection } = await import('./session-rail-folds.ts');
  toggleSessionRailSection('context');
  warmSessionContextStatus('hidden-context-section', { leafId });
  assert.equal(asked.length, 0, 'a hidden Context section skips context warmup');
  toggleSessionRailSection('context');

  // 1. Known lane measurement at click warmup -> targeted prefetch shares the exact single IPC.
  setSessionPanelShown(true);
  const routeKey = contextRouteKey('openai', 'gpt-5');
  defaultSessionLaneStore.apply({
    sessionId: 'warm-known-lane',
    snapshot: {
      sessionId: 'warm-known-lane',
      provider: 'openai',
      model: 'gpt-5',
      contextTokens: 200000,
      stats: { currentContextTokens: 40000, currentContextSource: 'last_api_request', currentContextUpdatedAt: 1234 },
      items: [],
    },
  });
  warmSessionContextStatus('warm-known-lane', { leafId });
  assert.equal(asked.length, 1, 'known-lane warmup dispatches one IPC');
  const ownerKnown = {};
  const releaseKnown = prefetchContextStatus('warm-known-lane', 40000, {
    source: 'last_api_request',
    updatedAt: 1234,
    routeKey,
    owner: ownerKnown,
  });
  t.after(releaseKnown);
  assert.equal(asked.length, 1, 'targeted pane prefetch joins known-lane warmup with zero duplicate IPC');
  let knownSettled = '';
  onContextStatusPrefetchSettled(
    'warm-known-lane',
    (reason) => {
      knownSettled = reason;
    },
    40000,
    { source: 'last_api_request', updatedAt: 1234, routeKey, owner: ownerKnown }
  );
  await act(async () => {
    resolvers.shift()({
      value: {
        sessionId: 'warm-known-lane',
        provider: 'openai',
        model: 'gpt-5',
        measurement: { tokens: 40000, source: 'last_api_request', updatedAt: 1234 },
        messages: { semantic: { system: { tokens: 2000 }, chat: { tokens: 10000 } } },
      },
    });
    await Promise.resolve();
  });
  assert.equal(knownSettled, 'settled', 'shared warmup settles targeted waiter');

  // 2. Cold lane at click warmup -> lane arrives mid-flight -> targeted prefetch promotes the unleased warmup with 1 IPC total.
  const askedBeforeCold = asked.length;
  warmSessionContextStatus('warm-cold-to-targeted', { leafId });
  assert.equal(asked.length, askedBeforeCold + 1, 'cold warmup dispatches one IPC');
  const ownerCold = {};
  const releaseCold = prefetchContextStatus('warm-cold-to-targeted', 45000, {
    source: 'last_api_request',
    updatedAt: 5678,
    routeKey,
    owner: ownerCold,
  });
  t.after(releaseCold);
  assert.equal(
    asked.length,
    askedBeforeCold + 1,
    'targeted prefetch promotes in-flight unleased warmup instead of cancelling and firing a duplicate IPC'
  );
  let coldSettled = '';
  onContextStatusPrefetchSettled(
    'warm-cold-to-targeted',
    (reason) => {
      coldSettled = reason;
    },
    45000,
    { source: 'last_api_request', updatedAt: 5678, routeKey, owner: ownerCold }
  );
  await act(async () => {
    root.render(
      React.createElement(ContextSection, {
        open: true,
        onToggle() {},
        prefetchOwner: ownerCold,
        snapshot: {
          sessionId: 'warm-cold-to-targeted',
          provider: 'openai',
          model: 'gpt-5',
          contextTokens: 200000,
          stats: {
            currentContextTokens: 45000,
            currentContextSource: 'last_api_request',
            currentContextUpdatedAt: 5678,
          },
        },
        onViewDetails() {},
      })
    );
  });
  assert.equal(asked.length, askedBeforeCold + 1, 'ContextSection adopts the promoted warmup with no extra IPC');
  await act(async () => {
    resolvers.shift()({
      value: {
        sessionId: 'warm-cold-to-targeted',
        provider: 'openai',
        model: 'gpt-5',
        measurement: { tokens: 45000, source: 'last_api_request', updatedAt: 5678 },
        messages: { semantic: { system: { tokens: 2000 }, chat: { tokens: 10000 } } },
      },
    });
    await Promise.resolve();
  });
  assert.equal(coldSettled, 'settled', 'promoted warmup settles targeted waiter');
  assert.equal(document.querySelectorAll('[data-category="context"] .session-rail-part').length, 2);

  // 3. Cold lane at click warmup -> preparing pane leases untargeted warmup -> first lane arrives with valid limit and pending/null reading -> promotes warmup with 1 IPC.
  const askedBeforePending = asked.length;
  warmSessionContextStatus('warm-cold-to-pending', { leafId });
  assert.equal(asked.length, askedBeforePending + 1, 'cold warmup dispatches one IPC');
  const ownerPending = {};
  const releaseUntargetedLease = prefetchContextStatus('warm-cold-to-pending', undefined, {
    owner: ownerPending,
  });
  t.after(releaseUntargetedLease);
  assert.equal(asked.length, askedBeforePending + 1, 'preparing pane leases in-flight cold warmup without extra IPC');
  const releasePending = prefetchContextStatus('warm-cold-to-pending', null, {
    source: 'pending',
    routeKey,
    owner: ownerPending,
  });
  t.after(releasePending);
  assert.equal(
    asked.length,
    askedBeforePending + 1,
    'pending null reading promotes owner-leased cold warmup without duplicate IPC'
  );
  await act(async () => {
    resolvers.shift()({
      value: {
        sessionId: 'warm-cold-to-pending',
        provider: 'openai',
        model: 'gpt-5',
        messages: { semantic: { system: { tokens: 2000 } } },
      },
    });
    await Promise.resolve();
  });

  // 4. Destination session with a held open right-side dock skips warmup even when the outgoing pane is uncovered.
  const { PANE_DOCK_FILES_SURFACE, PANE_SIDE_DOCK_KEY } = await import('./pane-side-dock-model.ts');
  const folder = { project: 'C:/p', rel: 'src', nonce: 1 };
  window.localStorage.setItem(
    PANE_SIDE_DOCK_KEY,
    JSON.stringify({
      [leafId]: {
        open: false,
        owner: 'other',
        surface: PANE_DOCK_FILES_SURFACE,
        folder,
        held: { 'dest-covered-session': { open: true, surface: PANE_DOCK_FILES_SURFACE, folder } },
      },
    })
  );
  const askedBeforeDestCovered = asked.length;
  warmSessionContextStatus('dest-covered-session', { leafId });
  assert.equal(asked.length, askedBeforeDestCovered, 'destination session with open right-side dock skips warmup');
  window.localStorage.removeItem(PANE_SIDE_DOCK_KEY);
  warmSessionContextStatus('dest-with-changes', {
    leafId,
    dockOpen: (leaf, session) => leaf === leafId && session === 'dest-with-changes',
  });
  assert.equal(asked.length, askedBeforeDestCovered, 'a live Changes panel covers the rail without a stored dock');

  await act(async () => root.render(null));
});

test('warmSessionContextStatus cleanup cancels only an unowned unadopted warmup it created', async (t) => {
  const { contextRouteKey, hasDrawableContextStatus, prefetchContextStatus, warmSessionContextStatus } = await import(
    './session-rail-info.tsx'
  );
  const { publishSessionRailSlot } = await import('./session-rail-layout.ts');
  const { setSessionPanelShown } = await import('./side-panel-preferences.ts');
  const { document } = installTestDom(t, {
    rootId: 'root',
    expose: ['HTMLElement', 'Node', 'Event', 'CustomEvent', 'MutationObserver'],
  });
  const asked = [];
  const resolvers = [];
  window.mixdogDesktop = {
    invokeCapability: (request) => {
      if (request?.capability !== 'contextStatus') return Promise.resolve({ value: null });
      asked.push(request.sessionId);
      return new Promise((resolve) => resolvers.push(resolve));
    },
  };
  const leafId = 'warm-cancel-leaf';
  const railHost = document.createElement('div');
  publishSessionRailSlot(leafId, { element: railHost, sessionId: 'other', draftId: '', covered: false });
  setSessionPanelShown(true);
  t.after(() => {
    publishSessionRailSlot(leafId, null);
    setSessionPanelShown(true);
  });

  const flushPrefetch = () => new Promise((resolve) => setTimeout(resolve, 0));
  const routeKey = contextRouteKey('openai', 'gpt-5');
  // 1. Unowned warmup cancelled before settle discards its late response.
  const cancelUnowned = warmSessionContextStatus('warm-cancel-unowned', { leafId });
  assert.equal(typeof cancelUnowned, 'function');
  assert.equal(asked.length, 1);
  cancelUnowned();
  resolvers.shift()({
    value: {
      sessionId: 'warm-cancel-unowned',
      provider: 'openai',
      model: 'gpt-5',
      measurement: { tokens: 12000, source: 'last_api_request', updatedAt: 101 },
      messages: { semantic: { system: { tokens: 1000 }, chat: { tokens: 4000 } } },
    },
  });
  await flushPrefetch();
  assert.equal(
    hasDrawableContextStatus('warm-cancel-unowned', 12000, {
      source: 'last_api_request',
      updatedAt: 101,
      routeKey,
    }),
    false,
    'cancelling an unowned warmup prevents its reply from entering prefetched cache'
  );

  // 2. Once leased by a pane, the warmup cleanup leaves that pane's prefetch intact.
  const cancelLeased = warmSessionContextStatus('warm-cancel-leased', { leafId });
  const owner = {};
  const releaseLease = prefetchContextStatus('warm-cancel-leased', undefined, { owner });
  t.after(releaseLease);
  cancelLeased();
  resolvers.shift()({
    value: {
      sessionId: 'warm-cancel-leased',
      provider: 'openai',
      model: 'gpt-5',
      measurement: { tokens: 15000, source: 'last_api_request', updatedAt: 102 },
      messages: { semantic: { system: { tokens: 1000 }, chat: { tokens: 5000 } } },
    },
  });
  await flushPrefetch();
  assert.equal(
    hasDrawableContextStatus('warm-cancel-leased', 15000, {
      source: 'last_api_request',
      updatedAt: 102,
      routeKey,
      owner,
    }),
    true,
    'pane lease protects the shared warmup from an unowned cleanup'
  );

  // 3. A second warmup joining an already in-flight entry does not cancel the original entry.
  const ownerExisting = {};
  const releaseExisting = prefetchContextStatus('warm-cancel-joined', undefined, { owner: ownerExisting });
  t.after(releaseExisting);
  const cancelJoined = warmSessionContextStatus('warm-cancel-joined', { leafId });
  assert.equal(asked.filter((id) => id === 'warm-cancel-joined').length, 1);
  cancelJoined();
  resolvers.shift()({
    value: {
      sessionId: 'warm-cancel-joined',
      provider: 'openai',
      model: 'gpt-5',
      measurement: { tokens: 18000, source: 'last_api_request', updatedAt: 103 },
      messages: { semantic: { system: { tokens: 1000 }, chat: { tokens: 6000 } } },
    },
  });
  await flushPrefetch();
  assert.equal(
    hasDrawableContextStatus('warm-cancel-joined', 18000, {
      source: 'last_api_request',
      updatedAt: 103,
      routeKey,
      owner: ownerExisting,
    }),
    true,
    'cancelling a joined warmup leaves the original entry intact'
  );
});

test('session-rail.css matches the model loading placeholder height to the rail row height', async () => {
  const { readFileSync } = await import('node:fs');
  const css = readFileSync(new URL('./session-rail.css', import.meta.url), 'utf8');
  assert.match(
    css,
    /\.session-rail-model\s*>\s*\.route-controls\s*>\s*\.initial-surface--control\s*\{[^}]*height:\s*var\(--session-rail-row\)/,
    'model loading placeholder inside the session rail must match --session-rail-row (32px)'
  );
});

function makeStreamingContextStatus(
  sessionId,
  { tokens, updatedAt, count = 5, provider = 'openai', model = 'gpt-5', compactCount = 0 } = {}
) {
  return {
    value: {
      sessionId,
      provider,
      model,
      usedTokens: tokens,
      usedSource: 'last_api_request',
      measurement: { tokens, source: 'last_api_request', updatedAt },
      compaction: { compactCount },
      messages: {
        semantic: {
          ...(count >= 1 ? { chat: { tokens: 20000 } } : {}),
          ...(count >= 2 ? { system: { tokens: 10000 } } : {}),
          ...(count >= 5 ? { reasoning: { tokens: 5000 } } : {}),
        },
      },
      request: {
        toolSchemaBreakdown: {
          ...(count >= 3 ? { code: { tokens: 8000 } } : {}),
          ...(count >= 4 ? { mcp: { tokens: 7000 } } : {}),
          ...(count >= 6 ? { skills: { tokens: 4000 } } : {}),
        },
      },
    },
  };
}

async function mountStreamingContext(t) {
  const { ContextSection, SESSION_RAIL_CONTEXT_PARTS_KEY } = await import('./session-rail-info.tsx');
  const pending = [];
  const reading = (tokens, updatedAt) => ({
    currentContextTokens: tokens,
    currentContextSource: 'last_api_request',
    currentContextUpdatedAt: updatedAt,
  });
  const element = (snapshot, open = true) =>
    React.createElement(ContextSection, {
      open,
      onToggle() {},
      snapshot: { contextTokens: 200000, provider: 'openai', model: 'gpt-5', ...snapshot },
      onViewDetails() {},
    });
  const { document, root } = await mount(t, null, {
    invokeCapability: (request) => {
      if (request?.capability !== 'contextStatus') return Promise.resolve({ value: null });
      return new Promise((resolve, reject) => pending.push({ resolve, reject }));
    },
  });
  const render = (snapshot, open = true) => act(async () => root.render(element(snapshot, open)));
  const settle = async (fn) => {
    assert.equal(pending.length, 1);
    await act(async () => {
      fn(pending.shift());
      await Promise.resolve();
    });
  };
  const body = () => document.querySelector('[data-category="context"] .session-rail-context');
  const partCount = () => document.querySelectorAll('[data-category="context"] .session-rail-part').length;
  return { document, root, pending, reading, element, render, settle, body, partCount, SESSION_RAIL_CONTEXT_PARTS_KEY };
}

test('Context lists the same kinds from one reading of a running turn to the next, with no room under them, as the window does', async (t) => {
  const { ContextBody } = await import('./ContextBody.tsx');
  const { renderToStaticMarkup } = await import('react-dom/server');
  const { document, reading, render, settle, body } = await mountStreamingContext(t);
  const sid = 'stream-claude';
  const status = (tokens, updatedAt, conversation) => ({
    sessionId: sid,
    contextWindow: 200000,
    measurement: { tokens, source: 'last_api_request', updatedAt },
    inspection: {
      revision: `r${updatedAt}`,
      entries: [],
      categories: [
        ...conversation,
        ['system', 30000, 'mixed'],
        ['tools', 8000, 'provider'],
        ['skills', 4200, 'provider'],
        ['reasoning', 0],
        ['mcp', 0],
      ].map(([key, held, tokenSource]) => ({ key, label: key, tokens: held, tokenSource, count: 1 })),
      calibration: { source: 'provider', measuredTokens: tokens },
      estimatedTokens: tokens,
    },
  });
  const keys = () =>
    [...document.querySelectorAll('[data-category="context"] .session-rail-part')].map((row) => row.dataset.contextKey);
  const kinds = ['toolResults', 'system', 'assistant', 'tools', 'skills', 'user'];
  const first = status(100000, 1, [
    ['toolResults', 36994],
    ['assistant', 20000],
    ['user', 806],
  ]);
  await render({ sessionId: sid, busy: true, stats: reading(100000, 1) });
  await settle((item) => item.resolve({ value: first }));
  assert.deepEqual(keys(), kinds);

  const snapshot = { sessionId: sid, contextTokens: 200000, busy: true, stats: reading(109000, 2) };
  await render(snapshot);
  assert.equal(body().getAttribute('data-refreshing'), 'true');
  assert.deepEqual(keys(), kinds, 'the new total brings no row before its breakdown is read');
  assert.equal(body().style.minHeight, '');
  const details = document.createElement('div');
  details.innerHTML = renderToStaticMarkup(React.createElement(ContextBody, { status: first, snapshot }));
  const listed = [...details.querySelectorAll('.context-mix-list .context-mix-row')];
  assert.deepEqual(
    listed.map((row) => row.dataset.contextKey),
    kinds
  );
  assert.equal(
    listed.reduce((sum, row) => sum + Number(row.querySelector('strong').textContent.replaceAll(',', '')), 0),
    109000
  );

  await settle((item) =>
    item.resolve({
      value: status(109000, 2, [
        ['toolResults', 45500],
        ['assistant', 20490],
        ['user', 810],
      ]),
    })
  );
  assert.deepEqual(keys(), kinds);
  assert.equal(body().style.minHeight, '');
});

test('Context keeps no room for a row that went while a turn runs, nor for rows a refresh did not bring', async (t) => {
  const { root, reading, render, settle, body, partCount } = await mountStreamingContext(t);
  const sid = 'stream-rows-gone';
  await render({ sessionId: sid, busy: true, stats: reading(40000, 1) });
  assert.equal(body().style.minHeight, '', 'cold unseen session reserves no height before rows arrive');
  assert.equal(body().getAttribute('aria-busy'), 'true');
  await settle((item) => item.resolve(makeStreamingContextStatus(sid, { tokens: 40000, updatedAt: 1, count: 5 })));
  assert.deepEqual([partCount(), body().style.minHeight], [5, '']);

  await render({ sessionId: sid, busy: true, stats: reading(45000, 2) });
  assert.deepEqual([partCount(), body().getAttribute('data-refreshing'), body().style.minHeight], [5, 'true', '']);
  await settle((item) => item.resolve(makeStreamingContextStatus(sid, { tokens: 45000, updatedAt: 2, count: 4 })));
  assert.deepEqual([partCount(), body().getAttribute('aria-busy'), body().style.minHeight], [4, null, '']);

  await render({ sessionId: sid, busy: true, stats: reading(50000, 3) });
  await settle((item) => item.reject(new Error('network')));
  assert.deepEqual(
    [partCount(), body().style.minHeight],
    [0, ''],
    'a failed refresh shows neither stale rows nor a gap'
  );

  await render({ sessionId: sid, busy: true, stats: reading(55000, 4) });
  await settle((item) => item.resolve({ value: null }));
  assert.deepEqual([partCount(), body().style.minHeight], [0, '']);
  await render({ sessionId: sid, busy: true, stats: reading(58000, 5) });
  await settle((item) => item.resolve(makeStreamingContextStatus(sid, { tokens: 58000, updatedAt: 5, count: 0 })));
  assert.deepEqual([partCount(), body().style.minHeight], [0, '']);
  await act(async () => root.render(null));
});

test('Context keeps room only for rows it has yet to draw, across cold, route, compaction, session, fold, and incompatible boundaries', async (t) => {
  const { publishSessionGlances } = await import('./session-glance-store.ts');
  t.after(() => publishSessionGlances([]));
  const { root, element, reading, render, settle, body, partCount, SESSION_RAIL_CONTEXT_PARTS_KEY } =
    await mountStreamingContext(t);

  const coldSid = 'stream-room-cold-unseen';
  await render({ sessionId: coldSid, busy: true, stats: reading(40000, 1) });
  await settle((item) => item.reject(new Error('offline')));
  assert.equal(body().style.minHeight, '');

  const reopenSid = 'stream-room-reopen-fail';
  window.localStorage.setItem(SESSION_RAIL_CONTEXT_PARTS_KEY, JSON.stringify({ [reopenSid]: 5 }));
  await render({ sessionId: reopenSid, busy: true, stats: reading(40000, 1) });
  assert.equal(body().style.minHeight, '144px');
  await settle((item) => item.reject(new Error('offline')));
  assert.equal(partCount(), 0);
  assert.equal(body().style.minHeight, '', 'the room goes with the read that brings no rows');

  const routeSid = 'stream-room-route';
  await render({ sessionId: routeSid, busy: true, stats: reading(40000, 1) });
  await settle((item) => item.resolve(makeStreamingContextStatus(routeSid, { tokens: 40000, updatedAt: 1, count: 5 })));
  await render({ sessionId: routeSid, busy: true, stats: reading(45000, 2) });
  await settle((item) => item.resolve(makeStreamingContextStatus(routeSid, { tokens: 45000, updatedAt: 2, count: 4 })));
  assert.equal(body().style.minHeight, '');
  await render({ sessionId: routeSid, busy: true, provider: 'anthropic', model: 'claude-4', stats: reading(45000, 3) });
  assert.equal(partCount(), 0);
  assert.equal(
    body().style.minHeight,
    '118px',
    'a route switch keeps the room of the rows it takes away while the new ones load'
  );
  await settle((item) =>
    item.resolve(
      makeStreamingContextStatus(routeSid, {
        tokens: 45000,
        updatedAt: 3,
        count: 2,
        provider: 'anthropic',
        model: 'claude-4',
      })
    )
  );
  assert.equal(partCount(), 2);
  assert.equal(body().style.minHeight, '');

  const incompatSid = 'stream-room-incompat';
  await render({ sessionId: incompatSid, busy: true, stats: reading(40000, 1) });
  await settle((item) =>
    item.resolve(makeStreamingContextStatus(incompatSid, { tokens: 40000, updatedAt: 1, count: 5 }))
  );
  await render({ sessionId: incompatSid, busy: true, stats: reading(50000, 2) });
  await settle((item) =>
    item.resolve(
      makeStreamingContextStatus(incompatSid, {
        tokens: 50000,
        updatedAt: 2,
        count: 5,
        provider: 'anthropic',
        model: 'claude-4',
      })
    )
  );
  assert.equal(partCount(), 0);
  assert.equal(body().getAttribute('aria-busy'), null);
  assert.equal(body().style.minHeight, '');

  const compactSid = 'stream-room-compact';
  publishSessionGlances([{ id: compactSid, title: 'C', preview: '', working: true, compactCount: 0 }]);
  await render({ sessionId: compactSid, busy: true, stats: reading(40000, 1) });
  await settle((item) =>
    item.resolve(makeStreamingContextStatus(compactSid, { tokens: 40000, updatedAt: 1, count: 5, compactCount: 0 }))
  );
  await act(async () => {
    publishSessionGlances([{ id: compactSid, title: 'C', preview: '', working: true, compactCount: 1 }]);
    root.render(element({ sessionId: compactSid, busy: true, stats: reading(20000, 2) }));
  });
  assert.equal(partCount(), 0);
  await settle((item) =>
    item.resolve(makeStreamingContextStatus(compactSid, { tokens: 20000, updatedAt: 2, count: 2, compactCount: 1 }))
  );
  assert.equal(partCount(), 2);
  assert.equal(body().style.minHeight, '');

  const catchupSid = 'stream-room-catchup';
  await render({ sessionId: catchupSid, busy: true, stats: reading(40000, 1) });
  await settle((item) =>
    item.resolve(makeStreamingContextStatus(catchupSid, { tokens: 40000, updatedAt: 1, count: 5, compactCount: 1 }))
  );
  await render({ sessionId: catchupSid, busy: true, stats: reading(45000, 2) });
  await settle((item) =>
    item.resolve(makeStreamingContextStatus(catchupSid, { tokens: 45000, updatedAt: 2, count: 4, compactCount: 1 }))
  );
  assert.equal(body().style.minHeight, '');
  await act(async () => {
    publishSessionGlances([{ id: catchupSid, title: 'C', preview: '', working: true, compactCount: 1 }]);
  });
  assert.equal(body().style.minHeight, '');
  await render({ sessionId: catchupSid, busy: true, stats: reading(50000, 3) });
  await settle((item) =>
    item.resolve(makeStreamingContextStatus(catchupSid, { tokens: 50000, updatedAt: 3, count: 5, compactCount: 0 }))
  );
  assert.equal(partCount(), 0);
  assert.equal(body().getAttribute('aria-busy'), null);
  assert.equal(body().style.minHeight, '');

  const nullSid = 'stream-room-num-null';
  await render({ sessionId: nullSid, busy: true, stats: reading(40000, 1) });
  await settle((item) => item.resolve(makeStreamingContextStatus(nullSid, { tokens: 40000, updatedAt: 1, count: 5 })));
  await render({
    sessionId: nullSid,
    busy: true,
    stats: { currentContextTokens: null, currentContextSource: 'pending', currentContextUpdatedAt: 2 },
  });
  assert.equal(partCount(), 0);
  await settle((item) =>
    item.resolve({
      value: {
        sessionId: nullSid,
        provider: 'openai',
        model: 'gpt-5',
        usedTokens: 12000,
        usedSource: 'post_compact',
        messages: { semantic: { system: { tokens: 2000 }, chat: { tokens: 10000 } } },
      },
    })
  );
  assert.equal(partCount(), 2);
  assert.equal(body().style.minHeight, '');

  const s1 = 'stream-room-s1';
  const s2 = 'stream-room-s2';
  await render({ sessionId: s1, busy: true, stats: reading(40000, 1) });
  await settle((item) => item.resolve(makeStreamingContextStatus(s1, { tokens: 40000, updatedAt: 1, count: 5 })));
  await render({ sessionId: s1, busy: true, stats: reading(45000, 2) });
  await settle((item) => item.resolve(makeStreamingContextStatus(s1, { tokens: 45000, updatedAt: 2, count: 4 })));
  assert.equal(body().style.minHeight, '');
  await render({ sessionId: s2, busy: true, stats: reading(40000, 1) });
  assert.equal(partCount(), 0);
  assert.equal(body().style.minHeight, '');
  await settle((item) => item.resolve({ value: null }));
  assert.equal(body().style.minHeight, '');

  const foldSid = 'stream-room-fold';
  await render({ sessionId: foldSid, busy: true, stats: reading(40000, 1) });
  await settle((item) => item.resolve(makeStreamingContextStatus(foldSid, { tokens: 40000, updatedAt: 1, count: 5 })));
  await render({ sessionId: foldSid, busy: true, stats: reading(45000, 2) });
  await settle((item) => item.reject(new Error('network')));
  assert.equal(body().style.minHeight, '');
  await render({ sessionId: foldSid, busy: true, stats: reading(45000, 2) }, false);
  assert.equal(body(), null);
  await render({ sessionId: foldSid, busy: true, stats: reading(45000, 2) }, true);
  assert.equal(body().style.minHeight, '');
  await settle((item) => item.reject(new Error('network')));
  assert.equal(body().style.minHeight, '');
  await act(async () => root.render(null));
});
