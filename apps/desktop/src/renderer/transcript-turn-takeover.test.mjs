// The end of a turn the user's own message took over ("Send now") against one the user stopped: live, and read again.
import assert from 'node:assert/strict';
import test from 'node:test';
import { mountTranscriptPane } from './test-support/transcript-pane.mjs';

const prompt = { kind: 'user', id: 'u1', text: 'Change the files', checkpointId: 'cp', at: 1_000 };
const tool = {
  kind: 'tool',
  id: 't1',
  name: 'apply_patch',
  args: { path: 'src/a.ts' },
  result: 'ok',
  callId: 'c1',
  at: 2_000,
};
const elapsedMs = 868_000;
/** The live end the core shows (`live_end_row`): the turn's duration, verb and checkpoint; `cause` when a message took over. */
const liveEnd = (cause) => ({
  kind: 'turndone',
  id: 'end-live',
  status: 'cancelled',
  elapsedMs,
  verb: 'Thought',
  checkpointId: 'cp',
  toolCount: 1,
  at: 869_000,
  ...(cause ? { cause } : {}),
});

/** The row the end of turn `u1` is drawn in: the one that follows the line of its work. */
function endRowText(view) {
  const frame = view.frame();
  const at = frame.findIndex((row) => row.tag === 'TurnWork');
  return frame
    .slice(at + 1)
    .filter((row) => row.tag !== 'UserMessage' && row.tag !== 'TurnGap')
    .map((row) => row.text)[0];
}

function assertCancelledEnd(view, when, wording) {
  const text = endRowText(view);
  assert.match(text, wording, `${when}: the stop reads cancelled: ${text}`);
  assert.equal(view.status('.turn-status.interrupted').length, 1, `${when}: the cross mark`);
}

test('no working row is left after a stopped turn once the session is idle, whatever reply was still arriving', async (t) => {
  const tail = { kind: 'assistant', id: 'a1', text: 'Reading the file', streaming: true, at: 3_000 };
  const view = await mountTranscriptPane(t);
  await view.render({ items: [prompt, tool], busy: true, activityAt: 1_000, liveItem: tail });
  assert.equal(view.tags().at(-1), 'Thinking', 'the turn runs');
  // The stop is recorded and the session idles; the reply's tail was never cleared.
  await view.render({ items: [prompt, tool, liveEnd()], busy: false, liveItem: tail });
  assert.ok(!view.tags().includes('Thinking'), `idle with its end written: ${view.tags().join(' ')}`);
  assertCancelledEnd(view, 'idle', /Cancelled after 14m 28s/);
});

test('no working line is left once the session is idle with no end written and a reply’s tail left behind', async (t) => {
  const tail = { kind: 'assistant', id: 'a1', text: 'Reading the file', streaming: true, at: 3_000 };
  const view = await mountTranscriptPane(t);
  await view.render({ items: [prompt, tool], busy: true, activityAt: 1_000, liveItem: tail });
  await view.render({ items: [prompt, tool], busy: false, liveItem: tail });
  assert.ok(
    !view.rows.some((row) => row._tag === 'Thinking' && row.active),
    `idle with no end: ${view.tags().join(' ')}`
  );
});
