import assert from 'node:assert/strict';
import test from 'node:test';
import { mountConversation } from './test-support/conversation-mount.mjs';

// Where a committed undo's line stands in a painted transcript: at the receipt's `cutPosition`, for as long as the
// thread's receipt names it.
const settled = (cutPosition) => ({
  opId: 'op-cut',
  position: 'pos-u1',
  mode: 'conversationAndFiles',
  phase: 'installing',
  receipt: { outcome: { kind: 'committed' }, removedTurns: 1, removedMessages: 2, revertedFiles: 2, cutPosition },
});

const ITEMS = [
  { kind: 'user', id: 'u1', text: 'first question' },
  { kind: 'assistant', id: 'a1', text: 'first answer' },
];

async function painted(t, lane) {
  const pane = await mountConversation(t, { rows: true });
  await pane.show({ shown: 'sess_cut', selected: 'sess_cut', lane });
  for (let frames = 0; frames < 5; frames += 1) await pane.frame();
  return pane;
}

test('the line stands after the row holding the item the conversation now ends at', async (t) => {
  const { document } = await painted(t, {
    items: ITEMS,
    pendingUndo: settled({ afterItemId: 'a1', afterTurnId: 't1' }),
  });
  const markers = document.querySelectorAll('.message-undo-marker');
  assert.equal(markers.length, 1);
  assert.equal(markers[0].textContent, 'Undone to here · 1 conversation turn, 2 files');
  const row = markers[0].closest('.transcript-virtual-row-content');
  assert.ok(row?.textContent.includes('first answer'), 'in the row of the last item kept');
  assert.ok(!row.textContent.includes('first question'));
});

test('a cut back to nothing stands at the end, and no line stands once the receipt names no cut', async (t) => {
  const empty = await painted(t, { items: [], pendingUndo: settled({}) });
  const marker = empty.document.querySelector('.message-undo-marker');
  assert.ok(marker);
  assert.equal(marker.closest('.transcript-virtual-row-content'), null);
  await empty.show({
    shown: 'sess_cut',
    selected: 'sess_cut',
    lane: { items: ITEMS, pendingUndo: settled(undefined) },
  });
  assert.equal(empty.document.querySelector('.message-undo-marker'), null);
});
