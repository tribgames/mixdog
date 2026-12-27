import assert from 'node:assert/strict';
import test from 'node:test';
import { paneFrames } from './test-support/session-switch-rig.mjs';
import { describe, one, open, rig } from './test-support/session-switch-transcript.mjs';

// A session entered whose rows are not in hand is covered until the rows that fill its view at the entry position are
// in hand, and then shown in one commit: no frame shows a view partly filled, no row shown goes again, and the composer
// shown from the first frame is the session's own. Its newest records here are a working agent's tool calls, which fold
// into one row: the rows that fill the view come in several pages above them, while more records arrive.

// The cover is the entry's: a session shown in this visit that then leaves the store's live set keeps what it showed, rows
// and composer, until a newer frame comes.
for (const [what, drop] of [
  [
    'a lane update with no snapshot',
    ({ store }) => store.apply({ sessionId: 'B', snapshot: null, frameSource: 'live' }),
  ],
  ['the store cleared, as on a reconnect', ({ store }) => store.clear()],
]) {
  test(`a session shown, then dropped from the live set by ${what}: its rows and composer stay shown`, async (t) => {
    const p = await rig(t, { width: 1456, height: 792 });
    await p.act(() => {
      window.rig.core.seed('A', 12);
      window.rig.core.seed('B', 40, { tools: 1 });
      window.rig.ws.open(window.rig.ws.session('A'));
    });
    await p.frames(open('B'), { count: 30 });
    const shown = await one(p);
    assert.ok(shown.session === 'B' && shown.shown !== null && shown.composerUsable, `B is shown (${describe(shown)})`);
    const frames = paneFrames(await p.frames(drop, { count: 30 }));
    for (const [index, view] of frames.entries()) {
      const frame = `frame ${index + 1} after the drop`;
      assert.ok(view.session === 'B' && view.shown !== null, `${frame}: B's rows stay shown (${describe(view)})`);
      assert.deepEqual(view.mounted, shown.mounted, `${frame}: the same rows`);
      assert.ok(view.composerUsable && !view.laneCover, `${frame}: the composer is not covered (${describe(view)})`);
    }
  });
}
