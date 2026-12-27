import assert from 'node:assert/strict';
import test from 'node:test';

import { hasSendablePromptContent, shouldStopComposerGeneration } from './renderer-logic.mjs';
import {
  mergeQueuedRestoreDraft,
  paletteOwnsPromptVerticalArrow,
  queuedRestorePrefix,
  queuedRestoreProjection,
  replaceQueuedRestorePrefix,
} from '../../../../src/tui/components/prompt-input/restore-policy.mjs';

test('restoring a queued follow-up puts it before the current draft', () => {
  assert.deepEqual(
    mergeQueuedRestoreDraft('queued follow-up', {
      value: 'current draft',
      cursor: 7,
      selectionAnchor: null,
    }),
    {
      value: 'queued follow-up\ncurrent draft',
      cursor: 24,
      selectionAnchor: null,
    }
  );
});

test('an image-only composer submit remains sendable during an active turn', () => {
  const image = { token: '', kind: 'image' };
  assert.equal(hasSendablePromptContent({ text: '', attachments: [image] }), true);
  assert.equal(
    shouldStopComposerGeneration({
      turnBusy: true,
      text: '',
      attachments: [image],
    }),
    false,
    'the send control must not turn into Stop while an image is queued'
  );
  assert.equal(
    shouldStopComposerGeneration({
      turnBusy: true,
      text: '',
      attachments: [],
    }),
    true
  );
});

test('queue parity helpers preserve order, rollback exact prefixes, and guard meta entries', () => {
  assert.deepEqual(
    queuedRestoreProjection([
      { id: 'one', displayText: 'first' },
      { id: 'two', text: 'second' },
    ]),
    {
      count: 2,
      ids: ['one', 'two'],
      text: 'first\nsecond',
    }
  );
  const optimisticPrefix = queuedRestorePrefix('queued', 'draft');
  assert.equal(optimisticPrefix, 'queued\n');
  assert.deepEqual(
    replaceQueuedRestorePrefix(optimisticPrefix, 'confirmed\n', {
      value: 'queued\ndraft plus',
      cursor: 17,
      selectionAnchor: null,
    }),
    {
      value: 'confirmed\ndraft plus',
      cursor: 20,
      selectionAnchor: null,
      replaced: true,
    }
  );
  assert.equal(paletteOwnsPromptVerticalArrow(1), false);
  assert.equal(paletteOwnsPromptVerticalArrow(2), true);
});
