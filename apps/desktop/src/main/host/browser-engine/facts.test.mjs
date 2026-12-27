import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import { test } from 'node:test';

import { BrowserGuestStateStore, browserDocumentId } from '../../browser/host-state.ts';
import { bindGuestState, createPageFacts } from './facts.ts';

const SECRET = 'hunter2hunter2hunter2';

function harness(engine = true) {
  const log = [];
  const connection = { notify: (method, params) => log.push({ method, params }) };
  const state = new BrowserGuestStateStore();
  const guest = Object.assign(new EventEmitter(), {
    url: 'https://a.example/',
    title: 'A',
    loading: false,
    isDestroyed: () => false,
    getURL() {
      return this.url;
    },
    getTitle() {
      return this.title;
    },
    isLoading() {
      return this.loading;
    },
    isLoadingMainFrame() {
      return this.loading;
    },
    getZoomFactor: () => 1,
  });
  const publisher = createPageFacts({
    connection,
    state,
    source: { background: () => false, visible: () => true },
    flushEvents: (pageId) => log.push({ flush: pageId }),
  });
  const events = { push: (pageId, event) => log.push({ push: event.method, pageId }) };
  bindGuestState(state, publisher, events, () => engine);
  return { log, state, guest, publisher };
}

test('facts describe the page and carry the current seq', () => {
  const { guest, publisher, state } = harness();
  state.for(guest).openedPopups.push('popup-1');
  const facts = publisher.facts(guest);
  assert.equal(facts.pageId, 'p1');
  assert.equal(facts.seq, 0);
  assert.equal(facts.documentId, browserDocumentId(state, guest));
  assert.equal(facts.url, 'https://a.example/');
  assert.deepEqual([facts.alive, facts.crashed, facts.visible, facts.background], [true, false, true, false]);
  assert.deepEqual(facts.openedPopups, ['popup-1']);
});

test('a host-typed secret is masked in the facts', () => {
  const { guest, state, publisher } = harness();
  state.rememberSecret(guest, SECRET);
  guest.title = `login ${SECRET}`;
  assert.ok(!JSON.stringify(publisher.facts(guest)).includes(SECRET));
});

test('a page whose facts cannot be read inside its own event keeps the event for the listeners after it, and sends at the next change', () => {
  const { guest, publisher, state, log } = harness();
  state.for(guest);
  const stop = publisher.attach(guest);
  const later = [];
  guest.on('did-stop-loading', () => later.push('the listener after the facts'));
  guest.getTitle = () => {
    throw new Error('Object has been destroyed');
  };
  // The emitter calls its listeners in turn: a throw from the facts would leave through `emit` (an uncaught exception of the
  // main process when Electron emits it) and skip every listener registered later.
  assert.doesNotThrow(() => guest.emit('did-stop-loading'));
  assert.deepEqual(later, ['the listener after the facts']);
  assert.deepEqual(
    log.filter((entry) => entry.method),
    [],
    'nothing was sent'
  );
  guest.getTitle = () => 'A';
  guest.emit('did-stop-loading');
  assert.equal(
    log.filter((entry) => entry.method === 'host/browser/page/facts').length,
    1,
    'the next change sends the facts'
  );
  stop();
});

test('a page with no <title> whose getTitle() returns its URL sends an empty title instead of leaking query/fragment', () => {
  const { guest, publisher } = harness();
  guest.url = 'http://127.0.0.1:55322/signin/callback?email=a%40b.com&code=secret123#frag';
  guest.title = '127.0.0.1:55322/signin/callback?email=a%40b.com&code=secret123#frag';
  assert.equal(publisher.facts(guest).title, '');
  // IDN host (punycode URL vs Unicode title).
  guest.url = 'http://xn--bcher-kva.localhost:55322/p?email=a%40b.com#frag';
  guest.title = 'bücher.localhost:55322/p?email=a%40b.com#frag';
  assert.equal(publisher.facts(guest).title, '');
  // Middle-truncated >4096-char URL with query tail.
  guest.url = `http://127.0.0.1:55322/${'a'.repeat(5000)}?email=a%40b.com#frag`;
  guest.title = `127.0.0.1:55322/${'a'.repeat(2000)}…${'a'.repeat(2000)}?email=a%40b.com#frag`;
  assert.equal(publisher.facts(guest).title, '');
  guest.title = 'Callback Sign In';
  assert.equal(publisher.facts(guest).title, 'Callback Sign In');
});
