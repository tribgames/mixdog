import assert from 'node:assert/strict';
import test from 'node:test';

import { isOtherDevice } from '../shared/session-devices.ts';
import { retiredApprovalFor } from './use-retired-approval.ts';
import { applyPromptRestore } from './use-composer-prompt-restore.ts';
import { nextComposerSubmissionId, draftWithRestoredPrompt } from './composer-draft.ts';

const user = (id, device) => ({ id, kind: 'user', device });

test('an answer is attributed to another device only once the viewing device is known; an unnamed viewer names every device', () => {
  assert.equal(isOtherDevice('Pixel 9', null), false);
  assert.equal(isOtherDevice('Pixel 9', ''), true);
  assert.equal(isOtherDevice('Pixel 9', 'Pixel 9'), false);
  assert.equal(isOtherDevice('', 'Pixel 9'), false);
  assert.equal(isOtherDevice('Main PC', 'Pixel 9'), true);
});

test('an approval answered elsewhere leaves a settled card unless this device answered it', () => {
  const previous = { id: 'a1' };
  const snapshot = {
    toolApproval: null,
    toolApprovalResult: { id: 'a1', approved: true, device: 'Pixel', at: 1 },
    items: [user('1', 'Main PC')],
  };
  assert.deepEqual(retiredApprovalFor(previous, snapshot, new Set())?.outcome, { approved: true, device: 'Pixel' });
  assert.equal(retiredApprovalFor(previous, snapshot, new Set(['a1'])), null, 'this device answered it');
  // An answer from a device that is not the viewer is always "elsewhere", even
  // when the transcript has no user rows from the viewer (or none at all).
  for (const items of [[user('1', 'Pixel')], []]) {
    assert.deepEqual(
      retiredApprovalFor(previous, { ...snapshot, items }, new Set())?.outcome,
      { approved: true, device: 'Pixel' },
      'the transcript names no second device'
    );
  }
  assert.equal(retiredApprovalFor({ id: 'a2' }, snapshot, new Set()), null, "another approval's result");
});

test('only a real timeout leaves an expired card; withdrawn and interrupted ends show nothing; a named device wins', () => {
  const previous = { id: 'a1' };
  const base = { toolApproval: null, items: [] };
  const result = (extra) => ({
    ...base,
    toolApprovalResult: { id: 'a1', approved: false, device: '', at: 1, ...extra },
  });
  assert.deepEqual(retiredApprovalFor(previous, result({ expired: true }), new Set())?.outcome, {
    approved: false,
    device: '',
    expired: true,
  });
  assert.equal(retiredApprovalFor(previous, result({ withdrawn: true }), new Set()), null);
  assert.equal(retiredApprovalFor(previous, result({ interrupted: true }), new Set()), null);
  // A hand-off copy withdrawn because another place answered keeps the device line.
  assert.deepEqual(retiredApprovalFor(previous, result({ approved: true, device: 'Pixel' }), new Set())?.outcome, {
    approved: true,
    device: 'Pixel',
  });
  assert.equal(
    retiredApprovalFor({ id: 'a2' }, result({ expired: true }), new Set()),
    null,
    "another approval's expiry"
  );
  // A question's end (timeout, or answered on another device) never retires a card.
  const question = { id: 'a1', kind: 'question' };
  assert.equal(retiredApprovalFor(question, result({ expired: true }), new Set()), null);
  assert.equal(retiredApprovalFor(question, result({ approved: true, device: 'Pixel' }), new Set()), null);
});

test('a handed-back prompt lands only in the composer of the device that sent it, beside any draft', () => {
  const mine = nextComposerSubmissionId();
  const restore = { id: 'r1', ids: [mine], text: 'my prompt', device: 'Pixel', at: 1 };
  const applied = new Map();
  assert.equal(
    applyPromptRestore({ ...restore, id: 'r0', ids: ['desktop-submit-someone-else'] }, 'draft', 's1', applied),
    null
  );
  assert.equal(
    applyPromptRestore(restore, 'half typed', 's1', applied),
    draftWithRestoredPrompt('half typed', 'my prompt')
  );
  assert.ok(applyPromptRestore(restore, 'half typed', 's1', new Map()), 'ownership, not the draft, decides');
  assert.equal(applyPromptRestore(restore, 'half typed', 's1', applied), null, 'applied once');
  assert.ok(draftWithRestoredPrompt('half typed', 'my prompt').includes('half typed'));
});
