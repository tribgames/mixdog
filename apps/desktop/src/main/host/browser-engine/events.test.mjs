import assert from 'node:assert/strict';
import { test } from 'node:test';
import { createEngineEvents, createEngineEventSink } from './events.ts';

const SECRET = 'hunter2hunter2hunter2';

function harness() {
  const sent = [];
  const connection = { notify: (method, params) => sent.push({ method, params }) };
  const seqs = new Map();
  const scheduled = [];
  const events = createEngineEvents(connection, {
    nextSeq: (pageId) => {
      const next = (seqs.get(pageId) ?? 0) + 1;
      seqs.set(pageId, next);
      return next;
    },
    redact: (_pageId, text) => text.replaceAll(SECRET, '[SECRET]'),
    facts: (pageId) => ({ pageId }),
    schedule: (run) => {
      scheduled.push(run);
      return () => scheduled.splice(scheduled.indexOf(run), 1);
    },
    now: () => 5,
  });
  return { events, sent, scheduled };
}

test('events leave in arrival order with a gap-free seq per page', () => {
  const { events, sent, scheduled } = harness();
  events.push('p1', { method: 'Log.entryAdded', params: { n: 1 } });
  events.push('p2', { method: 'Log.entryAdded', params: { n: 9 } });
  events.push('p1', { sessionId: 'c1', method: 'Runtime.consoleAPICalled', params: { n: 2 } });
  assert.equal(sent.length, 0, 'nothing leaves before the flush');
  while (scheduled.length) scheduled.shift()();
  events.push('p1', { method: 'Log.entryAdded', params: { n: 3 } });
  events.flush('p1');
  const p1 = sent.filter((m) => m.params.pageId === 'p1');
  assert.deepEqual(
    p1.map((m) => m.params.seq),
    [1, 2]
  );
  assert.deepEqual(
    p1[0].params.events.map((e) => e.params.n),
    [1, 2]
  );
  assert.equal(p1[0].params.events[1].sessionId, 'c1');
  assert.equal(p1[1].params.events[0].params.n, 3);
  assert.equal(sent.find((m) => m.params.pageId === 'p2').params.seq, 1);
  assert.equal(sent[0].method, 'host/browser/events');
});

test('a secret typed into the page is masked in console text, request bodies and headers', () => {
  const { events, sent } = harness();
  events.push('p1', { method: 'Runtime.consoleAPICalled', params: { args: [{ value: `pw ${SECRET}` }] } });
  events.push('p1', {
    method: 'Network.requestWillBeSent',
    params: { request: { postData: `a=${SECRET}`, headers: { Authorization: `Bearer ${SECRET}` } } },
  });
  events.flush('p1');
  assert.ok(!JSON.stringify(sent).includes(SECRET));
  assert.ok(JSON.stringify(sent).includes('[SECRET]'));
});

test('the sink forwards only the allowlisted events and reports the lane state', () => {
  const { events, sent } = harness();
  let engine = false;
  const sink = createEngineEventSink(
    events,
    () => 'p1',
    () => engine
  );
  assert.equal(sink.active(), false);
  engine = true;
  assert.equal(sink.carries('Log.entryAdded'), true);
  assert.equal(sink.carries('Network.webSocketFrameSent'), true);
  assert.equal(sink.carries('Page.frameNavigated'), false);
  sink.forward({}, 'Page.frameNavigated', {}, undefined);
  sink.forward({}, 'Log.entryAdded', { entry: {} }, 's1');
  events.flush('p1');
  assert.equal(sent[0].params.events.length, 1);
  assert.equal(sent[0].params.events[0].sessionId, 's1');
});
