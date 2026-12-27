// The phone holds a tab (its retry, its recovery frames, its output decoder) exactly while the tab's terminal lives. The core's answers,
// tab list rows and terminal-lane exits name the terminal of an id alike (`terminal: {core, incarnation}`). A tab list ends a held tab
// only when it is known to be no older than the terminal held, an exit only when it names that terminal, and what the phone knew of one
// terminal of an id is never carried over to another. Terminals of two runs of the core have no order; a store without the list, a
// reconnect, or a list from before the terminal says nothing.
import assert from 'node:assert/strict';
import test from 'node:test';
import { adapter, followTerminalOutput } from './remote-protocol-terminal.ts';
import { installTestDom } from './test-support/test-dom.mjs';

const tick = () => new Promise((resolve) => setTimeout(resolve, 0));

/** A terminal as the core names it: its incarnation within the run `core`. */
const T = (incarnation, core = 'run-1') => ({ core, incarnation });

/** The `terminalTabs` section as the core publishes it, from `[id, terminal, running?]` per tab (a number is that incarnation of run-1). */
const listing = (...tabs) =>
  tabs.map(([id, terminal, running = true]) => ({
    id,
    shell: 'pwsh',
    running,
    cwd: null,
    terminal: typeof terminal === 'number' ? T(terminal) : terminal,
    sizeOwner: null,
  }));

/** A relay frame of `text` from the output stream `stream`, starting at `offset` of it, of `terminal` when the core names it. */
const frame = (id, text, stream, offset, terminal) => ({
  processHandle: id,
  bytesB64: Buffer.from(text).toString('base64'),
  outputStream: stream,
  outputOffset: offset,
  ...(terminal ? { terminal } : {}),
});

/** A follower whose attach answers `answer(id)`. `held()` is the tabs a gap replay attaches: the tabs still held. */
function follower(answer = () => ({ replay: '' })) {
  const asked = [];
  const output = followTerminalOutput(
    async (id) => {
      asked.push(id);
      return answer(id);
    },
    () => undefined,
    () => true
  );
  const held = async () => {
    asked.length = 0;
    output.gap();
    await tick();
    return [...asked].sort();
  };
  return { output, held };
}

test('a tab the phone just created is not forgotten by a list or snapshot that predates it', async () => {
  const { output, held } = follower();
  output.listed(listing(['term_other', 3]));
  output.hold('term_new', T(7));
  output.listed(listing(['term_other', 3]));
  output.listed(listing());
  assert.deepEqual(await held(), ['term_new'], 'lists from before the core published it');
  output.listed(listing(['term_new', 7]));
  output.listed(listing(['term_other', 3]));
  assert.deepEqual(await held(), [], 'listed, then left out');
});

test('a gap replay recovers every live held tab and holds the terminal its attach answers', async () => {
  const answers = {
    term_a: { replay: 'a', replayCut: { stream: 's', offset: 0 }, terminal: T(5) },
    // The desktop respawned it: the attach answers the id's next terminal.
    term_b: { replay: 'b', replayCut: { stream: 's', offset: 0 }, terminal: T(12) },
    term_c: { replay: 'c', replayCut: { stream: 's', offset: 0 }, terminal: T(3) },
  };
  const events = [];
  const asked = [];
  const output = followTerminalOutput(
    async (id) => {
      asked.push(id);
      return answers[id];
    },
    (event) => events.push(event),
    () => true
  );
  output.listed(listing(['term_a', 5], ['term_b', 6]));
  output.hold('term_a', T(5));
  output.hold('term_b', T(6));
  // The phone's own, not listed yet.
  output.hold('term_c', T(3));
  output.gap();
  await tick();
  assert.deepEqual(asked, ['term_a', 'term_b', 'term_c']);
  assert.deepEqual(events, [
    { id: 'term_a', data: 'a', reset: true },
    { id: 'term_b', data: 'b', reset: true },
    { id: 'term_c', data: 'c', reset: true },
  ]);
  // A list from the respawn, before the core published the next terminal: older than the terminal now held.
  output.listed(listing(['term_a', 5]));
  asked.length = 0;
  output.gap();
  await tick();
  assert.deepEqual(asked, ['term_a', 'term_b', 'term_c']);
});

test('a late exit of an earlier terminal of the id does not end the terminal the phone holds now', async () => {
  const { output, held } = follower();
  output.hold('t1', T(5));
  output.forget('t1');
  output.hold('t1', T(10));
  output.end('t1', { processHandle: 't1', code: 0, outputStream: 'stream-5', terminal: T(5) });
  assert.deepEqual(await held(), ['t1']);
  // Queued behind a gap's recovery, and read once it is done.
  output.gap();
  output.end('t1', { processHandle: 't1', code: 0, outputStream: 'stream-5', terminal: T(5) });
  await tick();
  assert.deepEqual(await held(), ['t1']);
  output.end('t1', { processHandle: 't1', code: 0, outputStream: 'stream-10', terminal: T(10) });
  assert.deepEqual(await held(), [], 'the exit of the terminal held ends it');
});

test("outside a gap, what an earlier terminal of a held id writes as it is replaced never reaches the pane, and a later terminal's output makes it the one held", async () => {
  const events = [];
  const output = followTerminalOutput(
    async () => ({ replay: '' }),
    (event) => events.push(event),
    () => true
  );
  output.hold('t1', T(10));
  output.frame('t1', frame('t1', 'old', 'stream-5', 9, T(5)));
  output.frame('t1', frame('t1', 'ten', 'stream-10', 0, T(10)));
  // Respawned by another client: the next terminal's output comes before any answer or list names it.
  output.frame('t1', frame('t1', 'eleven', 'stream-11', 0, T(11)));
  output.frame('t1', frame('t1', 'late', 'stream-10', 3, T(10)));
  output.frame('t2', frame('t2', 'unheld', 'stream-2', 0, T(2)));
  assert.deepEqual(events, [
    { id: 't1', data: 'ten' },
    { id: 't1', data: 'eleven' },
    { id: 't2', data: 'unheld' },
  ]);
});

/** A follower whose attaches stay out until `answer(id, reply)`, oldest first, and everything it emitted. */
function paced() {
  const events = [];
  const out = [];
  const output = followTerminalOutput(
    (id) => new Promise((resolve) => out.push({ id, resolve })),
    (event) => events.push(event),
    () => true
  );
  const asked = () => out.map(({ id }) => id);
  const answer = async (id, reply) => {
    out
      .splice(
        out.findIndex((read) => read.id === id),
        1
      )[0]
      .resolve(reply);
    await tick();
  };
  return { output, events, asked, answer };
}
/** An attach of t1's terminal answered with `replay`, the whole output of the stream `s` so far. */
const screen = (replay) => ({
  id: 't1',
  replay,
  replayCut: { stream: 's', offset: Buffer.byteLength(replay) },
  terminal: T(1),
});

test('a gap that comes while a tab is being opened is made up for once the tab is open', async () => {
  const { output, events, asked, answer } = paced();
  const before = output.gaps();
  output.gap();
  assert.deepEqual(asked(), []);
  output.hold('t1', T(1), screen('one'), before);
  output.frame('t1', frame('t1', 'three', 's', 6, T(1)));
  assert.deepEqual(asked(), ['t1']);
  // A second gap before that replay came: only the answer to the last one counts.
  output.gap();
  output.frame('t1', frame('t1', 'four', 's', 11, T(1)));
  await answer('t1', screen('onetwo'));
  assert.deepEqual(events, []);
  await answer('t1', screen('onetwothree'));
  assert.deepEqual(events, [
    { id: 't1', data: 'onetwothree', reset: true },
    { id: 't1', data: 'four' },
  ]);
});

test('a tab opened in a second place loses and repeats nothing in either, in a recovery or out of one', async () => {
  const { output, events, asked, answer } = paced();
  output.hold('t1', T(1));
  output.frame('t1', frame('t1', 'one', 's', 0, T(1)));
  // The second place draws its answer itself; it holds output the first has not been sent yet.
  output.hold('t1', T(1), screen('onetwo'), output.gaps());
  output.frame('t1', frame('t1', 'two', 's', 3, T(1)));
  assert.deepEqual(events.splice(0), [
    { id: 't1', data: 'one' },
    { id: 't1', data: 'onetwo', reset: true },
  ]);
  output.gap();
  output.frame('t1', frame('t1', 'four', 's', 11, T(1)));
  output.hold('t1', T(1), screen('onetwothreefour'), output.gaps());
  assert.deepEqual(asked(), ['t1'], 'one replay serves both');
  await answer('t1', screen('onetwothree'));
  assert.deepEqual(events, [
    { id: 't1', data: 'onetwothree', reset: true },
    { id: 't1', data: 'four' },
  ]);
});

/** The adapter installed on a client whose core lists what `list` says and answers every ensure and attach with a running terminal. */
function adapterPage(t, page = { epoch: 'core-1' }) {
  installTestDom(t);
  let tabs;
  const storeListeners = new Set();
  const attached = [];
  let notify;
  const client = {
    status: { state: 'ready' },
    server: { platformOs: 'windows', capabilities: { remote: page?.remote } },
    on: (listener) => {
      notify = listener;
      return () => undefined;
    },
    call: async (method, params) => {
      if (method === 'terminal/attach') attached.push(params.tabId);
      const terminal = T(params.tabId === 'term_desk' ? 3 : 7);
      return { id: params.tabId, replay: '', client: 'me', sizeOwner: null, terminal };
    },
    store: {
      section: (name) => (name === 'terminalTabs' && tabs !== undefined ? { value: tabs } : undefined),
      appFeed: () => ({ id: 'app', epoch: page.epoch, seq: 1 }),
      subscribe: (listener) => {
        storeListeners.add(listener);
        return () => storeListeners.delete(listener);
      },
    },
  };
  /** The core's tab list as a section change; `undefined` is an app snapshot without it. */
  const list = (value) => {
    tabs = value;
    const change =
      value === undefined ? { type: 'appSnapshot' } : { type: 'section', section: 'terminalTabs', key: null };
    for (const listener of [...storeListeners]) listener(change);
  };
  /** The tabs a gap replay attaches. */
  const gap = async () => {
    attached.length = 0;
    window.dispatchEvent(new window.Event('mixdog:remote-terminal-gap'));
    await tick();
    return [...attached].sort();
  };
  let wired;
  const host = {
    ctx: {
      // Away from the terminal lane: no output, no exit, no gap of its own.
      activeLanes: new Set(),
      termListeners: new Set(),
      termActivityListeners: new Set(),
      termSizeOwnerListeners: new Set(),
      folderChangeListeners: new Set(),
      terminalRunListeners: new Set(),
      fanOut: (listeners, value) => {
        for (const listener of listeners) listener(value);
      },
      phone: { start: async () => undefined },
    },
    client: () => client,
    declareLane: () => undefined,
    onClient: (listener) => {
      wired = listener;
      return () => undefined;
    },
  };
  const stop = adapter.install(host);
  wired(client);
  return { host, list, gap, attached, notify: (event) => notify(event), stop };
}

test('the phone shows the tabs the PC opened in a session, and another PC’s list takes none away', async (t) => {
  const { getSessionTerminalTabs, openSessionTerminalTab } = await import('./session-terminal-tabs.ts');
  const page = { epoch: 'core-1', remote: { terminalNumbers: true } };
  const { list, notify, stop } = adapterPage(t, page);
  const shown = () => getSessionTerminalTabs('shared').tabs.map((tab) => tab.n);
  list(listing(['session-terminal:shared', 1], ['session-terminal:shared:2', 2]));
  assert.deepEqual(shown(), [1, 2]);
  const made = openSessionTerminalTab('shared').n;
  assert.ok(made >= 1000, 'this core takes any number');
  notify({ type: 'status', status: { state: 'reconnecting', attempt: 0 } });
  page.epoch = 'core-2';
  notify({ type: 'status', status: { state: 'ready' } });
  list(listing());
  assert.deepEqual(shown(), [1, 2, made], 'nor does the PC’s next core, which has no terminal yet');
  stop();
  const other = adapterPage(t, { epoch: 'other' });
  other.list(listing(['session-terminal:elsewhere', 1]));
  assert.deepEqual(shown(), [1, 2, made]);
  other.stop();
});
