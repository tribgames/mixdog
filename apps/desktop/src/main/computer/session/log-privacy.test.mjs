import assert from 'node:assert/strict';
import test from 'node:test';
import { computerLogError, computerLogTarget } from './log-privacy.ts';
import { computerRunRecord } from './run-log.ts';

test('launch diagnostics omit URL credentials, paths, query strings and fragments', () => {
  const record = computerRunRecord(
    {
      action: 'launch',
      app: 'https://user:secret@example.invalid/reset/secret?token=secret#secret',
    },
    performance.now()
  );
  assert.equal(record.app, 'https://example.invalid/');
  assert.equal(JSON.stringify(record).includes('secret'), false);
  assert.equal(computerLogTarget('custom:secret'), 'custom:[redacted]');
  assert.equal(computerLogTarget('https://[invalid/secret'), '[redacted-url]');
  assert.equal(computerLogTarget('C:\\Apps\\editor.exe'), 'editor.exe');
});

test('diagnostics retain only the error category without provider payloads', () => {
  assert.equal(computerLogError(new Error('target_required: private clipboard text')), 'target_required');
  assert.equal(computerLogError(new Error('target_mismatch|private clipboard text')), 'target_mismatch');
  assert.equal(
    computerLogError(new Error('launch failed for https://example.invalid/?secret')),
    'computer_command_failed'
  );
});

test('plain screenshots and failed post-action captures retain bounded private-free attempt evidence', () => {
  const rows = Array.from({ length: 12 }, () => ({
    backend: 'wgc',
    scope: 'target',
    status: 'failed',
    elapsed_ms: 40,
    code: 'capture_timeout',
    cleanup: { status: 'unconfirmed', cancellation: 'unconfirmed', secret: 'private-value' },
    text: 'private-value',
    image: 'private-value',
    window_title: 'private-value',
  }));
  for (const result of [
    { text: 'Screenshot of private-value', captureAttempts: rows },
    { text: JSON.stringify({ action: 'click', ok: false, capture_after: { capture_attempts: rows } }) },
  ]) {
    const record = computerRunRecord({ action: 'screenshot' }, performance.now(), result);
    assert.equal(record.capture_attempts.length, 8);
    assert.deepEqual(record.capture_attempts[0], {
      backend: 'wgc',
      scope: 'target',
      status: 'failed',
      elapsed_ms: 40,
      code: 'capture_timeout',
      cleanup: { status: 'unconfirmed', cancellation: 'unconfirmed' },
    });
    assert.equal(JSON.stringify(record).includes('private-value'), false);
  }
});
