import assert from 'node:assert/strict';
import { act } from 'react';
import { DESKTOP_TOAST_EVENT } from './desktop-toasts.tsx';
import { enforceRendererCacheBudget } from './renderer-cache-budget.ts';
import { easedAt, installHeightMotion, MOTION_MS } from './test-support/height-motion.mjs';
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
/** The turn end's boxes in px: a changes card is 40px a file, the preview card 100px. */
const endLayout = (element) => {
  if (element.dataset.rowKey === 's1:u1') return 60;
  if (element.classList.contains('turn-changes-card')) return 40 * Number(element.dataset.fileCount);
  if (element.classList.contains('transcript-visualize-turn')) return 100;
  return undefined;
};
const near = (actual, expected, message) =>
  assert.ok(Math.abs(actual - expected) < 0.01, `${message}: ${actual} is not ${expected}`);

export {
  DESKTOP_TOAST_EVENT,
  MOTION_MS,
  ROOT,
  applyVisualizeEvent,
  assertEndDrawnOnce,
  assertEnteredWhole,
  earlierTurn,
  easedAt,
  edit,
  end,
  endLayout,
  evicted,
  file,
  held,
  installHeightMotion,
  isVisualizeStateRehydrating,
  mountPane,
  mountTranscriptPane,
  near,
  openOf,
  panel,
  prompt,
  releaseVisualizeSession,
  reply,
  resetVisualizeCardMemory,
  resetVisualizePanelMemory,
  seen,
  storeSays,
  tab,
};
