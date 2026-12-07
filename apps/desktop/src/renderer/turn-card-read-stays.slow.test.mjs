// A turn's changes card at its end, in a real Chrome over the real pane: drawn from the turn's own writes, it keeps its
// height when the core's read answers with another list, also where the reader follows the end.
import assert from 'node:assert/strict';
import test from 'node:test';
import { paneFrames } from './test-support/session-switch-rig.mjs';
import { assertStill, one, rig } from './test-support/session-switch-transcript.mjs';

test('a turn that ended where the reader follows the end: a read that lists more files than its writes moves nothing', async (t) => {
  const p = await rig(t);
  await p.act(() => {
    window.rig.core.seed('A', 299, { tools: 1 });
    window.rig.ws.open(window.rig.ws.session('A'));
  });
  // The turn writes one file; the core lists one more (changed by a command, view-only), and answers once the turn has ended.
  await p.act(() => {
    window.rig.core.changes('A-u300', ['src/app.ts', { path: 'build/out.js', outsideTools: true }]);
    window.rig.core.holdReads();
    window.rig.core.turn('A', { tools: 1, writes: { 300: ['src/app.ts'] } });
  });
  const presented = await one(p);
  assert.equal(presented.following, true);
  const frames = paneFrames(await p.frames(({ core }) => core.answerReads(), { count: 12 }));
  assertStill(frames, presented, 'the read answered while the reader follows the end');
  const card = await p.run(() => {
    const last = [...document.querySelectorAll('.pane-cell .turn-changes-card')].at(-1);
    return {
      files: Number(last?.dataset.fileCount),
      read: last?.dataset.read ?? '',
      update: last?.querySelector('.turn-changes-update')?.textContent ?? null,
      undoDisabled: last?.querySelector('.turn-changes-action')?.matches(':disabled, [aria-disabled]') ?? true,
    };
  });
  assert.deepEqual(
    card,
    { files: 1, read: 'updating', update: 'Show 1 more file', undoDisabled: false },
    'keeps its height with a visible inline update control and unlocked Undo over the shown file'
  );
  await p.act(() =>
    [...document.querySelectorAll('.pane-cell .turn-changes-card')]
      .at(-1)
      ?.querySelector('.turn-changes-update')
      ?.click()
  );
  const expanded = await p.run(() => {
    const last = [...document.querySelectorAll('.pane-cell .turn-changes-card')].at(-1);
    return [Number(last?.dataset.fileCount), last?.querySelector('.turn-changes-update') ?? null];
  });
  assert.deepEqual(expanded, [2, null], 'clicking the inline control reveals all changed files');
});

test('a turn that ended where the reader follows the end: an unshown revertable file holds Undo disabled until shown', async (t) => {
  const p = await rig(t);
  await p.act(() => {
    window.rig.core.seed('A', 299, { tools: 1 });
    window.rig.ws.open(window.rig.ws.session('A'));
  });
  await p.act(() => {
    window.rig.core.changes('A-u300', ['src/app.ts', 'src/extra.ts']);
    window.rig.core.holdReads();
    window.rig.core.turn('A', { tools: 1, writes: { 300: ['src/app.ts'] } });
  });
  const presented = await one(p);
  const frames = paneFrames(await p.frames(({ core }) => core.answerReads(), { count: 12 }));
  assertStill(frames, presented, 'the read answered while the reader follows the end');
  const readCard = () =>
    p.run(() => {
      const last = [...document.querySelectorAll('.pane-cell .turn-changes-card')].at(-1);
      return {
        files: Number(last?.dataset.fileCount),
        read: last?.dataset.read ?? '',
        update: last?.querySelector('.turn-changes-update')?.textContent ?? null,
        undoDisabled: last?.querySelector('.turn-changes-action')?.matches(':disabled, [aria-disabled]') ?? true,
      };
    });
  assert.deepEqual(
    await readCard(),
    { files: 1, read: 'updating', update: 'Show 1 more file', undoDisabled: true },
    'whole-turn Undo stays disabled while an unshown revertable file exists'
  );
  await p.act(() =>
    [...document.querySelectorAll('.pane-cell .turn-changes-card')]
      .at(-1)
      ?.querySelector('.turn-changes-update')
      ?.click()
  );
  assert.deepEqual(
    await readCard(),
    { files: 2, read: '', update: null, undoDisabled: false },
    'revealing the hidden revertable file unlocks whole-turn Undo'
  );
});
