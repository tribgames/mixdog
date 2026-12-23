import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import test from 'node:test';

import { recordProcessFaults } from './process-faults.ts';

const full = () => Object.assign(new Error('ENOSPC: no space left on device, write'), { code: 'ENOSPC' });

function fakeProcess() {
  return Object.assign(new EventEmitter(), { stdout: new EventEmitter(), stderr: new EventEmitter() });
}

test('a rejected write nobody handles is recorded like an uncaught exception', () => {
  const target = fakeProcess();
  const recorded = [];
  recordProcessFaults((error) => recorded.push(error), target);
  const rejected = full();
  const bug = new TypeError('not a function');

  assert.equal(target.emit('unhandledRejection', rejected, Promise.resolve()), true);
  assert.equal(target.emit('uncaughtException', bug, 'uncaughtException'), true);

  assert.deepEqual(recorded, [rejected, bug]);
});

test('a rejection without an Error is recorded as one', () => {
  const target = fakeProcess();
  const recorded = [];
  recordProcessFaults((error) => recorded.push(error), target);

  target.emit('unhandledRejection', undefined, Promise.resolve());
  target.emit('unhandledRejection', Object.create(null), Promise.resolve());

  assert.equal(recorded.length, 2);
  assert.ok(recorded.every((error) => error instanceof Error));
  assert.equal(recorded[0].message, 'undefined');
});

test('a record that cannot be printed does not report itself again', () => {
  const target = fakeProcess();
  const recorded = [];
  recordProcessFaults((error) => {
    recorded.push(error.message);
    assert.ok(recorded.length < 10, 'the record loops');
    target.stderr.emit('error', new Error('stderr is full'));
  }, target);

  target.stdout.emit('error', new Error('stdout is full'));
  target.emit('uncaughtException', new Error('a bug'), 'uncaughtException');

  assert.deepEqual(recorded, ['stdout is full', 'stderr is full', 'a bug']);
});
