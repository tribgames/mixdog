// A reply's text told ended after a call that began after it stands above that call, where its record stands: the core
// tells a call's start at once and a text's end once what is written before it has landed. Inputs are inline.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import type { Json } from '../src/api.ts';
import { desktopSessionState, sessionReducer } from '../src/session-state.ts';
import type { SessionFold } from '../src/session-state.ts';
import { at, end, pos } from './positioned-fixtures.ts';

type O = Record<string, any>;
const user = (id: string): O => ({ type: 'userMessage', id, content: [{ type: 'text', text: id }], meta: {} });
const text = (id: string, said = id, status = 'completed'): O => ({
  type: 'agentMessage',
  id,
  text: said,
  meta: { status },
});
const call = (id: string, done = false): O => ({
  type: 'toolCall',
  id,
  name: 'shell',
  input: { command: 'ls' },
  ...(done ? { output: 'a.ts' } : {}),
  run: { live: true, callId: id },
  meta: { status: done ? 'completed' : 'inProgress' },
});
const ids = (s: SessionFold) => s.items.map((row) => row.id);
const tail = (s: SessionFold) => {
  const shown = desktopSessionState(s, []) as O;
  return shown.streamingTail ?? shown.streamingPartial?.tail;
};
const fresh = (items: O[]) =>
  sessionReducer.initial({ thread: { id: 't' }, state: {}, items, hasOlder: false } as never);

test('a text told ended after the call it announced stands above that call, and the text after the call below it', () => {
  let s = fresh([user('prompt')]);
  s = at(s, 'item/started', { item: text('say', '', 'inProgress') });
  s = at(s, 'item/agentMessage/delta', { itemId: 'say', delta: 'Let me look.\n' });
  assert.equal(tail(s)?.follows, 'prompt', 'the live text names the row it follows');
  s = at(s, 'item/started', { item: call('call:c1') });
  s = at(s, 'item/completed', { item: text('say', 'Let me look.\n') });
  assert.deepEqual(ids(s), ['prompt', 'say', 'call:c1']);
  s = at(s, 'item/completed', { item: call('call:c1', true) });
  assert.deepEqual(ids(s), ['prompt', 'say', 'call:c1'], 'the call completes in its place');
  s = at(s, 'item/agentMessage/delta', { itemId: 'more', delta: 'One file.\n' });
  assert.equal(tail(s)?.follows, 'call:c1');
  s = at(s, 'item/completed', { item: text('more', 'One file.\n') });
  assert.deepEqual(ids(s), ['prompt', 'say', 'call:c1', 'more']);
});

test('a text that began after a call ends below it', () => {
  let s = fresh([user('prompt'), call('call:c1', true)]);
  s = at(s, 'item/started', { item: text('say', '', 'inProgress') });
  s = at(s, 'item/completed', { item: text('say', 'Done.') });
  assert.deepEqual(ids(s), ['prompt', 'call:c1', 'say']);
});

test('a view opened while the text streams, with its call already shown, places the text as one that watched it begin', () => {
  // The core's snapshot holds the streaming text before the calls that began after it.
  let s = fresh([user('prompt'), text('say', 'Let me look.\n', 'inProgress'), call('call:c1')]);
  assert.deepEqual(ids(s), ['prompt', 'call:c1']);
  assert.equal(tail(s)?.follows, 'prompt');
  s = at(s, 'item/completed', { item: text('say', 'Let me look.\n') });
  assert.deepEqual(ids(s), ['prompt', 'say', 'call:c1']);
});

const unit = (item: O) => ({
  position: pos(item.id),
  items: [{ ...item, meta: { ext: { historyPosition: pos(item.id) } } }],
});

test('a positioned view opened while the text streams names the newest record its window shows as the row the text follows', () => {
  // The window holds the records; the snapshot lists only the streaming text and the call that began after it.
  const s = sessionReducer.initial({
    thread: { id: 't' },
    state: {},
    items: [text('say', 'Let me look.\n', 'inProgress'), call('call:c1')],
    hasOlder: false,
    window: {
      windowVersion: 1,
      lineage: 1,
      ranges: [{ id: 'tail', older: end, newer: end }],
      added: [{ range: 'tail', units: [unit(user('earlier')), unit(call('call:c0', true)), unit(user('prompt'))] }],
      followTail: true,
    },
  } as unknown as Json);
  assert.deepEqual(ids(s), ['earlier', 'call:c0', 'prompt', 'call:c1']);
  assert.equal(tail(s)?.follows, 'prompt');
});

test('a positioned fold places the ended text among the rows no record shows yet', () => {
  let s = sessionReducer.initial({
    thread: { id: 't' },
    state: {},
    items: [],
    hasOlder: false,
    window: {
      windowVersion: 1,
      lineage: 1,
      ranges: [{ id: 'tail', older: end, newer: end }],
      added: [{ range: 'tail', units: [unit(user('prompt'))] }],
      followTail: true,
    },
  } as unknown as Json);
  s = at(s, 'item/started', { item: text('say', '', 'inProgress') });
  s = at(s, 'item/agentMessage/delta', { itemId: 'say', delta: 'Let me look.\n' });
  s = at(s, 'item/started', { item: call('call:c1') });
  assert.deepEqual(ids(s), ['prompt', 'call:c1']);
  s = at(s, 'item/completed', { item: text('say', 'Let me look.\n') });
  assert.deepEqual(ids(s), ['prompt', 'say', 'call:c1']);
});
