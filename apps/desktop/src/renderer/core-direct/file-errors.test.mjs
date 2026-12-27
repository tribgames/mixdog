import assert from 'node:assert/strict';
import test from 'node:test';

import { FILE_CHANGED, staleSave } from './renderer-connection.ts';

const rpc = (reason) =>
  Object.assign(new Error(`-32600 ${reason} ${reason}`), {
    name: 'ClientError',
    detail: { kind: 'rpc', data: { reason } },
  });

test("a stale save is Node's sentence; any other refusal stays as the core sent it", () => {
  const stale = rpc('preconditionFailed');
  const shown = staleSave('projectFs/writeText', stale);
  assert.equal(shown.message, FILE_CHANGED);
  assert.equal(shown.cause, stale);
  assert.equal(staleSave('thread/delete', stale), stale);
  const other = rpc('permissionDenied');
  assert.equal(staleSave('projectFs/writeText', other), other);
});
