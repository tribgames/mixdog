// Every attachment kind the composer accepts shows as its thumbnail / chip in the user bubble, never also as placeholder words
// ("[Image]", "[File: …]"), and never goes missing: in this pane's pending bubble, the bubble of a message queued behind a running turn,
// the settled row, and a restored or sent paste. The phone renders the same row.
import assert from 'node:assert/strict';
import test, { after } from 'node:test';
import { installTestDom } from './test-support/test-dom.mjs';

// The attachment cards read the desktop bridge off `window`.
const { restore } = installTestDom(null);
after(restore);

const { buildSubmissionContent } = await import('./use-composer-submission.ts');
const PNG = Buffer.from('png bytes').toString('base64');

const image = (id, name = 'Pasted image', mimeType = 'image/png') => ({
  id,
  name,
  kind: 'image',
  mimeType,
  data: PNG,
  token: '',
});

test('each image part names its pasted entry by id, in the order sent, whatever order the ids are in', async () => {
  const { promptRestoreRecord } = await import('./steer-actions.ts');
  // A queued a.png (id 1) restored behind b.png (id 2) already in the composer: the images go out as [b, a].
  const [a, b] = [Buffer.from('a bytes').toString('base64'), Buffer.from('b bytes').toString('base64')];
  const built = buildSubmissionContent('', [
    { ...image(2, 'b.png'), data: b },
    { ...image(1, 'a.png'), data: a },
  ]);
  const parts = built.content.filter((part) => part.type === 'image');
  assert.deepEqual(
    parts.map((part) => [part.pasteId, part.data]),
    [
      [2, b],
      [1, a],
    ]
  );
  assert.deepEqual(
    Object.entries(built.pastedImages).map(([key, entry]) => [key, entry.filename]),
    [
      ['1', 'a.png'],
      ['2', 'b.png'],
    ]
  );
  // Taken back to the composer, each entry gets its own image's bytes, and the composer gets the images in the order sent.
  const restored = promptRestoreRecord(built.content, { pastedImages: built.pastedImages });
  assert.deepEqual(
    Object.entries(restored.pastedImages).map(([key, entry]) => [key, entry.filename, entry.content]),
    [
      ['1', 'a.png', a],
      ['2', 'b.png', b],
    ]
  );
  const { restoreAttachmentsFromRecord } = await import('./composer-attachment-restore.ts');
  const composer = restoreAttachmentsFromRecord(restored, restored.text, {
    reservedIds: new Set(),
    sequence: { current: 3 },
  });
  assert.deepEqual(
    composer.attachments.map((attachment) => [attachment.id, attachment.name, attachment.data]),
    [
      [2, 'b.png', b],
      [1, 'a.png', a],
    ]
  );
  // Sent again, they go out in that order, each part naming its own entry.
  const again = buildSubmissionContent('', composer.attachments);
  assert.deepEqual(
    again.content.filter((part) => part.type === 'image').map((part) => [part.pasteId, part.data]),
    [
      [2, b],
      [1, a],
    ]
  );
});
