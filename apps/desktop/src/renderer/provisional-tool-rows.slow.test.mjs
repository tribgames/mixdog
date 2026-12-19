import assert from 'node:assert/strict';
import test from 'node:test';
import { paneFrames } from './test-support/session-switch-rig.mjs';
import { rig } from './test-support/session-switch-transcript.mjs';

// Tool calls the model has started show as their tool rows at once, before they complete or their message commits; a
// commit keeps the same rows and a withdrawal takes one out: measured frame by frame in Chrome with the app's CSS,
// through the path the app takes (the core's notifications folded by protocol-client session-state, published to the
// lane store, the pane's conversation view and PaneConversation's Conversation).

const CALLS = ['A-c1', 'A-c2', 'A-c3', 'A-c4', 'A-c5'];

/** Session A open in its pane at rest with every call row open, a turn running in it (`scroll`: read from that far above
 *  its end). */
async function running(t, { scroll = 0 } = {}) {
  const p = await rig(t);
  await p.act(() => {
    window.localStorage.setItem('mixdog.desktop.tool-activity-expansion.v1', 'all');
    window.dispatchEvent(new CustomEvent('mixdog:tool-activity-expansion'));
    window.rig.watchCalls();
    window.rig.core.seed('A', 30);
    window.rig.ws.open(window.rig.ws.session('A'));
  });
  await p.act(() => window.rig.core.prompt('A'));
  if (scroll) await p.run((by) => window.rig.wheel('pane-1', by), scroll);
  return p;
}

// Five parallel calls start in one frame; their arguments stream in; their commits land.
const START = ({ core }) => {
  for (const id of ['A-c1', 'A-c2', 'A-c3', 'A-c4', 'A-c5']) core.started('A', id);
};
const ARGS = ({ core }) => {
  for (const id of ['A-c1', 'A-c2', 'A-c3', 'A-c4', 'A-c5'])
    core.started('A', id, { input: { file_path: `src/${id}.ts` } });
};
const COMMIT = ({ core }) =>
  core.commit('A', ['A-c1', 'A-c2', 'A-c3', 'A-c4', 'A-c5'], (id) => ({ file_path: `src/${id}.ts`, limit: 40 }));
const WITHDRAW = ({ core }) => core.withdraw('A', 'A-c3');

/** Marks the call rows painted now, to tell later whether the same elements stand. */
const markRows = (p) =>
  p.run(() => {
    window.markedRows = [...document.querySelectorAll('.transcript .tool-activity-item')];
  });
const sameRows = (p) =>
  p.run(() => {
    const now = [...document.querySelectorAll('.transcript .tool-activity-item')];
    return now.length === window.markedRows.length && now.every((row, at) => row === window.markedRows[at]);
  });

/** Every row drawn in both views stands where it stood in `from`. */
function assertRowsStill(view, from, label) {
  for (const [key, at] of Object.entries(from.offsets)) {
    if (view.offsets[key] == null) continue;
    assert.ok(Math.abs(view.offsets[key] - at) <= 1, `${label}: ${key} moved ${view.offsets[key] - at}px`);
  }
}

test('five parallel started calls are five rows before any commits, and their commits keep the same rows at the followed end', async (t) => {
  const p = await running(t);
  const frames = paneFrames(await p.frames(START, { count: 12, at: { 5: ARGS } }));
  const first = frames.findIndex((view) => view.calls > 0);
  assert.ok(first >= 0 && first <= 1, `the calls are drawn on their start (frame ${first + 1})`);
  for (const [at, view] of frames.slice(first).entries())
    assert.equal(view.calls, CALLS.length, `frame ${first + at + 1}: ${view.calls} call rows`);
  assert.ok(
    frames.at(-1).callText.every((text, at) => text.includes(`${CALLS[at]}.ts`)),
    `each row names its file once the arguments say it: ${frames.at(-1).callText}`
  );
  await markRows(p);
  const committed = paneFrames(await p.frames(COMMIT, { count: 10 }));
  for (const [at, view] of [...frames, ...committed].entries()) {
    assert.ok(Math.abs(view.gap) <= 1, `frame ${at + 1}: the view left its end (${view.gap})`);
  }
  for (const [at, view] of committed.entries()) assert.equal(view.calls, CALLS.length, `commit frame ${at + 1}`);
  assert.ok(await sameRows(p), 'the committed calls are the rows drawn before, not new ones');
});

test('a call whose provider id comes late keeps its row through the rename and the commit', async (t) => {
  const p = await running(t);
  // A compat provider starts the call under an id of its own making and names it later.
  const shown = paneFrames(
    await p.frames(({ core }) => core.started('A', 'A-s1', { input: { file_path: 'src/late.ts' } }), { count: 4 })
  ).at(-1);
  assert.equal(shown.calls, 1);
  await markRows(p);
  await p.act(() => window.rig.core.reconcile('A', 'A-s1', 'A-c1'));
  assert.ok(await sameRows(p), 'the rename keeps the row');
  await p.act(() => window.rig.core.commit('A', ['A-c1'], () => ({ file_path: 'src/late.ts' })));
  assert.equal((await p.act(() => {}))[0].calls, 1);
  assert.ok(await sameRows(p), 'the commit keeps the row');
});

test('scrolled up, started calls, their previews and their commits move no row the reader sees', async (t) => {
  const p = await running(t, { scroll: -600 });
  const before = (await p.act(() => {}))[0];
  assert.equal(before.following, false, 'the reader left the end');
  const frames = paneFrames(await p.frames(START, { count: 14, at: { 5: ARGS, 9: COMMIT } }));
  for (const [at, view] of frames.entries()) assertRowsStill(view, before, `frame ${at + 1}`);
});

test('a withdrawn started call takes its row out, and the followed end keeps the working band where it stood', async (t) => {
  const p = await running(t);
  const shown = paneFrames(await p.frames(START, { count: 4, at: { 2: ARGS } })).at(-1);
  assert.equal(shown.calls, CALLS.length);
  assert.notEqual(shown.band, null, 'the working band is drawn');
  const frames = paneFrames(await p.frames(WITHDRAW, { count: 10 }));
  assert.equal(frames.at(-1).calls, CALLS.length - 1, 'one row went with the withdrawn call');
  assert.ok(!frames.at(-1).callText.some((text) => text.includes('A-c3')));
  for (const [at, view] of frames.entries()) {
    assert.ok(Math.abs(view.gap) <= 1, `frame ${at + 1}: the view left its end (${view.gap})`);
    assert.ok(
      Math.abs(view.band - shown.band) <= 1,
      `frame ${at + 1}: the working band moved ${view.band - shown.band}px`
    );
  }
});
