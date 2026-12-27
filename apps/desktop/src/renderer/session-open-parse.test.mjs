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
