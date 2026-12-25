import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import test from 'node:test';

import { BROWSER_DRAG_CHANNEL } from '../../shared/browser-drag.ts';
import { withAgentInput } from './agent-input.ts';
import { watchBrowserPageDrags } from './page-drags.ts';

test('a window hears of its page’s own drags and of those from elsewhere, not of the agent’s or another page’s', async () => {
  const ipc = new EventEmitter();
  const partition = {};
  const told = [];
  const stop = watchBrowserPageDrags({
    ipc,
    partition: () => partition,
    tell: (guest, drag) => told.push([guest.name, drag]),
  });
  const page = (name, session = partition) => ({ name, session });
  const frame = () => ({ gone: false, isDestroyed() { return this.gone; } });
  const [one, other, top, inner] = [page('one'), page('other'), frame(), frame()];
  const say = (sender, senderFrame, drag) => ipc.emit(BROWSER_DRAG_CHANNEL, { sender, senderFrame }, drag);
  const heard = () => told.splice(0);

  say(one, top, 'over');
  assert.deepEqual(heard(), [['one', 'over']]);
  say(one, top, 'own');
  say(one, inner, 'over');
  say(other, frame(), 'over');
  assert.deepEqual(heard(), [['one', 'own']]);
  say(one, top, 'end');
  say(other, inner, 'over');
  assert.deepEqual(heard(), [
    ['one', 'end'],
    ['other', 'over'],
  ]);
  say(other, inner, 'out');
  // Into a frame and back: it is over the next before it left the last.
  say(one, top, 'over');
  say(one, inner, 'over');
  say(one, top, 'over');
  say(one, inner, 'out');
  assert.deepEqual(heard(), [
    ['other', 'out'],
    ['one', 'over'],
    ['one', 'over'],
    ['one', 'over'],
  ]);
  say(one, top, 'out');
  say(one, top, 'out');
  assert.deepEqual(heard(), [['one', 'out']]);
  // Its frame went with the drag.
  say(one, top, 'own');
  top.gone = true;
  say(other, inner, 'over');
  assert.deepEqual(heard(), [
    ['one', 'own'],
    ['other', 'over'],
  ]);
  await withAgentInput(one, async () => say(one, inner, 'over'));
  say(page('app', {}), top, 'over');
  say(one, inner, 'anything');
  assert.deepEqual(heard(), []);
  stop();
  assert.equal(ipc.listenerCount(BROWSER_DRAG_CHANNEL), 0);
});
