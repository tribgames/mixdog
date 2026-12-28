// The phone's chat thread as the phone renders it (PaneConversation on the phone surface), fed by the phone's own chat adapter over a
// protocol client whose core is scripted here.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import React, { act } from 'react';
import { installPhonePaneDom } from './test-support/phone-pane-dom.mjs';

const protocolOptions = JSON.parse(
  readFileSync(new URL('../../../../packages/protocol-client/conformance/options.json', import.meta.url), 'utf8')
);
const ISLAND_READ = async () => ({
  value: { supported: true, authoritative: true, snapshotKind: 'worktree', patch: '', files: [], agents: [] },
});
const threadRow = (id) => ({
  id,
  preview: '',
  title: '',
  updatedAt: 1,
  messageCount: 0,
  cwd: '/w',
  classification: {},
  projectPath: null,
});

const at = (n) => ({ at: n * 1000 });
const question = (n) => ({
  id: `u${n}`,
  type: 'userMessage',
  content: [{ type: 'text', text: `question ${n}` }],
  meta: at(n),
});
const toolCalls = (n, count) =>
  Array.from({ length: count }, (_, k) => ({
    id: `c${n}_${k}`,
    type: 'toolCall',
    name: 'read',
    input: { path: `f${k}` },
    output: 'ok',
    meta: { status: 'completed', ...at(n) },
  }));
const reply = (n) => [
  { id: `a${n}`, type: 'agentMessage', text: `answer ${n}`, meta: at(n) },
  { id: `e${n}`, type: 'turnEnd', status: 'completed', elapsedMs: 10, meta: at(n) },
];

/** One turn as the core stores it: a prompt, its reasoning, `calls` tool calls (one card), the reply and its end. */
const turn = (n, calls = 8) => [
  question(n),
  { id: `r${n}`, type: 'reasoning', meta: at(n) },
  ...toolCalls(n, calls),
  ...reply(n),
];

/** A core holding `items` behind a view of its newest 200 (store.rs WINDOW_ROWS): a resume sends the newest `lastItems` of the
 *  view, one from the window already folded replays nothing, and `thread/items/list` reads the history by position. `live`
 *  adds items to the thread while it is followed; while `withholdSnapshots` is set a resume is answered and its snapshot is not
 *  sent. */
function core(items) {
  let seq = 0;
  let link;
  const epoch = 'e1';
  const resumes = [];
  /** The id a client shows for an item, which is how the core names it to clients (a prompt by its submission). */
  const shownId = (item) => item.clientSubmissionId || item.id;
  const c = {
    resumes,
    /** Each `thread/resume` received: its window and whether it continued a fold (`resumeFrom`) or opened the thread. */
    opens: [],
    /** The cursors of the `thread/items/list` reads received. */
    reads: [],
    /** The most items one history page carries (the core cuts a page by bytes). */
    pageItems: Number.POSITIVE_INFINITY,
    withholdSnapshots: false,
    /** A rewind to `kept` items: the rest are discarded, and the feed says so by the last item kept. `hasOlder` is the core's,
     *  about its own window of the newest 200 (mutation.rs `history_reset`), whatever the client holds of it. */
    rewind(threadId, kept) {
      const hasOlder = items.length > 200;
      items.length = kept;
      link.serverSend({
        method: 'thread/historyReset',
        params: { threadId, reason: 'rewind', fromItemId: shownId(items[kept - 1]), hasOlder },
        feed: { id: threadId, epoch, seq: ++seq },
      });
      link.serverSend({
        method: 'thread/frame',
        params: { threadId, structureChanged: true },
        feed: { id: threadId, epoch, seq: ++seq },
      });
    },
    live(threadId, added) {
      for (const item of added) {
        items.push(item);
        link.serverSend({
          method: 'item/completed',
          params: { threadId, item },
          feed: { id: threadId, epoch, seq: ++seq },
        });
      }
      link.serverSend({
        method: 'thread/frame',
        params: { threadId, structureChanged: true },
        feed: { id: threadId, epoch, seq: ++seq },
      });
    },
    serve(request, conn) {
      link = conn;
      const { method, params } = request;
      if (method === 'thread/resume') {
        resumes.push(params.window.lastItems);
        const thread = threadRow(params.threadId);
        const from = params.resumeFrom;
        c.opens.push({ items: params.window.lastItems, continued: Boolean(from) });
        if (from && from.window?.lastItems === params.window.lastItems) {
          const subscription = { id: 's', mode: 'replay', epoch, startSeq: from.seq + 1, liveSeq: seq + 1 };
          conn.serverSend({ id: request.id, result: { thread, subscription } });
          return;
        }
        const shown = items.slice(-200).slice(-params.window.lastItems);
        const at = ++seq;
        const subscription = { id: 's', mode: 'snapshot', epoch, startSeq: at, liveSeq: at + 1 };
        conn.serverSend({ id: request.id, result: { thread, subscription } });
        if (c.withholdSnapshots) return;
        conn.serverSend({
          method: 'thread/snapshot',
          params: {
            thread,
            items: shown,
            state: { route: { provider: 'p', model: 'm' } },
            hasOlder: shown.length < items.length,
          },
          feed: { id: params.threadId, epoch, seq: at },
        });
        return;
      }
      if (method === 'thread/items/list') {
        // reads.rs `items_window_in`: an item anchor or an opaque cursor names an item, and the answer names where the history
        // goes on in the direction read (`nextCursor`) and back (`backwardsCursor`).
        c.reads.push(params.cursor);
        const anchor = typeof params.cursor === 'string' ? params.cursor : params.cursor?.itemId;
        const end = items.findIndex((item) => item.id === anchor || shownId(item) === anchor);
        assert.ok(end >= 0, `a page is read before an item the core holds: ${JSON.stringify(params.cursor)}`);
        const start = Math.max(0, end - Math.min(params.limit, c.pageItems));
        const data = items.slice(start, end);
        conn.serverSend({
          id: request.id,
          result: {
            data,
            hasOlder: start > 0,
            hasNewer: true,
            ...(start > 0 && data.length ? { nextCursor: data[0].id } : {}),
            ...(data.length ? { backwardsCursor: data.at(-1).id } : {}),
          },
        });
        return;
      }
      conn.serverSend({ id: request.id, result: {} });
    },
  };
  return c;
}

/** The questions the rendered thread shows, read from the messages' text (their send times follow it). */
const questionsShown = (log) =>
  [...log.querySelectorAll('.message-body')].flatMap((body) =>
    [...body.textContent.matchAll(/question (\d+)/g)].map((match) => Number(match[1]))
  );

/** The phone pane, its rows 40px tall, showing thread `t1` as the phone's chat adapter hands it the core's states.
 *
 *  `pages` are the pane's page requests (`prefetchSession`). While `pages.hold` is 'request' a page waits before the host is
 *  asked; while it is 'ack' the host is asked at once and the pane waits for its answer. `pages.release()` lets those waiting go
 *  on, in order. */
async function phoneThread(t, items, { hold = null, pageItems } = {}) {
  const pane = await installPhonePaneDom(t);
  const { dom } = pane;
  const heightOf = (element) => {
    if (element.classList.contains('transcript')) return 800;
    return element.classList.contains('transcript-virtual-row') ? 40 : 0;
  };
  class RowObserver {
    constructor(callback) {
      this.callback = callback;
    }
    observe(target) {
      const blockSize = heightOf(target);
      const size = { inlineSize: 412, blockSize };
      this.callback([{ target, contentRect: { width: 412, height: blockSize }, borderBoxSize: [size] }], this);
    }
    unobserve() {}
    disconnect() {}
  }
  globalThis.ResizeObserver = RowObserver;
  dom.window.ResizeObserver = RowObserver;
  dom.window.HTMLElement.prototype.getBoundingClientRect = function getBoundingClientRect() {
    const height = heightOf(this);
    const width = height > 0 ? 412 : 0;
    return { x: 0, y: 0, top: 0, left: 0, right: width, bottom: height, width, height, toJSON() {} };
  };
  // The client reads setImmediate when it schedules a turn: counted here, the turns it still owes are known.
  const loopTurn = globalThis.setImmediate;
  let turnsOwed = 0;
  globalThis.setImmediate = (callback, ...args) => {
    turnsOwed += 1;
    return loopTurn(() => {
      turnsOwed -= 1;
      callback(...args);
    });
  };
  t.after(() => {
    globalThis.setImmediate = loopTurn;
  });
  const { connect, sessionReducer } = await import('../../../../packages/protocol-client/src/index.ts');
  const { MockNetwork } = await import('../../../../packages/protocol-client/src/mock.ts');
  const { phoneChatAdapter } = await import('./remote-protocol-chat.ts');
  const { createRemoteSessionInbox } = await import('./remote-session-inbox.ts');
  const c = core(items);
  if (pageItems) c.pageItems = pageItems;
  const net = new MockNetwork();
  const connecting = connect({
    target: { id: 'local' },
    connector: net,
    clientInfo: protocolOptions.clientInfo,
    capabilities: protocolOptions.capabilities,
    threadReducer: sessionReducer,
    clock: { sleep: () => Promise.resolve() },
    random: () => 0,
  });
  const conn = await net.accept();
  const init = JSON.parse(await conn.nextSent());
  conn.serverSend({ id: init.id, result: { ...protocolOptions.initializeResult, serverInstanceId: 's1' } });
  await conn.nextSent();
  void (async () => {
    for (;;) c.serve(JSON.parse(await conn.nextSent()), conn);
  })();
  const client = await connecting;
  const ctx = {
    sessionsCatalog: { publish() {} },
    sessionInbox: createRemoteSessionInbox({ onGap() {} }),
    viewSettledListeners: new Set(),
    phone: { start: () => new Promise(() => undefined) },
  };
  const host = {
    ctx,
    client: () => client,
    declareLane() {},
    onClient: (listener) => {
      listener(client);
      return () => {};
    },
  };
  ctx.sessionInbox.subscribe((update) => pane.defaultSessionLaneStore.apply(update));
  const adapter = phoneChatAdapter();
  const stop = adapter.install(host);
  t.after(async () => {
    stop();
    await client.close();
  });
  const pages = { hold, waiting: [], asked: new Set(), release: async () => {} };
  dom.window.mixdogDesktop = {
    prefetchSession: (sessionId, limit) => {
      const ask = () => {
        const answer = adapter.calls.prefetchSession([sessionId, limit], host);
        const answered = () => pages.asked.delete(answer);
        pages.asked.add(answer);
        answer.then(answered, answered);
        return answer;
      };
      if (!pages.hold) return ask();
      const answer = pages.hold === 'ack' ? ask() : null;
      answer?.catch(() => {});
      return new Promise((resolve, reject) => pages.waiting.push(() => (answer ?? ask()).then(resolve, reject)));
    },
    readTranscriptHistory: (sessionId, request) => adapter.calls.readTranscriptHistory([sessionId, request], host),
    invokeCapability: ISLAND_READ,
  };
  /** Until the client has no loop turn of its fold left to run (client.ts `nextMacrotask`, a `setImmediate` under Node):
   *  what the core sent is folded and handed to the pane. Then the pane's frames run. */
  const round = async () => {
    await act(async () => {
      do await new Promise((resolve) => loopTurn(resolve));
      while (turnsOwed > 0);
    });
    await act(async () => {
      for (const [id, callback] of [...pane.frames]) {
        pane.frames.delete(id);
        callback(performance.now());
      }
    });
  };
  const settle = async (rounds) => {
    for (let count = 0; count < rounds; count += 1) await round();
  };
  /** The phone's view opens the pane's thread (phone-view.ts VIEW_WINDOW), and the pane shows it. */
  const open = async () => {
    await client.resumeThread('t1', { lastItems: 50 }, { join: true, follow: true });
    await settle(1);
    await act(async () => pane.root.render(pane.element('t1')));
    await settle(40);
  };
  pages.release = async (count = pages.waiting.length) => {
    for (const next of pages.waiting.splice(0, count)) next();
    await settle(6);
  };
  await open();
  const log = () => pane.dom.window.document.querySelector('.transcript');
  /** The reader scrolls to the top of what the pane holds, again after each page lands, up to `rounds` times. */
  const scrollToTop = async (rounds) => {
    for (let round = 0; round < rounds && !questionsShown(log()).includes(0); round += 1) {
      const element = log();
      await act(async () => {
        element.dispatchEvent(
          new pane.dom.window.WheelEvent('wheel', { deltaY: -element.scrollHeight, bubbles: true })
        );
        element.scrollTop = 0;
        element.dispatchEvent(new pane.dom.window.Event('scroll'));
      });
      await settle(4);
      // The page this scroll asked for is drawn a round after the core answers it, however long the answer takes.
      while (pages.asked.size > 0) {
        await act(async () => {
          await Promise.allSettled([...pages.asked]);
        });
        await round();
      }
    }
  };
  /** The pane closes and the view lets the thread go; `open` shows it again. */
  const close = async () => {
    await act(async () => pane.root.render(null));
    await client.unsubscribeThread('t1');
    await settle(1);
  };
  /** The pane's Retry as the phone's adapter forwards it (remote-shim-api.ts `prefetchSession`). */
  const retry = () => adapter.calls.prefetchSession(['t1', undefined, undefined, { retry: true }], host);
  /** A read of the thread's state: no rows named (session-read-request.ts). */
  const readState = () => adapter.calls.prefetchSession(['t1', undefined, 'trace-1'], host);
  return { pane, settle, log, scrollToTop, open, close, c, pages, retry, readState };
}

const lane = (items, fields = {}) => ({
  sessionId: 's',
  frameSource: 'live',
  snapshot: { sessionId: 's', provider: 'p', model: 'm', transcriptHasOlder: true, items, ...fields },
});
const exchange = (prefix, count) =>
  Array.from({ length: count }, (_, i) => ({
    kind: i % 2 ? 'assistant' : 'user',
    id: `${prefix}${i}`,
    text: `${prefix} ${i % 2 ? 'answer' : 'question'} ${i}`,
  }));

/** The phone pane over `recent` (and the lane `fields`: `busy` for a thread whose turn runs), with "hello phone" typed and sent;
 *  the PC has not answered. `bubble()` is where the sent message is drawn in the viewport (its top less the scroll offset), null
 *  when it is not drawn; `settle(sample)` runs the timers and the frames, sampling after each frame. */
async function sentFromPhone(t, recent, fields) {
  const pane = await installPhonePaneDom(t);
  const doc = pane.dom.window.document;
  pane.defaultSessionLaneStore.apply(lane(recent, fields));
  pane.dom.window.mixdogDesktop = { prefetchSession: () => new Promise(() => {}), invokeCapability: ISLAND_READ };
  const sent = [];
  const props = { ...pane.props('s'), submit: (_content, options) => new Promise(() => sent.push(options.id)) };
  const settle = async (sample = () => {}) => {
    for (let round = 0; round < 6; round += 1) {
      await act(async () => new Promise((resolve) => setTimeout(resolve, 0)));
      sample();
      await act(async () => {
        for (const [id, callback] of [...pane.frames]) {
          pane.frames.delete(id);
          callback(performance.now());
        }
      });
      sample();
    }
  };
  await act(async () => pane.root.render(React.createElement(pane.PaneConversation, props)));
  await settle();
  const textarea = doc.querySelector('textarea');
  const setValue = Object.getOwnPropertyDescriptor(pane.dom.window.HTMLTextAreaElement.prototype, 'value').set;
  await act(async () => {
    setValue.call(textarea, 'hello phone');
    textarea.dispatchEvent(new pane.dom.window.Event('input', { bubbles: true }));
  });
  await act(async () => {
    doc.querySelector('form').dispatchEvent(new pane.dom.window.Event('submit', { bubbles: true, cancelable: true }));
  });
  const bubble = () => {
    const rows = [...doc.querySelectorAll('.transcript-virtual-row')].filter((row) =>
      row.querySelector('.message.user')?.textContent.includes('hello phone')
    );
    assert.ok(rows.length <= 1, 'the message is drawn once');
    return rows[0] ? Number.parseFloat(rows[0].style.top) - doc.querySelector('.transcript').scrollTop : null;
  };
  const apply = (items, fields) => act(async () => pane.defaultSessionLaneStore.apply(lane(items, fields)));
  return { bubble, apply, settle, sent, own: () => ({ kind: 'user', id: sent[0], text: 'hello phone' }) };
}

test('a sent message stays put on screen while an older page lands before its own row, and when its row replaces it', async (t) => {
  const recent = exchange('recent', 6);
  const { bubble, apply, settle, own } = await sentFromPhone(t, recent);
  const landed = bubble();
  assert.notEqual(landed, null, 'the message shows as it is sent');
  const seen = [];
  const sample = () => seen.push(bubble());
  // History the phone asked for before the send lands first: older questions above the window.
  await apply([...exchange('older', 6), ...recent]);
  sample();
  await settle(sample);
  // Its own row arrives with the turn it started.
  await apply([...exchange('older', 6), ...recent, own()], { busy: true });
  sample();
  await settle(sample);
  assert.deepEqual(
    [...new Set(seen)],
    [landed],
    'the message is drawn, in one place on screen, through every frame of the page and of its own row'
  );
});

test("another device's message landing first leaves this phone's sent message drawn until its own row", async (t) => {
  const recent = exchange('recent', 6);
  const { bubble, apply, settle, own } = await sentFromPhone(t, recent);
  assert.notEqual(bubble(), null);
  const other = { kind: 'user', id: 'from-the-pc', text: 'sent on the PC' };
  await apply([...recent, other], { busy: true });
  await settle();
  assert.notEqual(bubble(), null, "the PC's row does not take the phone's message away");
  await apply([...recent, other, { kind: 'assistant', id: 'pc-answer', text: 'ok' }, own()], { busy: true });
  await settle();
  assert.notEqual(bubble(), null, 'its own row shows the message');
});

test("a message queued behind a running turn stays drawn when it leaves the queue and the PC's row lands, until its own row", async (t) => {
  const recent = exchange('recent', 6);
  const { bubble, apply, settle, sent, own } = await sentFromPhone(t, recent, { busy: true });
  assert.notEqual(bubble(), null, 'the message shows as it is sent');
  // The core holds it in the thread's queue, under the submission id.
  await apply(recent, { busy: true, queued: [{ id: sent[0], displayText: 'hello phone', submittedAt: 5 }] });
  await settle();
  assert.notEqual(bubble(), null, 'the queued message is drawn');
  // The queue empties and a user row lands: the PC's, sent into the same thread.
  const other = { kind: 'user', id: 'from-the-pc', text: 'sent on the PC', steered: true };
  await apply([...recent, other], { busy: true, queued: [] });
  await settle();
  assert.notEqual(bubble(), null, "the PC's row does not take the phone's waiting message away");
  // That turn ends without the phone's row.
  const ended = [
    ...recent,
    other,
    { kind: 'assistant', id: 'pc-answer', text: 'ok' },
    { kind: 'turndone', id: 'pc-end' },
  ];
  await apply(ended, { queued: [] });
  await settle();
  assert.notEqual(bubble(), null, 'nor does the end of that turn');
  await apply([...ended, own()], { busy: true, queued: [] });
  await settle();
  assert.notEqual(bubble(), null, 'its own row shows the message');
});

test('a thread closed while a page was on its way pages again when it is opened again', async (t) => {
  const { log, open, close, c, pages, settle } = await phoneThread(t, [question(0), ...toolCalls(0, 60), ...reply(0)], {
    hold: 'request',
  });
  assert.equal(pages.waiting.length, 1);
  // The page's resume is answered; the thread is let go before its snapshot.
  c.withholdSnapshots = true;
  await pages.release();
  assert.ok(c.resumes.at(-1) > 50, 'the page went to the core');
  await close();
  c.withholdSnapshots = false;
  pages.hold = null;
  const asked = c.resumes.length;
  await open();
  await settle(10);
  assert.ok(
    c.resumes.slice(asked).some((items) => items > 50),
    `the reopened thread's page was sent: ${c.resumes.slice(asked)}`
  );
  assert.deepEqual(questionsShown(log()), [0]);
  const { historyPagePending } = await import('./tool-full-output.tsx');
  assert.equal(historyPagePending(), false);
});

test("a rewind that keeps the window's first item is another window: its page is asked of the core again", async (t) => {
  // The view ends above the window, so the pane reads the question by position; then the tail is rewound.
  const { log, c, settle } = await phoneThread(t, [question(0), ...toolCalls(0, 300), ...reply(0)]);
  assert.deepEqual(questionsShown(log()), [0]);
  const asked = c.resumes.length;
  const read = c.reads.length;
  // 152 items stay: the fold keeps its first fifty, from the same item on, and the core's view now reaches the question.
  c.rewind('t1', 152);
  await settle(20);
  assert.ok(c.resumes.length > asked, `the window is grown again after the rewind: ${c.resumes.slice(asked)}`);
  assert.equal(c.reads.length, read, 'not read by position on the strength of the old window');
  assert.deepEqual(questionsShown(log()), [0]);
  const { historyPagePending } = await import('./tool-full-output.tsx');
  assert.equal(historyPagePending(), false);
});

test('a phone opening one question followed by a long run of tool calls shows the question', async (t) => {
  const { log } = await phoneThread(t, [question(0), ...toolCalls(0, 110), ...reply(0)]);
  assert.deepEqual(questionsShown(log()), [0], 'the run folds to one card: the window grew past it to the question');
});

test('a phone scrolls a long thread of tool runs back to its first question', async (t) => {
  const { log, scrollToTop } = await phoneThread(t, Array.from({ length: 30 }, (_, n) => turn(n)).flat());
  await scrollToTop(30);
  assert.ok(questionsShown(log()).includes(0), `the oldest question on screen: ${Math.min(...questionsShown(log()))}`);
});
