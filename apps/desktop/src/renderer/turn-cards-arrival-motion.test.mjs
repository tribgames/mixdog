import assert from 'node:assert/strict';
import test from 'node:test';
import { act } from 'react';
import {
  MOTION_MS,
  applyVisualizeEvent,
  easedAt,
  edit,
  end,
  endLayout,
  file,
  installHeightMotion,
  mountPane,
  mountTranscriptPane,
  near,
  openOf,
  prompt,
  releaseVisualizeSession,
  reply,
  resetVisualizeCardMemory,
  resetVisualizePanelMemory,
  seen,
  tab,
} from './turn-cards-arrival-fixtures.mjs';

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
  await act(async () => motion.frame(MOTION_MS - 90));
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
  await act(async () => motion.frame(MOTION_MS - 90));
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
  await act(async () => motion.frame(MOTION_MS - 90));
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
  await act(async () => motion.frame(MOTION_MS));
  assert.equal(rows(), 120, 'three files listed when the turn’s end has landed');
  act(() => toggle().click());
  assert.equal(rows(), 120, 'opening starts from the height shown');
  await act(async () => motion.frame(80));
  near(rows(), easedAt(120, 200, 80), 'part way open');
  await act(async () => motion.frame(MOTION_MS - 80));
  assert.equal(rows(), 200, 'open to all five');
  act(() => toggle().click());
  await act(async () => motion.frame(80));
  near(rows(), easedAt(200, 120, 80), 'part way shut');
  await act(async () => motion.frame(MOTION_MS - 80));
  assert.equal(rows(), 120, 'shut to three');
});
