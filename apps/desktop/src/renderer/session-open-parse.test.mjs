import assert from 'node:assert/strict';
import test from 'node:test';
import { installTestDom } from './test-support/test-dom.mjs';

// Who parses the replies an opening shows first. A reply longer than a frame parses is the worker's when the worker is
// up, and the opening's rows stay pending until its answer; the page parses it only when that answer is late.

const { restore } = installTestDom(null, {
  html: '<!doctype html><html><body><main></main></body></html>',
  expose: ['HTMLElement', 'Element', 'Node', 'Event'],
});
test.after(restore);
const { default: React, act } = await import('react');
const { createRoot } = await import('react-dom/client');
const { parseMarkdownToHast } = await import('./markdown-ast');
const client = await import('./markdown-worker-client');
const { _runIdleReclaimForTest } = await import('./idle-reclaim');
const { MarkdownParseOffscreenContext, MarkdownResponse } = await import('./MarkdownResponse');
const { confirmSessionOpen, currentOpenToken, finalizeSessionOpen, prepareSessionOpen } = await import(
  './session-open-intent.ts'
);
const { defaultSessionLaneStore } = await import('./session-lane-store.ts');

const reply = (name, length) =>
  `## ${name}\n\n${'A sentence with `code` and **weight** that wraps.\n\n'.repeat(Math.ceil(length / 50))}`.slice(
    0,
    length
  );

/** The parser's worker: it keeps what it was sent, and answers when told. */
function installWorker(t) {
  const sent = [];
  let started = 0;
  class FakeWorker {
    listeners = {};
    constructor() {
      started += 1;
    }
    addEventListener(type, listener) {
      this.listeners[type] = listener;
    }
    postMessage(message) {
      sent.push({ ...message, worker: this, answered: false });
    }
    terminate() {}
  }
  globalThis.Worker = FakeWorker;
  const answer = (message) => {
    message.answered = true;
    message.worker.listeners.message({ data: { id: message.id, root: parseMarkdownToHast(message.text) } });
  };
  const answerAll = async () => {
    for (let next = sent.find((m) => !m.answered); next; next = sent.find((m) => !m.answered)) {
      answer(next);
      await new Promise((resolve) => setImmediate(resolve));
    }
  };
  t.after(async () => {
    await act(answerAll);
    _runIdleReclaimForTest();
    delete globalThis.Worker;
  });
  return { sent, started: () => started, texts: () => sent.map((message) => message.text), answerAll };
}

/** A worker up from an earlier parse. */
async function workerUp(t) {
  const worker = installWorker(t);
  void client.parseStreamingMarkdownAst('An earlier reply.');
  await act(worker.answerAll);
  assert.equal(worker.started(), 1);
  return worker;
}

/** Replies mounted in one commit in the transcript of an opening not shown yet: rows its entry took, but for those
 *  `modes` names otherwise. `below`: how many of them, the last ones, lie below the view. */
function openRowsNow(t, texts, modes = [], below = 0) {
  const root = createRoot(document.querySelector('main'));
  t.after(() => act(async () => root.unmount()));
  const view = (visibility) =>
    act(() =>
      root.render(
        React.createElement(
          'div',
          { className: 'transcript', style: { visibility } },
          texts.map((text, at) =>
            React.createElement(
              MarkdownParseOffscreenContext.Provider,
              { key: at, value: modes[at] ?? 'entry' },
              React.createElement(
                'div',
                { className: 'transcript-virtual-row' },
                React.createElement(MarkdownResponse, { text, streaming: false })
              )
            )
          )
        )
      )
    );
  view('hidden');
  const placed = (element, top, height) => {
    element.getBoundingClientRect = () => ({ top, bottom: top + height, height });
  };
  placed(document.querySelector('.transcript'), 0, 600);
  const rows = [...document.querySelectorAll('.transcript-virtual-row')];
  for (const [at, row] of rows.entries()) placed(row, at < rows.length - below ? 100 * at : 600 + 100 * at, 100);
  return { show: () => view('visible') };
}

async function openRows(t, texts, modes, below) {
  const opening = openRowsNow(t, texts, modes, below);
  await act(async () => {});
  return opening;
}

const pending = () => document.querySelectorAll('[data-transcript-pending]').length;
/** What the page parsed: the replies whose tree is kept though the worker answered none. */
const parsedOnPage = (texts) => {
  const parsed = texts.filter((text) => client.readCachedStreamingMarkdownAst(text));
  return { parses: parsed.length, characters: parsed.reduce((sum, text) => sum + text.length, 0) };
};

// First in this file: nothing here has loaded either yet.
for (const [missing, load, text] of [
  ['a parser', async () => {}, reply('Parser', 8_000)],
  ['math', () => client.preloadSyncMarkdownParser(), `${reply('Math', 8_000)}\n\n$$x^2$$\n`],
]) {
  test(`a late worker never holds an opening for ${missing} the page has not loaded: it is loaded, then parsed with`, async (t) => {
    await load();
    const worker = await workerUp(t);
    assert.equal(client.canSyncParseMarkdown(text), false);
    t.mock.timers.enable({ apis: ['setTimeout'] });
    openRowsNow(t, [text]);
    // Before the load the row's mount started can end.
    t.mock.timers.tick(Math.ceil(client.entryParseWaitMs(text.length)));
    for (let turn = 0; turn < 2_000 && pending() > 0; turn += 1) {
      await act(async () => new Promise((resolve) => setImmediate(resolve)));
    }
    assert.equal(pending(), 0, 'shown');
    assert.equal(document.querySelectorAll('h2').length, 1, 'formatted');
    assert.equal(Boolean(document.querySelector('.katex')), missing === 'math');
    assert.ok(!worker.sent.some((message) => message.answered && message.text === text));
  });
}

test('an opening with the worker up parses only what a frame holds on the page', async (t) => {
  await client.preloadSyncMarkdownParser();
  const worker = await workerUp(t);
  const texts = [reply('Longest', 20_000), reply('Long', 8_000), reply('Short', 900)];
  await openRows(t, texts);
  const page = parsedOnPage(texts);
  t.diagnostic(`parsed in the opening's commit: ${page.parses} replies, ${page.characters} characters`);
  assert.deepEqual(page, { parses: 1, characters: 900 });
  assert.equal(pending(), 2, 'the long replies hold the opening');
  await act(worker.answerAll);
  assert.equal(pending(), 0);
  assert.deepEqual(
    [...document.querySelectorAll('h2')].map((heading) => heading.textContent),
    ['Longest', 'Long', 'Short']
  );
});

test('a worker that answers late costs the opening a bounded wait: the page parses the reply itself', async (t) => {
  await client.preloadSyncMarkdownParser();
  const worker = await workerUp(t);
  const text = reply('Silent', 20_000);
  const wait = client.entryParseWaitMs(text.length);
  assert.ok(wait > 50 && wait < 200, `${wait} ms for ${text.length} characters`);
  t.mock.timers.enable({ apis: ['setTimeout'] });
  await openRows(t, [text]);
  await act(async () => t.mock.timers.tick(Math.floor(wait) - 1));
  assert.equal(pending(), 1);
  await act(async () => t.mock.timers.tick(2));
  assert.equal(pending(), 0, 'shown without the worker');
  assert.deepEqual(
    worker.sent.filter((message) => message.answered && message.text === text),
    []
  );
});

test('with no worker up an opening waits for none: the page parses in the commit', async (t) => {
  await client.preloadSyncMarkdownParser();
  const worker = installWorker(t);
  const text = reply('Cold', 20_000);
  await openRows(t, [text]);
  assert.equal(pending(), 0);
  assert.equal(worker.started(), 0);
});

test('a press starts the worker, and the lane sends it the last reply before any row mounts', async (t) => {
  await client.preloadSyncMarkdownParser();
  const worker = installWorker(t);
  const sessionId = 'press-parse';
  window.mixdogDesktop = {
    previewSession: async (id) => ({ sessionId: id, items: [] }),
    prefetchSession: async () => true,
    invokeCapability: async () => ({ value: { status: 'none', files: [] } }),
  };
  t.after(() => {
    defaultSessionLaneStore.clear();
    defaultSessionLaneStore.setShownSessionIds([]);
    delete window.mixdogDesktop;
  });
  void prepareSessionOpen(sessionId);
  assert.equal(worker.started(), 1, 'up from the press');
  assert.deepEqual(worker.texts(), [], 'with nothing to parse yet');
  confirmSessionOpen(sessionId);
  finalizeSessionOpen(currentOpenToken(sessionId));
  defaultSessionLaneStore.setShownSessionIds([sessionId]);
  const last = reply('Last', 20_000);
  defaultSessionLaneStore.apply({
    sessionId,
    frameSource: 'live',
    snapshot: {
      sessionId,
      items: [
        { id: 'u0', kind: 'user', text: 'first' },
        { id: 'a0', kind: 'assistant', text: reply('First', 5_000) },
        { id: 'u1', kind: 'user', text: 'second' },
        { id: 'a1', kind: 'assistant', text: last },
      ],
      transcriptPositioned: true,
      transcriptWindowVersion: 1,
    },
  });
  assert.deepEqual(worker.texts(), [last], 'sent in the delivery itself');
  await act(worker.answerAll);
  await openRows(t, [last]);
  assert.equal(pending(), 0, 'its row mounts parsed');
});

test('once the reply the entry took is parsed, the others in view are waited for no longer than it was', async (t) => {
  await client.preloadSyncMarkdownParser();
  await workerUp(t);
  const texts = [reply('Taken', 9_000), reply('Next', 9_000), reply('Last', 7_000), reply('Out of view', 8_000)];
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const opening = await openRows(t, texts, ['entry', true, false, true], 1);
  await act(async () => t.mock.timers.tick(Math.ceil(client.entryParseWaitMs(9_000))));
  assert.equal(pending(), 3, 'the one taken is parsed');
  await act(async () => t.mock.timers.tick(Math.ceil(client.entryParseWaitMs(24_000)) - 1));
  assert.equal(pending(), 3, 'the others have their time');
  await act(async () => t.mock.timers.tick(2));
  assert.equal(pending(), 1);
  opening.show();
  await act(async () => t.mock.timers.tick(60_000));
  assert.equal(pending(), 1, 'the one out of view is left to the worker');
});

test('an opening on a row whose place waits for the rows below it waits for each no longer than for one in view', async (t) => {
  await client.preloadSyncMarkdownParser();
  await workerUp(t);
  const texts = [reply('Placed', 900), reply('Below', 9_000), reply('Farther below', 9_500)];
  t.mock.timers.enable({ apis: ['setTimeout'] });
  await openRows(t, texts, ['entry', 'entry', true], 2);
  assert.equal(pending(), 2);
  await act(async () => t.mock.timers.tick(Math.ceil(client.entryParseWaitMs(9_000))));
  assert.equal(pending(), 1);
  await act(async () => t.mock.timers.tick(Math.ceil(client.entryParseWaitMs(9_500))));
  assert.equal(pending(), 0);
});

test('once the opening is shown, replies out of view are left to the worker', async (t) => {
  await client.preloadSyncMarkdownParser();
  const worker = await workerUp(t);
  const texts = [reply('In view', 9_500), reply('Out of view', 9_500)];
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const opening = await openRows(t, texts, ['entry', true]);
  await act(async () => t.mock.timers.tick(Math.ceil(client.entryParseWaitMs(9_500))));
  opening.show();
  await act(async () => t.mock.timers.tick(60_000));
  assert.equal(pending(), 1);
  await act(worker.answerAll);
  assert.equal(pending(), 0);
});

test('a reply past what the parse cache keeps shows the parse it waited for, parsed once', async (t) => {
  await client.preloadSyncMarkdownParser();
  const worker = await workerUp(t);
  const texts = [reply('Huge', 140_000), reply('Second', 9_000)];
  await openRows(t, texts);
  const huge = worker.sent.find((message) => message.text === texts[0]);
  await act(async () => {
    const root = parseMarkdownToHast('## By the worker');
    huge.answered = true;
    huge.worker.listeners.message({ data: { id: huge.id, root } });
    await new Promise((resolve) => setImmediate(resolve));
  });
  assert.deepEqual(
    [...document.querySelectorAll('h2')].map((heading) => heading.textContent),
    ['By the worker']
  );
});
