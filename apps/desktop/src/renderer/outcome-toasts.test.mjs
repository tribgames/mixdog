import assert from 'node:assert/strict';
import test from 'node:test';

import { updaterOutcomeToast } from './use-desktop-updater.ts';

test('update toast fires only for a download finishing or failing, never at start or on repeats', () => {
  const downloading = { status: 'downloading', version: '2.0.0', percent: 40 };
  const ready = { status: 'ready', version: '2.0.0' };
  assert.equal(updaterOutcomeToast({ status: 'disabled' }, ready), null);
  assert.equal(updaterOutcomeToast(ready, ready), null);
  assert.equal(updaterOutcomeToast(downloading, { ...downloading, percent: 50 }), null);
  assert.equal(updaterOutcomeToast({ status: 'installing', version: '2.0.0' }, ready), null);
  assert.deepEqual(updaterOutcomeToast(downloading, ready), {
    text: 'Mixdog v2.0.0 downloaded. Restart to apply the update.',
    tone: 'success',
  });
  // The download failure reads as the update banner's headline; the cause is the toast's details only.
  assert.deepEqual(updaterOutcomeToast(downloading, { status: 'error', message: 'net down' }), {
    text: "Couldn't download the update",
    tone: 'error',
    details: 'net down',
  });
  assert.equal(updaterOutcomeToast({ status: 'checking' }, { status: 'error', message: 'x' }), null);
});
