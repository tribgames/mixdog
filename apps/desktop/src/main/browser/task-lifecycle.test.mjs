import assert from 'node:assert/strict';
import test from 'node:test';
import { createBrowserTaskLifecycle } from './task-lifecycle.ts';

function fixture({ close } = {}) {
  const selected = new Map();
  const page = (name, blocked = false) => ({
    name,
    blocked,
    dead: false,
    isDestroyed() {
      return this.dead;
    },
  });
  const owner = createBrowserTaskLifecycle({
    close:
      close ??
      ((value) => {
        value.dead = true;
      }),
    canClose: (value) => !value.blocked,
    preserve: (value) => {
      value.preserved = true;
    },
  });
  return { owner, selected, page };
}

test('background cleanup preserves other sessions and user pages', () => {
  const { owner, selected, page } = fixture();
  const user = page('user');
  const scratch = page('scratch');
  const other = page('other session');
  selected.set('a', user);
  owner.use('a', 1, user, false);
  owner.use('a', 1, scratch, true);
  owner.use('b', 1, other, true);
  assert.equal(owner.finish('a', 1, { aborted: true }), 1);
  assert.equal(scratch.dead, true);
  assert.equal(user.dead, false);
  assert.equal(other.dead, false);
  assert.equal(selected.get('a'), user);
  assert.throws(() => owner.begin('a', 1), /already finished/);
});

test('a turn that ended well keeps its pages; only an aborted run reclaims them', () => {
  const { owner, page } = fixture();
  const scratch = page('scratch');
  owner.use('a', 1, scratch, true);
  // The next message usually continues this work, sign-ins and drafts included.
  assert.equal(owner.finish('a', 1), 0);
  assert.equal(scratch.dead, false);
  owner.use('a', 2, scratch, true);
  assert.equal(owner.finish('a', 2, { aborted: true }), 1);
  assert.equal(scratch.dead, true);
});

test('user interaction and explicit handoff preserve pages', () => {
  const { owner, page } = fixture();
  const scratch = page('draft');
  owner.use('a', 1, scratch, true);
  owner.retain(scratch);
  owner.use('a', 1, scratch, false);
  assert.equal(owner.finish('a', 1, { aborted: true }), 0);
  assert.equal(scratch.dead, false);
  assert.equal(scratch.preserved, true);
});

test('late old-turn cleanup cannot close a page reused by newer work', () => {
  const { owner, page } = fixture();
  const scratch = page('shared work');
  owner.use('a', 1, scratch, true);
  owner.use('a', 2, scratch, false);
  assert.equal(owner.finish('a', 1, { aborted: true }), 0);
  assert.equal(scratch.dead, false);
  assert.equal(owner.finish('a', 2, { aborted: true }), 1);
});

test('a failed page close remains owned and retry never closes an already released page twice', () => {
  const attempts = [];
  let fail = true;
  const { owner, page } = fixture({
    close: (value) => {
      attempts.push(value.name);
      if (value.name === 'second' && fail) throw new Error('window close failed');
      value.dead = true;
    },
  });
  const first = page('first');
  const second = page('second');
  const third = page('third');
  for (const value of [first, second, third]) owner.use('s', 1, value, true);
  assert.throws(() => owner.finish('s', 1, { aborted: true }), /window close failed/);
  assert.equal(first.dead, true);
  assert.equal(second.dead, false);
  assert.equal(third.dead, false);
  fail = false;
  assert.equal(owner.finish('s', 1, { aborted: true }), 2);
  assert.deepEqual(attempts, ['first', 'second', 'second', 'third']);
  assert.equal(owner.finish('s', 1, { aborted: true }), 0);
});
