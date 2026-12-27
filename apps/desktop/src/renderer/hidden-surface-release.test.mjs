import assert from 'node:assert/strict';
import test from 'node:test';
import { attachTerminalOutput, detachTerminalOutput } from './terminal-output-subscription.ts';

test('terminal output feed is view-owned: attached once, survives pane unmount, released on dispose', () => {
  let subscribed = 0;
  let released = 0;
  let listener = null;
  const subscribe = (next) => {
    subscribed += 1;
    listener = next;
    return () => {
      released += 1;
      listener = null;
    };
  };
  const pushed = [];
  const view = { id: 'term-1', writer: { push: (id, data) => pushed.push([id, data]) }, localEcho: null };
  attachTerminalOutput(view, subscribe);
  attachTerminalOutput(view, subscribe); // a remount's ensure must not stack a second feed
  assert.equal(subscribed, 1);
  listener({ id: 'term-1', data: 'a' });
  listener({ id: 'other', data: 'ignored' });
  assert.deepEqual(pushed, [['term-1', 'a']]);
  // Pane unmount does not touch the view: output keeps flowing (and is acked by the pump).
  listener({ id: 'term-1', data: 'b' });
  assert.equal(pushed.length, 2);
  assert.equal(released, 0);
  detachTerminalOutput(view);
  detachTerminalOutput(view);
  assert.equal(released, 1);
  assert.equal(listener, null);
});
