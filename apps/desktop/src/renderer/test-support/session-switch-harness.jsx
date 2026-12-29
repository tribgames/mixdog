// Browser entry of the session-switch rig (session-switch-rig.mjs): the real PaneWorkspace and PaneConversation over the
// real lane store, fed by a core stand-in that folds its threads with the protocol client's own reducer. A thread is
// followed only while a pane shows it, and is resumed with the default tail, as service-route.ts does.
import { parseMarkdownToHast } from '../markdown-ast';
import { bumpTurnChangesEpoch, resetTurnChangesCache } from '../turn-changes-model';
import { _failMarkdownParsersForTest, readCachedStreamingMarkdownAst } from '../markdown-worker-client';
import { preloadMarkdownBody } from '../markdown-body-loader';
import { _runIdleReclaimForTest } from '../idle-reclaim';
import { useState } from 'react';
import { flushSync } from 'react-dom';
import { createRoot } from 'react-dom/client';
import { PaneConversation } from '../app-snapshot-views';
import { AgentSessionPanel } from '../AgentSessionPanel';
import { PaneWorkspace } from '../PaneWorkspace';
import { defaultSessionLaneStore } from '../session-lane-store';
import { remoteCatchUpChanged, setRemoteCatchUpSource } from '../remote-catch-up';
import { publishSessionRailSlot } from '../session-rail-layout';
import {
  activateTabInPaneLeaf,
  closeTabInPaneLeaf,
  createPaneLeaf,
  findPaneLeaf,
  openTabInPaneLeaf,
  paneActiveSelection,
  paneLeaves,
  splitPaneLeaf,
} from '../pane-layout';
import { PaneSideDock } from '../pane-side-dock';
import { setSessionPanelShown } from '../side-panel-preferences';
import { installShellViewport } from '../shell-viewport';
import { navigationKey } from '../text-format';
import { DESKTOP_TRANSCRIPT_TAIL_ITEMS } from '../../shared/desktop-transcript-limits';
import { desktopSessionState, sessionReducer, windowWant } from '../../../../../packages/protocol-client/src/index.ts';
import { rangeRows } from '../../../../../packages/protocol-client/src/positioned.ts';
import { windowDrawsFrom, windowOwes } from '../../../../../packages/protocol-client/src/transcript-window.ts';
import { installChatTextSize, setChatTextSize } from '../chat-text-size-preference';
import { requestTranscriptJump } from '../transcript-jump';
import { readerPlaceCount } from '../transcript-list-reader-place';
import {
  forgetTranscriptVirtualSnapshot,
  readTranscriptVirtualSnapshot,
  transcriptVirtualCacheStats,
} from '../transcript-virtual-cache';

const pos = (id) => `h1:0:${id}`;
const cont = (position) => ({ kind: 'continuation', position });
const END = { kind: 'end' };
const WORDS = 'transcript rows wrap differently at every width so a row that moved is visible ';
const stored = (item, record) => ({
  ...item,
  meta: { ...item.meta, ext: { ...item.meta?.ext, historyPosition: pos(record) } },
});

// ───────────────────────────── the core stand-in ─────────────────────────────

const threads = new Map();
const listeners = new Set();
let delivery = 'now';
const pending = [];
/** Every window move a pane asked, in order. */
const moves = [];
/** The connection is down: a call fails, and nothing is told. */
let cut = false;
let grantsAnything = false;
/** The moves asked of the core and not answered. */
const outstanding = new Set();
let stamp = 0;

function thread(id) {
  let t = threads.get(id);
  if (!t) {
    t = {
      id,
      records: [],
      loose: [],
      live: null,
      runtime: { busy: false },
      requests: [],
      sub: null,
      turn: 0,
      resumes: 0,
    };
    threads.set(id, t);
  }
  return t;
}

function emit(update) {
  for (const listener of [...listeners]) listener(update);
}

function publish(t) {
  if (!t.sub || t.sub.restoring) return;
  const snapshot = desktopSessionState(t.sub.fold, t.requests);
  if (t.sub.published?.fold === t.sub.fold && t.sub.published.requests === t.requests.length) return;
  t.sub.published = { fold: t.sub.fold, requests: t.requests.length };
  emit({
    sessionId: t.id,
    snapshot: t.revisions ? { ...snapshot, ...t.revisions } : snapshot,
    frameSource: 'live',
    streamPosition: { epoch: `e${t.resumes}`, seq: ++stamp, order: stamp },
  });
}

/** The core's announcement that a change is whole: the state it leaves is published (state-publisher.ts `due`). */
const FRAME = ['thread/frame', {}];
/** The notes the core tells only once every stored record before them has reached the subscription (release.rs
 *  `publish_then_read_line`, units.rs `Closing`). */
const AFTER_RECORDS = new Set([
  'turn/started',
  'turn/completed',
  'thread/queue/changed',
  'thread/window/changed',
  'thread/historyReset',
]);
const tellsRecord = ([method]) => method === 'thread/transcript/changed';

/** The next notification a lagging thread's page receives, folded; the state is published where the desktop publishes it.
 *  `recordsLate`: a stored record's rows, read back by the core, come after what it told meanwhile. */
function landNext(t, recordsLate) {
  let at = 0;
  if (recordsLate) while (at < t.lag.length && tellsRecord(t.lag[at])) at += 1;
  if (at === t.lag.length || AFTER_RECORDS.has(t.lag[at][0])) at = 0;
  const [[method, params]] = t.lag.splice(at, 1);
  if (!t.sub) return;
  t.sub.fold = sessionReducer.apply(t.sub.fold, { method, params: { threadId: t.id, ...params } });
  if ((t.sub.fold.frames ?? 0) !== (t.sub.published?.fold.frames ?? 0)) publish(t);
  windowLanded(t);
}

/** A lagging thread's move is over once the page holds another window than the one it was asked of, by its own change or
 *  by any other (protocol-client `windowMoved`). */
function windowLanded(t) {
  if (!t.sub?.landing || t.sub.fold.held?.version === t.sub.landing.base) return;
  const { over } = t.sub.landing;
  t.sub.landing = null;
  over();
}

/** Folds notifications of a followed thread and publishes the state they leave, as one frame does. */
function tell(t, ...notifications) {
  if (!t.sub) return;
  if (t.lag) {
    t.lag.push(...notifications, FRAME);
    return;
  }
  for (const [method, params] of notifications) {
    t.sub.fold = sessionReducer.apply(t.sub.fold, { method, params: { threadId: t.id, ...params } });
  }
  publish(t);
}

const unitOf = (record) => ({
  position: pos(record.id),
  items: record.items,
  ordinal: record.ordinal,
  ...(record.texts?.length ? { texts: record.texts } : {}),
});
/** The texts a response has streamed that the record of `items` takes and shows no row of (transcript_rows.rs
 *  `texts_unshown`): a settled one, the live one. */
const unshownTexts = (t, items) =>
  [...t.loose.filter((held) => held.type === 'agentMessage'), ...(t.live ? [t.live] : [])]
    .map((said) => said.id)
    .filter((said) => !items.some((item) => item.id === said));
/** A record stored: it takes the next ordinal of its thread's log, with room left as the records that show no row leave. */
function store(t, record) {
  t.ordinal = (t.ordinal ?? 0) + 1 + (t.records.length % 3);
  record.ordinal = t.ordinal;
  t.records.push(record);
}

function tailOf(t, lastItems) {
  let from = t.records.length;
  for (let items = 0; from > 0 && items < lastItems; from -= 1) items += t.records[from - 1].items.length;
  return from;
}

/** `thread/resume` with a `lastItems` window: the newest records, the rows no record holds, the reply being streamed. */
function resume(t) {
  t.resumes += 1;
  // What was told before the snapshot is in it. Its reader's moves go on, on the window it brings.
  if (t.lag) t.lag.length = 0;
  const { readers, queue, moving, landing } = (t.lag && t.sub) || {};
  const from = tailOf(t, DESKTOP_TRANSCRIPT_TAIL_ITEMS);
  const tail = t.records.slice(from);
  const loose = t.loose.filter((item) => item.type !== 'agentMessage' || item.meta.status === 'inProgress');
  if (t.live) loose.push({ type: 'agentMessage', id: t.live.id, text: t.live.text, meta: { status: 'inProgress' } });
  const fold = sessionReducer.initial({
    thread: { id: t.id },
    state: { runtime: t.runtime, queued: t.queued, route: { provider: 'openai-oauth', model: 'test-model' } },
    items: loose,
    hasOlder: from > 0,
    window: {
      windowVersion: (t.sub?.fold.held?.version ?? 0) + 1,
      lineage: 1,
      ranges: [{ id: 'tail', older: from > 0 && tail.length ? cont(pos(tail[0].id)) : END, newer: END }],
      added: [{ range: 'tail', units: tail.map(unitOf) }],
      followTail: true,
    },
  });
  t.sub = {
    fold,
    ranges: new Map([['tail', { older: from > 0 ? pos(tail[0]?.id) : null }]]),
    // The rows of the tail the core last gave (protocol-client `windowOwes`).
    fresh: rangeRows(fold.held, 'tail'),
    pages: 0,
    published: null,
    ...(moving ? { readers, queue, moving, landing } : {}),
  };
  publish(t);
  windowLanded(t);
}

/** `thread/read` of a thread, published as the replay it is: its newest rows, no window (session-lane.ts `readOnce`). */
function readOnce(t) {
  const from = tailOf(t, DESKTOP_TRANSCRIPT_TAIL_ITEMS);
  const fold = sessionReducer.initial({
    thread: { id: t.id },
    state: { runtime: t.runtime, route: { provider: 'openai-oauth', model: 'test-model' } },
    items: t.records.slice(from).flatMap((record) => record.items),
    hasOlder: from > 0,
  });
  emit({ sessionId: t.id, snapshot: desktopSessionState(fold, t.requests), frameSource: 'replay' });
}

function deliver(work) {
  if (cut) return;
  if (delivery === 'now') work();
  else pending.push(work);
}

function setVisible(ids) {
  const wanted = new Set(ids);
  for (const t of threads.values()) {
    if (!wanted.has(t.id)) t.sub = null;
  }
  for (const id of wanted) {
    const t = thread(id);
    if (t.sub || t.resuming) continue;
    t.resuming = true;
    deliver(() => {
      t.resuming = false;
      if (currentVisible.has(id) && !t.sub) resume(t);
    });
  }
}
let currentVisible = new Set();

/** What `thread/window/set` answers a move of the window held now (`windowWant`): the ranges kept and the
 *  `thread/window/changed` that tells them. null: the window serves the move as it is; false: the core refuses it. */
function windowChange(t, to) {
  const held = t.sub.fold.held;
  const others = [...(t.sub.readers?.values() ?? [])].filter((stood) => stood !== to);
  const want = windowWant(held, to, others, windowOwes(held, t.sub.fresh));
  if (!want) return null;
  const kept = new Map();
  const added = [];
  for (const range of want.ranges) {
    if (range.at === 'retain') {
      const known = t.sub.ranges.get(range.id);
      if (known) kept.set(range.id, known);
      continue;
    }
    const at = t.records.findIndex((record) => pos(record.id) === range.position);
    // A record the history no longer holds: the core refuses the change, or (`grantsAnything`) grants a window that
    // holds none of it.
    if (at < 0) {
      if (grantsAnything) continue;
      return false;
    }
    const last = t.records.length - 1;
    let from = at;
    let to = at;
    const before = range.at === 'before' ? range.rows : range.at === 'around' ? range.before : 0;
    const after = range.at === 'after' ? range.rows : range.at === 'around' ? range.after : 0;
    for (let rows = 0; from > 0 && rows < before; from -= 1) rows += t.records[from - 1].items.length;
    for (let rows = 0; to < last && rows < after; to += 1) rows += t.records[to + 1].items.length;
    const page = t.records.slice(from, to + 1);
    const rangeId = `q:${++t.sub.pages}`;
    kept.set(rangeId, { older: from > 0 ? pos(page[0].id) : null, newer: to < last ? pos(page.at(-1).id) : null });
    added.push({ range: rangeId, units: page.map(unitOf) });
  }
  // A want that follows the tail and retains no tail range: the tail is read anew from the newest records.
  if (want.followTail && !kept.has('tail')) {
    const from = tailOf(t, DESKTOP_TRANSCRIPT_TAIL_ITEMS);
    const tail = t.records.slice(from);
    kept.set('tail', { older: from > 0 ? pos(tail[0].id) : null });
    added.push({ range: 'tail', units: tail.map(unitOf) });
  }
  const removed = [...t.sub.ranges.keys()].filter((rangeId) => !kept.has(rangeId));
  const params = {
    subscriptionId: 'sub',
    requestId: `w${++stamp}`,
    windowVersion: held.version + 1,
    lineage: 1,
    atFeedPosition: { epoch: 'e', seq: stamp },
    ranges: [...kept].map(([rangeId, range]) => ({
      id: rangeId,
      older: range.older ? cont(range.older) : END,
      newer: range.newer ? cont(range.newer) : END,
    })),
    removed,
    added,
    followTail: true,
  };
  return { kept, params, anew: !want.ranges.some((range) => range.at === 'retain' && range.id === 'tail') };
}

/** A pane's move of the window: one request of a thread is out at a time (protocol-client `moveTranscriptWindow`), and
 *  the window changes when it lands. */
function move(id, to) {
  const t = thread(id);
  let sub = t.sub;
  const held = sub?.fold.held;
  // Served: the window the move left draws a row at or after the record asked for (`at`), as the client's driver answers.
  const served = () => {
    const now = t.sub?.fold.held;
    return to.kind !== 'at' || (now !== undefined && windowDrawsFrom(now, to.position));
  };
  if (!held || sub.restoring) return Promise.resolve(false);
  // Where each reader stands, as the client's driver keeps it (protocol-client `moveTranscriptWindow`).
  sub.readers ??= new Map();
  if (to.kind === 'follow') sub.readers.delete(to.reader ?? '');
  else sub.readers.set(to.reader ?? '', to);
  return new Promise((resolve, reject) => {
    const run = () => {
      if (t.lag && t.sub) sub = t.sub;
      const now = t.sub?.fold.held;
      if (t.sub !== sub || !now) return resolve(false);
      const change = windowChange(t, to);
      if (!change) {
        resolve(change === null && served());
        return void (t.lag && sub.queue?.shift()?.());
      }
      sub.moving = true;
      const work = () => {
        outstanding.delete(out);
        const over = () => {
          if (t.lag && t.sub) sub = t.sub;
          sub.moving = false;
          resolve(served());
          sub.queue?.shift()?.();
        };
        if (t.sub !== sub || sub.fold.held !== now) return over();
        sub.ranges = change.kept;
        if (t.lag) sub.landing = { base: now.version, over };
        tell(t, ['thread/window/changed', change.params]);
        if (change.anew && sub.fold.held) sub.fresh = rangeRows(sub.fold.held, 'tail');
        if (!t.lag) over();
      };
      const out = {
        reject,
        // The client's bound on the request passed (protocol-client `TRANSCRIPT_WINDOW_TIMEOUT_MS`): the move fails, its
        // answer never comes, and the thread's next move goes out.
        expire() {
          outstanding.delete(out);
          const at = pending.indexOf(work);
          if (at >= 0) pending.splice(at, 1);
          sub.moving = false;
          reject(new Error('The transcript window request was not answered.'));
          sub.queue?.shift()?.();
        },
      };
      outstanding.add(out);
      deliver(work);
    };
    if (!sub.moving) return run();
    // A record asked for while a move is out is read after it; any other move is served by the one that is out.
    if (to.kind !== 'at' && !t.lag) return resolve(true);
    sub.queue ??= [];
    sub.queue.push(run);
  });
}

const text = (seed, lines) => WORDS.repeat(1 + ((seed * 7) % lines));
const PICTURE =
  'data:image/svg+xml;utf8,' +
  encodeURIComponent(
    '<svg xmlns="http://www.w3.org/2000/svg" width="420" height="180"><rect width="420" height="180" fill="#888"/></svg>'
  );
/** A reply whose box is not known from its text: a code block, a table and a picture. */
const richText = (seed) =>
  [
    `Reply ${seed}: ${text(seed + 3, 3)}`,
    '```ts\n' +
      Array.from({ length: 3 + (seed % 5) }, (_, n) => `const value${n} = compute(${n}, "${seed}");`).join('\n') +
      '\n```',
    '| name | value |\n| --- | --- |\n' +
      Array.from({ length: 2 + (seed % 3) }, (_, n) => `| row ${n} | ${seed * n} |`).join('\n'),
    `![chart](${PICTURE})`,
  ].join('\n\n');

const core = {
  threads,
  /** 'now': a resume or a page lands in the call that asks it; 'held': when `release` says. */
  hold() {
    delivery = 'held';
  },
  release(count = pending.length) {
    for (const work of pending.splice(0, count)) work();
    if (pending.length === 0) delivery = 'now';
  },
  pendingCount: () => pending.length,
  /** The connection drops: what was asked and not answered is never answered, and every call from now on fails. */
  cut() {
    cut = true;
    pending.length = 0;
    delivery = 'now';
    for (const out of [...outstanding]) out.reject(new Error('The core connection is not open.'));
    outstanding.clear();
  },
  /** Every window move out and unanswered passes the client's bound on it: each fails, and is never answered. */
  expireMoves() {
    for (const out of [...outstanding]) out.expire();
    if (pending.length === 0) delivery = 'now';
  },
  /** The core grants a window around a record it does not hold, with no row of it. */
  grantAnything() {
    grantsAnything = true;
  },
  /** The thread is deleted: its lane ends for every pane, and it can no longer be read. */
  delete(id) {
    const t = thread(id);
    t.sub = null;
    t.deleted = true;
    emit({ sessionId: id, snapshot: null, frameSource: 'live', laneEnd: 'gone' });
  },
  resumes: (id) => thread(id).resumes,
  moves: () => moves,
  /** A read of the thread answered now, whatever follows it. */
  read: (id) => readOnce(thread(id)),
  /** The history lets go of a stored record (a rewind above it, a compaction). */
  forget(id, record) {
    const t = thread(id);
    t.records = t.records.filter((candidate) => candidate.id !== record);
  },
  followed: () => [...threads.values()].filter((t) => t.sub).map((t) => t.id),
  /** `turns` finished turns: a prompt, `tools` tool calls, a reply and its end. */
  seed(id, turns, options = {}) {
    for (let n = 0; n < turns; n += 1) core.turn(id, options);
  },
  /** `long`: a reply longer than a commit parses itself (markdown-worker-client.ts), so it is parsed off the page.
   *  `writes`: the turns (by number) that write a file, and the file each writes: a `write` call of the turn.
   *  `turnEndChanges`: attach sealed `changes` on `turnEnd` (boolean for all turns that have `core.changes`, or a map by turn number). */
  turn(id, { tools = 0, rich = false, long = false, writes = {}, turnEndChanges } = {}) {
    const n = core.prompt(id);
    for (let k = 0; k < tools; k += 1) core.tool(id, `${id}-t${n}.${k}`);
    // Several files are several calls in a row: the transcript shows them as one card.
    for (const [k, path] of [writes[n] ?? []].flat().entries()) {
      core.tool(id, `${id}-w${n}${k ? `.${k}` : ''}`, {
        name: 'write',
        input: { path, content: 'one\ntwo\nthree\n' },
      });
    }
    core.reply(
      id,
      long
        ? { body: `**Reply ${n}:** ${WORDS.repeat(1 + Math.ceil(4200 / WORDS.length))}\n\n- one\n- two` }
        : rich
          ? { body: richText(n) }
          : {}
    );
    const endChanges =
      typeof turnEndChanges === 'boolean'
        ? turnEndChanges
        : turnEndChanges && typeof turnEndChanges === 'object'
          ? turnEndChanges[n]
          : undefined;
    core.end(id, endChanges ? { changes: endChanges } : undefined);
    return n;
  },
  /** The core reads the followed tail anew from its newest records and lets the rest of the window go. */
  reread(id) {
    const t = thread(id);
    const held = t.sub?.fold.held;
    if (!held) return;
    const from = tailOf(t, DESKTOP_TRANSCRIPT_TAIL_ITEMS);
    const tail = t.records.slice(from);
    const removed = [...t.sub.ranges.keys()].filter((rangeId) => rangeId !== 'tail');
    t.sub.ranges = new Map([['tail', { older: from > 0 ? pos(tail[0].id) : null }]]);
    tell(t, [
      'thread/window/changed',
      {
        subscriptionId: 'sub',
        requestId: `c${++stamp}`,
        windowVersion: held.version + 1,
        lineage: 1,
        atFeedPosition: { epoch: 'e', seq: stamp },
        ranges: [{ id: 'tail', older: from > 0 ? cont(pos(tail[0].id)) : END, newer: END }],
        removed,
        added: [{ range: 'tail', units: tail.map(unitOf) }],
        followTail: true,
      },
    ]);
    if (t.sub?.fold.held) t.sub.fresh = rangeRows(t.sub.fold.held, 'tail');
  },
  /** A stored reply is written again (its record replaced), as a compaction or an edit of the history does. */
  rewrite(id, record, body) {
    const t = thread(id);
    const at = t.records.findIndex((candidate) => candidate.id === record);
    const items = t.records[at].items.map((item) => (item.type === 'agentMessage' ? { ...item, text: body } : item));
    t.records[at] = { ...t.records[at], items };
    if (t.sub?.fold.held?.units.has(pos(record))) {
      tell(t, ['thread/transcript/changed', { lineage: 1, change: { op: 'replace', unit: unitOf(t.records[at]) } }]);
    }
  },
  /** The rows the core holds for the pane that follows the thread: the tail's stretch and the one apart from it. */
  heldRows(id) {
    const fold = thread(id).sub?.fold;
    if (!fold) return 0;
    const state = desktopSessionState(fold, []);
    return (state.items?.length ?? 0) + (state.transcriptViewItems?.length ?? 0);
  },
  /** A prompt is stored as it is sent, and its turn runs. `sent`: the message the composer sent (`rig.onSubmit`). */
  prompt(id, sent) {
    const t = thread(id);
    const n = ++t.turn;
    const record = `${id}-u${n}`;
    const item = stored(
      {
        type: 'userMessage',
        id: record,
        ...(sent ? { clientSubmissionId: sent.id, meta: { at: sent.at } } : {}),
        content: [{ type: 'text', text: sent?.text ?? `Prompt ${n}: ${text(n, 2)}` }],
      },
      record
    );
    store(t, { id: record, items: [item] });
    t.runtime = { ...t.runtime, busy: true };
    tell(
      t,
      ['thread/transcript/changed', { lineage: 1, change: { op: 'insert', unit: unitOf(t.records.at(-1)) } }],
      ['thread/runtime/updated', { value: t.runtime }],
      ['turn/started', { turnId: `turn${n}` }]
    );
    return n;
  },
  /** A tool call: shown running until `done`, then stored as a record with `output`. */
  tool(id, callId, { done = true, name = 'read', input = { path: 'src/app.ts' }, output = 'ok' } = {}) {
    const t = thread(id);
    const base = { type: 'toolCall', id: callId, name, input, run: { callId } };
    if (!t.loose.some((item) => item.id === callId)) {
      t.loose.push({ ...base, meta: { status: 'inProgress' } });
      tell(t, ['item/started', { turnId: `turn${t.turn}`, item: t.loose.at(-1) }]);
    }
    if (!done) return;
    t.loose = t.loose.filter((item) => item.id !== callId);
    const item = stored({ ...base, output, meta: { status: 'completed' } }, callId);
    store(t, { id: callId, items: [item] });
    tell(t, ['thread/transcript/changed', { lineage: 1, change: { op: 'insert', unit: unitOf(t.records.at(-1)) } }]);
  },
  /** A call the model has started and not committed, as the core shows it: the live card `call:<callId>` (observer.rs
   *  `provisional_tool_item`) the session stamps `provisional` (actor.rs), told again as its arguments stream; after a cut
   *  response, the first card it left (actor.rs `shown_card`). `core.commit` stores it, `core.withdraw` takes it back. */
  started(id, callId, { name = 'read', input = {} } = {}) {
    const t = thread(id);
    t.taken ??= {};
    t.taken[callId] ??= t.cut?.shift() ?? `call:${callId}`;
    const item = {
      type: 'toolCall',
      id: t.taken[callId],
      name,
      input,
      run: { callId, live: true, count: 1, completedCount: 0 },
      meta: { status: 'inProgress', ext: { provisional: true } },
    };
    t.loose = t.loose.some((held) => held.id === item.id)
      ? t.loose.map((held) => (held.id === item.id ? item : held))
      : [...t.loose, item];
    tell(t, ['item/started', { turnId: `turn${t.turn}`, item }]);
  },
  /** The provider names started call `cardCallId` late: its card keeps its id and takes `callId` as its call
   *  (observer.rs `provisional_tool_item` with `replaces`). */
  reconcile(id, cardCallId, callId) {
    const t = thread(id);
    const card = t.loose.find((held) => held.id === `call:${cardCallId}`);
    const item = { ...card, run: { ...card.run, callId } };
    t.loose = t.loose.map((held) => (held === card ? item : held));
    tell(t, ['item/started', { turnId: `turn${t.turn}`, item }]);
  },
  withdraw(id, callId) {
    const t = thread(id);
    const item = t.loose.find((held) => held.id === `call:${callId}`);
    t.loose = t.loose.filter((held) => held !== item);
    const withdrawn = { ...item, meta: { status: 'interrupted', ext: { withdrawn: true } } };
    tell(t, ['item/completed', { turnId: `turn${t.turn}`, item: withdrawn }]);
  },
  /** The model's message carrying the started calls `callIds` is stored before any of them runs: one record whose calls
   *  are unanswered, as the core's window holds them (window.rs `open_call`: the provider id on `run.callId`, no `live`,
   *  no result), each with the id of the card it started as (`apply_provisional_tool_identities`), else `call:<callId>`.
   *  Text the message streamed before its calls is the record's first item. `input(callId)`: each call's completed
   *  arguments. */
  commit(id, callIds, input = () => ({})) {
    const t = thread(id);
    const stem = `${id}-m${t.turn}`;
    const earlier = t.records.filter((held) => held.id === stem || held.id.startsWith(`${stem}.`)).length;
    const record = earlier ? `${stem}.${earlier}` : stem;
    const said = t.live ? [stored({ type: 'agentMessage', id: t.live.id, text: t.live.text }, record)] : [];
    const calls = callIds.map((callId) => {
      const live = t.loose.find((held) => held.run?.callId === callId);
      const call = {
        type: 'toolCall',
        id: live?.id ?? `call:${callId}`,
        name: live?.name ?? 'read',
        input: input(callId),
      };
      return stored({ ...call, run: { callId, count: 1, completedCount: 0 }, meta: {} }, record);
    });
    const items = [...said, ...calls];
    const texts = unshownTexts(t, items);
    t.live = null;
    t.loose = t.loose.filter((held) => !texts.includes(held.id) && !items.some((item) => item.id === held.id));
    store(t, { id: record, items, texts });
    tell(t, ['thread/transcript/changed', { lineage: 1, change: { op: 'insert', unit: unitOf(t.records.at(-1)) } }]);
  },
  /** Committed call `callId` is answered: its record is told again with the result. */
  answered(id, callId, { output = 'ok', error = false } = {}) {
    const t = thread(id);
    const at = t.records.findIndex((held) => held.items.some((item) => item.run?.callId === callId));
    const items = t.records[at].items.map((item) =>
      item.run?.callId === callId
        ? {
            ...item,
            output,
            run: { ...item.run, completedCount: 1 },
            meta: { ...item.meta, status: error ? 'failed' : 'completed' },
          }
        : item
    );
    t.records[at] = { ...t.records[at], items };
    tell(t, ['thread/transcript/changed', { lineage: 1, change: { op: 'replace', unit: unitOf(t.records[at]) } }]);
  },
  /** The reply starts streaming (a row no record holds). `liveId`: the id it starts under, when the turn has said something
   *  before it. */
  stream(id, delta = '', revisions, liveId) {
    const t = thread(id);
    if (revisions) t.revisions = { ...t.revisions, ...revisions };
    if (!t.live) {
      t.live = { id: liveId ?? `${id}-r${t.turn}`, text: '' };
      tell(t, [
        'item/started',
        {
          turnId: `turn${t.turn}`,
          item: { type: 'agentMessage', id: t.live.id, text: '', meta: { status: 'inProgress' } },
        },
      ]);
    }
    if (delta) {
      // The retry of a cut response says something first: the cards that one left go, and the text begins where they stood
      // (producer.rs).
      if (t.cut?.length && delta.trim()) {
        for (const card of t.cut.splice(0)) core.withdraw(id, card.slice('call:'.length));
        const item = { type: 'agentMessage', id: t.live.id, text: t.live.text, meta: { status: 'inProgress' } };
        tell(t, ['item/started', { turnId: `turn${t.turn}`, item }]);
      }
      t.live.text += delta;
      tell(t, ['item/agentMessage/delta', { itemId: t.live.id, delta }]);
    }
  },
  /** The reply is stored. `storedId`: the id its record carries, when it is not the one it streamed under. */
  reply(id, { storedId, body: given } = {}) {
    const t = thread(id);
    const live = t.live;
    const record = storedId ?? live?.id ?? `${id}-r${t.turn}`;
    const body = live?.text || given || `Reply ${t.turn}: ${text(t.turn + 3, 5)}`;
    const items = [stored({ type: 'agentMessage', id: record, text: body }, record)];
    const texts = unshownTexts(t, items);
    t.live = null;
    t.loose = t.loose.filter((held) => !texts.includes(held.id));
    store(t, { id: record, items, texts });
    tell(t, ['thread/transcript/changed', { lineage: 1, change: { op: 'insert', unit: unitOf(t.records.at(-1)) } }]);
  },
  /** Agent `tag`'s answer reaches the session, as the core shows it (transcript_response.rs): a card at the end of the
   *  transcript, or, right after another agent's, one more response on that card. */
  agentReply(id, tag) {
    const t = thread(id);
    const last = t.records.at(-1);
    const held = last?.items.at(-1);
    const joins = held?.input?.surface === 'agent' && !t.live && t.loose.length === 0;
    const count = joins ? held.run.count + 1 : 1;
    const record = joins ? last.id : `${id}-w${tag}`;
    const item = stored(
      {
        type: 'toolCall',
        id: record,
        name: 'agent',
        input: { type: 'result', status: 'completed', task_id: `${id}-${tag}`, surface: 'agent' },
        meta: { at: Date.now(), status: 'completed', ext: { agentDirection: 'inbound', agentResponseHasBody: true } },
        run: { result: `${tag} is done`, rawResult: `${tag} is done`, count, completedCount: count },
      },
      record
    );
    if (joins) t.records[t.records.length - 1] = { ...last, items: [item] };
    else store(t, { id: record, items: [item] });
    tell(t, [
      'thread/transcript/changed',
      { lineage: 1, change: { op: joins ? 'replace' : 'insert', unit: unitOf(t.records.at(-1)) } },
    ]);
  },
  /** From now on what the core tells of the thread waits for `land`: the page receives it when a case says so. */
  lag(id) {
    thread(id).lag ??= [];
  },
  /** The page receives the next `count` notifications of a lagging thread, each on its own; how many still wait. */
  land(id, count = Infinity, recordsLate = false) {
    const t = thread(id);
    for (let n = 0; n < count && t.lag.length > 0; n += 1) landNext(t, recordsLate);
    return t.lag.length;
  },
  /** The connection comes back, or the core gives up on a reader too far behind its feed: a snapshot of what it holds now.
   *  `missed`: what the thread did meanwhile, of which the reader heard nothing. */
  resync(id, missed) {
    const t = thread(id);
    const { sub } = t;
    t.sub = null;
    missed?.(core);
    t.sub = sub;
    resume(t);
  },
  /** The text streamed so far is a finished segment (a call or another text begins after it; observer.rs `settle_text`):
   *  final before the message that holds it is stored. A positioned subscription is told that the feed moved, and no row
   *  (release.rs, `Change::Settled`); its snapshot lists none either (view.rs `in_progress_items`). */
  settleText(id) {
    const t = thread(id);
    if (!t.live) return;
    const item = { type: 'agentMessage', id: t.live.id, text: t.live.text, meta: { status: 'completed' } };
    t.live = null;
    t.loose.push(item);
    tell(t, ['thread/transcript/changed', { lineage: 1, turnId: `turn${t.turn}` }]);
  },
  /** A started call's result is there before the message that makes the call is stored (actor.rs `early_result`). */
  early(id, callId, output = 'ok') {
    const t = thread(id);
    const card = t.loose.find((held) => held.run?.callId === callId);
    const item = {
      ...card,
      run: { ...card.run, result: output, rawResult: output, completedCount: 1 },
      meta: { ...card.meta, status: 'completed' },
    };
    t.loose = t.loose.map((held) => (held === card ? item : held));
    tell(t, ['item/started', { turnId: `turn${t.turn}`, item }]);
  },
  /** The model's message is stored whole: the texts and calls of `order` (text ids and call ids) as they stood, then each
   *  started call it does not hold is withdrawn (actor.rs `withdraw_live_tool_calls`). */
  step(id, order, input = () => ({})) {
    const t = thread(id);
    core.settleText(id);
    t.steps = (t.steps ?? 0) + 1;
    const record = `${id}-s${t.steps}`;
    const items = order.map((name) => {
      const held = t.loose.find((item) => item.id === name || item.run?.callId === name);
      const meta = { turnId: `turn${t.turn}` };
      if (held.type === 'agentMessage') return stored({ type: held.type, id: held.id, text: held.text, meta }, record);
      const done = held.run.result !== undefined;
      return stored(
        {
          type: 'toolCall',
          id: held.id,
          name: held.name,
          input: input(name),
          ...(done ? { output: held.run.result } : {}),
          run: { callId: name, count: 1, completedCount: done ? 1 : 0 },
          meta: done ? { ...meta, status: 'completed' } : meta,
        },
        record
      );
    });
    const withdrawn = t.loose.filter((held) => held.type === 'toolCall' && !items.some((item) => item.id === held.id));
    const texts = unshownTexts(t, items);
    t.loose = [];
    t.cut = [];
    store(t, { id: record, items, texts });
    tell(t, ['thread/transcript/changed', { lineage: 1, change: { op: 'insert', unit: unitOf(t.records.at(-1)) } }]);
    for (const item of withdrawn) {
      const gone = { ...item, meta: { status: 'interrupted', ext: { withdrawn: true } } };
      tell(t, ['item/completed', { turnId: `turn${t.turn}`, item: gone }]);
    }
  },
  /** The provider's response failed and is asked again: the texts it showed are stored as they stood, the cards above the
   *  last of them go, and those below it wait for the calls of the retry (actor.rs `hold_cut_cards`). */
  failedAttempt(id) {
    const t = thread(id);
    core.settleText(id);
    const last = t.loose.findLastIndex((held) => held.type === 'agentMessage');
    const above = t.loose.slice(0, last + 1).filter((held) => held.type === 'toolCall');
    for (const card of above) core.withdraw(id, card.id.slice('call:'.length));
    for (const said of t.loose.filter((held) => held.type === 'agentMessage')) {
      t.loose = t.loose.filter((held) => held !== said);
      const item = stored({ type: 'agentMessage', id: said.id, text: said.text }, said.id);
      store(t, { id: said.id, items: [item] });
      tell(t, ['thread/transcript/changed', { lineage: 1, change: { op: 'insert', unit: unitOf(t.records.at(-1)) } }]);
    }
    t.cut = t.loose.filter((held) => held.type === 'toolCall').map((card) => card.id);
  },
  /** The running turn takes the messages waiting behind it: one user row each, and the queue is empty. */
  steered(id) {
    const t = thread(id);
    const taken = t.queued ?? [];
    t.queued = [];
    const notes = [['thread/queue/changed', { queued: [] }]];
    for (const { id: record, text: said } of taken) {
      const item = {
        type: 'userMessage',
        id: record,
        content: [{ type: 'text', text: said }],
        meta: { source: 'steering' },
      };
      store(t, { id: record, items: [stored(item, record)] });
      notes.push([
        'thread/transcript/changed',
        { lineage: 1, change: { op: 'insert', unit: unitOf(t.records.at(-1)) } },
      ]);
    }
    tell(t, ...notes);
  },
  /** A background task's result starts a turn of its own: its message is hidden, its card is in the transcript. */
  wake(id) {
    const t = thread(id);
    const n = ++t.turn;
    t.runtime = { ...t.runtime, busy: true };
    tell(t, ['turn/started', { turnId: `turn${n}` }], ['thread/runtime/updated', { value: t.runtime }]);
    return n;
  },
  /** The turn ends: its end is stored with the reply's record and the session goes idle.
   *  `changes: true` carries the sealed `TurnEndChanges` derived from `core.changes(checkpointId, ...)` in core shape;
   *  an object passes explicit `TurnEndChanges` verbatim. `status`: how it ended (`cancelled`, `failed`). `idle`: what
   *  the session's runtime holds from then on. `at`: when it ended, which its record then names with its turn. */
  end(id, { changes, status = 'done', idle = {}, at } = {}) {
    const t = thread(id);
    const record = t.records.at(-1);
    // A message that makes calls is no answer.
    const calls = record.items.some((item) => item.type === 'toolCall');
    const reply = calls ? undefined : record.items.find((item) => item.type === 'agentMessage');
    const endId = `${id}-e${t.turn}`;
    const checkpointId = `${id}-u${t.turn}`;
    const resolvedChanges =
      changes === true
        ? turnEndChangesOf(changedFiles.get(checkpointId))
        : changes && typeof changes === 'object'
          ? changes
          : undefined;
    const item = stored(
      {
        type: 'turnEnd',
        id: endId,
        status,
        elapsedMs: 1200,
        ...(reply ? { finalAssistantId: reply.id } : {}),
        ...(resolvedChanges ? { changes: resolvedChanges } : {}),
        ...(at ? { meta: { at, turnId: `turn${t.turn}` } } : {}),
      },
      record.id
    );
    t.records[t.records.length - 1] = { ...record, items: [...record.items, item] };
    t.runtime = { ...t.runtime, ...idle, busy: false };
    tell(
      t,
      ['thread/transcript/changed', { lineage: 1, change: { op: 'replace', unit: unitOf(t.records.at(-1)) } }],
      ['turn/completed', { turnId: `turn${t.turn}` }],
      ['thread/runtime/updated', { value: t.runtime }]
    );
  },
  /** `count` background shell jobs run in the session: the island's Shell segment, once they have run for five seconds. */
  shells(id, count, { startedAt = Date.now() } = {}) {
    const jobs = Array.from({ length: count }, (_, at) => ({
      taskId: `${id}-shell${at}`,
      command: 'npm run dev',
      cwd: 'C:/repo',
      startedAt,
    }));
    tell(thread(id), ['thread/shellJobs/updated', { value: { count, elapsedLabel: '', jobs, finished: [] } }]);
  },
  /** The session's sub-agents: `running` tags at work (`steps` each: its turn count so far), `done` tags finished. */
  agents(id, running, { done = [], steps = 1, startedAt = Date.now() - 60_000 } = {}) {
    const row = (tag, status) => ({
      tag,
      agent: 'worker',
      status,
      stage: status === 'running' ? 'running' : 'done',
      task_id: `${id}-${tag}`,
      startedAt: new Date(startedAt).toISOString(),
      turnStartedAt: new Date(startedAt).toISOString(),
      turns: steps,
    });
    const agentWorkers = [...running.map((tag) => row(tag, 'running')), ...done.map((tag) => row(tag, 'completed'))];
    const agentJobs = agentWorkers.map(({ tag, status, task_id, startedAt: at }) => ({
      task_id,
      tag,
      status,
      startedAt: at,
    }));
    tell(thread(id), ['thread/agents/updated', { value: { agentWorkers, agentJobs } }]);
  },
  /** The session's changed files as the dock's changes section reads them: `count` files, each with a small patch. */
  sessionChanges(id, count) {
    const files = Array.from({ length: count }, (_, at) => ({
      path: `src/dir${at % 12}/file-${at}.ts`,
      status: 'M',
      additions: 3,
      deletions: 1,
    }));
    const patch = files
      .map(
        ({ path }) =>
          `diff --git a/${path} b/${path}\n--- a/${path}\n+++ b/${path}\n@@ -1,2 +1,4 @@\n line\n-old\n+new\n+more\n+again\n`
      )
      .join('');
    sessionChanges.set(id, { files, patch });
  },
  /** What the core publishes of the running turn beside its rows: its spinner, its reasoning (`thinking`). */
  runtime(id, patch) {
    const t = thread(id);
    t.runtime = { ...t.runtime, ...patch };
    tell(t, ['thread/runtime/updated', { value: t.runtime }]);
  },
  /** The messages waiting behind the running turn, in order: their texts, or what the composer sent (`rig.onSubmit`). */
  queue(id, waiting) {
    const t = thread(id);
    t.queued = waiting.map((entry, at) => {
      const sent = typeof entry === 'string' ? { id: `${id}-q${at}`, text: entry } : entry;
      return { ...sent, submittedAt: sent.at, displayText: sent.text, mode: 'prompt', priority: 'next' };
    });
    tell(t, ['thread/queue/changed', { queued: t.queued }]);
  },
  /** The session's step list: `done` of `total` steps completed, the next in progress. */
  todo(id, total, done) {
    const tasks = Array.from({ length: total }, (_, at) => ({
      content: `Step ${at + 1}`,
      status: at < done ? 'completed' : at === done ? 'in_progress' : 'pending',
    }));
    tell(thread(id), [
      'thread/todo/updated',
      { value: { phases: [{ name: 'Work', tasks }], completed: done, total, abandoned: 0 } },
    ]);
  },
  /** A question (`ask_user`) or an approval waits on the session. */
  ask(id, kind = 'question') {
    const t = thread(id);
    const callId = `${id}-ask${t.turn}`;
    const args = { questions: [{ question: 'Which one?', options: [{ label: 'Red' }, { label: 'Blue' }] }] };
    if (kind === 'question') core.tool(id, callId, { done: false, name: 'ask_user', input: args });
    const card =
      kind === 'question'
        ? { id: `req-${callId}`, kind: 'question', name: 'ask_user', toolCallId: callId, args }
        : { id: `req-${callId}`, name: 'shell', kind: 'command', remember: ['once'], args: { command: 'npm test' } };
    t.requests = [
      ...t.requests,
      {
        id: `req-${callId}`,
        method: kind === 'question' ? 'item/tool/requestUserInput' : 'item/commandExecution/requestApproval',
        params: { threadId: id, order: t.requests.length + 1, card },
      },
    ];
    publish(t);
  },
  /** The request is off the session. `result`: a question's end as its call's record will say it, shown on the call until
   *  that record lands (session-state.ts `HeldQuestion`). */
  answer(id, result) {
    const t = thread(id);
    const callId = t.requests.at(-1)?.params.card.toolCallId;
    t.requests = [];
    if (result !== undefined && t.sub) t.sub.fold = { ...t.sub.fold, heldQuestions: [{ callId, result }] };
    publish(t);
  },
  /** The conversation is cleared: none of its records is left. */
  clear(id) {
    const t = thread(id);
    t.records = [];
    t.loose = [];
    t.live = null;
    tell(t, ['thread/historyReset', { reason: 'clear', hasOlder: false }]);
  },
  /** A compaction a running turn makes: its divider is stored after the rows so far, and every record the subscription
   *  holds is read again, archived, and told on its own (units.rs `UnitJob::Held`). */
  compactedMidTurn(id) {
    const t = thread(id);
    for (const record of t.records)
      record.items = record.items.map((item) => ({
        ...item,
        meta: { ...item.meta, ext: { ...item.meta?.ext, archived: true } },
      }));
    const archived = [...t.records];
    const divider = `divider:${id}-k${++stamp}`;
    store(t, { id: divider, items: [stored({ type: 'contextCompaction', id: divider }, divider)] });
    tell(t, ['thread/transcript/changed', { lineage: 1, change: { op: 'insert', unit: unitOf(t.records.at(-1)) } }]);
    for (const record of archived) {
      if (!t.sub?.fold.held?.units.has(pos(record.id)) && !t.lag?.length) continue;
      tell(t, ['thread/transcript/changed', { lineage: 1, change: { op: 'replace', unit: unitOf(record) } }]);
    }
  },
  /** Record `record` of protocol `items` is stored (or, stored already, told again), and `told` with it: notifications of
   *  the same frame. For what the calls above do not draw: a room's speech, a hand-off, a task's report. */
  record(id, record, items, ...told) {
    const t = thread(id);
    const held = { id: record, items: items.map((item) => stored(item, record)) };
    const at = t.records.findIndex((candidate) => candidate.id === record);
    if (at < 0) store(t, held);
    else t.records[at] = { ...held, ordinal: t.records[at].ordinal };
    if (items.some((item) => item.id === t.live?.id)) t.live = null;
    t.loose = t.loose.filter((shown) => !items.some((item) => item.id === shown.id));
    const unit = unitOf(t.records.at(at));
    const change = { op: at < 0 ? 'insert' : 'replace', unit };
    tell(t, ['thread/transcript/changed', { lineage: 1, change }], ...told);
  },
  /** Notifications `[method, params]` of the thread, folded and published as one frame. */
  tell(id, ...told) {
    tell(thread(id), ...told);
  },
  /** A compaction is stored: its divider after the rows so far, which are read again, archived. */
  compacted(id) {
    const t = thread(id);
    t.records = t.records.map((held) => ({
      ...held,
      items: held.items.map((item) => ({
        ...item,
        meta: { ...item.meta, ext: { ...item.meta?.ext, archived: true } },
      })),
    }));
    const divider = `divider:${id}-k${++stamp}`;
    store(t, { id: divider, items: [stored({ type: 'contextCompaction', id: divider }, divider)] });
    tell(t, ['thread/transcript/changed', { lineage: 1, change: { op: 'insert', unit: unitOf(t.records.at(-1)) } }]);
    core.reread(id);
  },
};

// What the renderer writes to the desktop diagnostics file.
const diagnostics = [];
window.mixdogDesktop = {
  previewSession: async () => null,
  rendererDiagnostic: (entry) => diagnostics.push(entry),
  // A card's own answer: the core takes the request off the session and accepts it.
  resolveToolApprovalForSession: async (sessionId) => {
    core.answer(sessionId);
    return true;
  },
  subscribeSessionState(listener) {
    listeners.add(listener);
    return () => listeners.delete(listener);
  },
  async setVisibleSessions(ids) {
    currentVisible = new Set(ids);
    setVisible(ids);
    return true;
  },
  moveTranscriptWindow: async (id, to) => {
    moves.push({ id, ...to });
    if (cut) throw new Error('The core connection is not open.');
    return move(id, to);
  },
  prefetchSession: async (id) => {
    if (cut || thread(id).deleted) throw new Error('The session is no longer available.');
    publish(thread(id));
    return true;
  },
  resyncSessionState: (id) => publish(thread(id)),
  // A turn's changed files and the review bar: read, and empty, but for the turns `core.changes` gave files. A read of
  // a turn's changes waits while `core.holdReads` holds them.
  invokeCapability: async ({ capability, args, sessionId }) => {
    capabilityCalls.push(capability);
    if (capability !== 'getTurnChanges') {
      // The dock's reads (a turn's review, the session's changes): never answered while `core.holdReviews` holds them.
      if (reviewsHeld) await new Promise((answer) => heldReviews.push(answer));
      const listed = capability === 'getSessionReviewDiff' ? sessionChanges.get(sessionId) : undefined;
      if (listed) return { value: { ...NO_CHANGES().value, status: 'ready', ...listed } };
      return NO_CHANGES();
    }
    if (readsHeld) await new Promise((answer) => heldReads.push(answer));
    const checkpointId = args?.[0]?.checkpointId ?? '';
    const files = changedFiles.get(checkpointId);
    if (!files) return NO_CHANGES();
    const toolFiles = files.filter((entry) => !entry.outsideTools && !entry.outside);
    const appliedTools = toolFiles.filter((entry) => entry.state !== 'reverted');
    const canUndo = appliedTools.length > 0 && appliedTools.every((entry) => entry.revertable !== false);
    const canReapply = toolFiles.some((entry) => entry.state === 'reverted' && entry.revertable !== false);
    const reason =
      toolFiles.length === 0 && files.some((entry) => entry.outsideTools) ? OUTSIDE_FILE_TOOLS_REASON : undefined;
    return {
      value: {
        status: 'ready',
        checkpointId,
        revision: 1,
        root: 'C:/repo',
        files,
        canUndo,
        canReapply,
        ...(reason ? { reason } : {}),
      },
    };
  },
  perfLog() {},
};

const OUTSIDE_FILE_TOOLS_REASON = 'changed during this turn, outside file tools';
function normalizeHarnessChangeFile(entry) {
  if (typeof entry === 'string') {
    return { path: entry, status: 'M', additions: 3, deletions: 1, state: 'applied', revertable: true };
  }
  const outsideTools = entry.outsideTools === true;
  const outside = entry.outside === true;
  const revertable = outsideTools || outside ? false : entry.revertable !== false;
  const reason = entry.reason ?? (outsideTools ? OUTSIDE_FILE_TOOLS_REASON : undefined);
  return {
    path: entry.path,
    ...(entry.oldPath ? { oldPath: entry.oldPath } : {}),
    status: entry.status ?? 'M',
    additions: entry.additions ?? 3,
    deletions: entry.deletions ?? 1,
    ...(entry.binary ? { binary: true } : {}),
    ...(entry.ignored ? { ignored: true } : {}),
    ...(outside ? { outside: true } : {}),
    ...(outsideTools ? { outsideTools: true } : {}),
    state: entry.state ?? 'applied',
    revertable,
    ...(reason ? { reason } : {}),
  };
}
function turnEndChangesOf(files) {
  if (!files?.length) return undefined;
  return {
    root: 'C:/repo',
    files: files.map((entry) => ({
      path: entry.path,
      ...(entry.oldPath ? { oldPath: entry.oldPath } : {}),
      status: entry.status,
      additions: entry.additions,
      deletions: entry.deletions,
      ...(entry.binary ? { binary: true } : {}),
      ...(entry.ignored ? { ignored: true } : {}),
      ...(entry.outside ? { outside: true } : {}),
      ...(entry.outsideTools ? { outsideTools: true } : {}),
      state: entry.state,
      ...(entry.reason ? { reason: entry.reason } : {}),
    })),
  };
}

const changedFiles = new Map();
const sessionChanges = new Map();
const capabilityCalls = [];
let readsHeld = false;
const heldReads = [];
let reviewsHeld = false;
const heldReviews = [];
// Markdown longer than a commit parses is parsed off the page (markdown-worker-client.ts). The page has no worker
// file to load, so the parser's worker is this one: it answers each request with the parsed tree, and while
// `core.holdParses` holds them it answers none.
let parsesHeld = false;
const heldParses = [];
window.Worker = class extends EventTarget {
  postMessage({ id, text: source }) {
    const answer = () =>
      this.dispatchEvent(new MessageEvent('message', { data: { id, root: parseMarkdownToHast(source) } }));
    if (parsesHeld) heldParses.push(answer);
    else queueMicrotask(answer);
  }
  terminate() {}
};
Object.assign(core, {
  /** The turn of `checkpointId` (its prompt's record) changed `files`: its card lists them.
   *  Each entry may be a path string (revertable tool edit) or an object (e.g. `{ path, outsideTools: true }`). */
  changes(checkpointId, files) {
    changedFiles.set(checkpointId, files.map(normalizeHarnessChangeFile));
  },
  holdReads() {
    readsHeld = true;
  },
  answerReads() {
    readsHeld = false;
    for (const answer of heldReads.splice(0)) answer();
  },
  heldReads: () => heldReads.length,
  /** Every capability asked of the core, in order. */
  capabilityCalls: () => [...capabilityCalls],
  holdReviews() {
    reviewsHeld = true;
  },
  answerReviews() {
    reviewsHeld = false;
    for (const answer of heldReviews.splice(0)) answer();
  },
  heldReviews: () => heldReviews.length,
  /** The worker and the page's parser both fail from here on. */
  failParses: () => _failMarkdownParsersForTest(true),
  holdParses() {
    parsesHeld = true;
  },
  releaseParses() {
    parsesHeld = false;
    for (const send of heldParses.splice(0)) send();
  },
  heldParses: () => heldParses.length,
  /** Every row the core holds for the thread's subscription, whichever stretch it is in. */
  windowRows(id) {
    const held = thread(id).sub?.fold.held;
    let rows = 0;
    for (const unit of held?.units.values() ?? []) rows += unit.rows.length;
    return rows;
  },
});

const NO_CHANGES = () => ({
  value: {
    status: 'none',
    supported: true,
    authoritative: true,
    complete: true,
    snapshotKind: 'worktree',
    checkpointId: 'prompt',
    patch: '',
    files: [],
    agents: [],
  },
});

// ───────────────────────────── the workspace ─────────────────────────────

const noop = () => {};
const session = (id) => ({ kind: 'session', id });
const draft = (draftId = 'd1') => ({ kind: 'new', draftId });
let setLayout = noop;
let layoutNow = null;
let focusedNow = '';

/** `rig.dock()`: each pane draws its side dock, folded, with its session panel beside the conversation, as the app's
 *  renderPaneSideDockView does (app-shell-side-dock.tsx), and its conversation draws into that panel. */
let docked = false;
let dockOpen = false;
const DOCK_GROUPS = [['source-control']];
const DOCK_DESCRIPTORS = new Map([
  ['source-control', { id: 'source-control', label: 'Source Control', icon: () => null }],
]);
const FOLDED_DOCK = { open: false, view: 'source-control', surface: '', diff: null };
const OPEN_DOCK = { ...FOLDED_DOCK, open: true };
/** An open dock's view: a list longer than the dock, as a changed-files list is. */
const DOCK_FILES = Array.from({ length: 243 }, (_, at) => `src/feature/module-${at}/file-${at}.ts`);
const dockView = () => (
  <ul className="rig-dock-view">
    {DOCK_FILES.map((path) => (
      <li key={path}>{path}</li>
    ))}
  </ul>
);
const railOf = (selection) => ({
  sessionId: selection?.kind === 'session' ? selection.id : '',
  draftId: selection?.kind === 'new' ? selection.draftId || 'default' : '',
});

function sideDock(leaf, focused, presentedLeaf) {
  if (!docked) return null;
  const handingOver = Boolean(presentedLeaf && presentedLeaf !== leaf);
  const shown = railOf(paneActiveSelection(handingOver ? presentedLeaf : leaf));
  const incoming = handingOver ? railOf(paneActiveSelection(leaf)) : null;
  return (
    <PaneSideDock
      leafId={leaf.id}
      entry={dockOpen ? OPEN_DOCK : FOLDED_DOCK}
      groups={DOCK_GROUPS}
      descriptors={DOCK_DESCRIPTORS}
      focused={focused}
      sessionId={shown.sessionId}
      draftId={shown.draftId || undefined}
      handingOver={handingOver}
      incomingRail={incoming && (incoming.sessionId || incoming.draftId) ? { ...incoming, dockOpen: false } : undefined}
      sessionBound={Boolean(shown.sessionId)}
      onSelect={noop}
      onClose={noop}
      onCloseDiff={noop}
      onFocusPane={noop}
      openFileTab={noop}
      renderView={(_id, active) => (active ? dockView() : null)}
    />
  );
}

/** What a message sent from a pane's composer does (`rig.onSubmit`); accepted until a case says otherwise. */
let submitted = async () => true;
function conversationProps(selection, focused, visible, leafId) {
  const sessionId = selection.kind === 'session' ? selection.id : '';
  const draftKey = selection.kind === 'new' ? selection.draftId || 'default' : '';
  return {
    ...(docked ? { paneLeafId: leafId } : {}),
    focused,
    sessionId,
    hidden: false,
    surfaceVisible: visible,
    reconcileOnMount: true,
    invokeResult: async (action) => action(),
    errors: [],
    submit: (content, options) => submitted(content, options),
    applySnapshot: noop,
    transitioning: false,
    composerFocusRequest: 0,
    onNewTask: noop,
    onClearProject: noop,
    onResumeSession: noop,
    onOpenSessions: noop,
    onOpenProjects: noop,
    onOpenSettings: noop,
    projects: [],
    showProjectSelector: Boolean(draftKey),
    draftMode: Boolean(draftKey),
    draftId: draftKey,
    activeProjectPath: 'C:/fixture',
    activeProjectLabel: 'fixture',
    onSelectProject: noop,
    onOpenCommandSurface: noop,
  };
}

function Workspace() {
  const [state, set] = useState(() => {
    const leaf = createPaneLeaf(draft(), 'pane-1');
    return { layout: leaf, focused: leaf.id };
  });
  layoutNow = state.layout;
  focusedNow = state.focused;
  setLayout = (next) => flushSync(() => set((current) => (typeof next === 'function' ? next(current) : next)));
  const leaves = paneLeaves(state.layout);
  const workspace = {
    layout: state.layout,
    restoredFromStorage: true,
    leaves,
    focusedLeaf: leaves.find((leaf) => leaf.id === state.focused) ?? leaves[0],
    focusedLeafId: state.focused,
    focusLeaf: (id) => set((current) => ({ ...current, focused: id })),
    activateTab: (leafId, key) =>
      set((current) => ({ ...current, layout: activateTabInPaneLeaf(current.layout, leafId, key) })),
    setRatio: noop,
  };
  return (
    <PaneWorkspace
      workspace={new Proxy(workspace, { get: (target, key) => (key in target ? target[key] : noop) })}
      dockSessionIds={agentSessionIds}
      renderActive={() => null}
      renderStrip={(leaf) => (
        <div className="rig-strip" data-leaf={leaf.id}>
          {leaf.tabs.map((tab) => navigationKey(tab)).join(' | ')}
        </div>
      )}
      renderConversation={(selection, focused, _focusPane, leafId, _warm, visible) => (
        <PaneConversation {...conversationProps(selection, focused, visible, leafId)} />
      )}
      renderSideDock={sideDock}
      onFocusSelection={noop}
    />
  );
}

const ws = {
  session,
  draft,
  leaves: () =>
    paneLeaves(layoutNow).map((leaf) => ({ id: leaf.id, active: leaf.activeKey, tabs: leaf.tabs.map(navigationKey) })),
  /** A tab click, or a session-list click on a session that has a tab: the tab is opened if absent and activated. */
  open(selection, leafId = focusedNow) {
    setLayout((current) => ({ ...current, layout: openTabInPaneLeaf(current.layout, leafId, selection) }));
  },
  activate(selection, leafId = focusedNow) {
    setLayout((current) => ({
      ...current,
      layout: activateTabInPaneLeaf(current.layout, leafId, navigationKey(selection)),
    }));
  },
  /** A session-list click that takes the active tab's place (the tab shows another session from now on). */
  replace(selection, leafId = focusedNow) {
    setLayout((current) => ({
      ...current,
      layout: openTabInPaneLeaf(current.layout, leafId, selection, findPaneLeaf(current.layout, leafId).activeKey),
    }));
  },
  /** The tab is closed (its close button, or the session's deletion in the list). */
  close(selection, leafId = focusedNow) {
    setLayout((current) => ({
      ...current,
      layout: closeTabInPaneLeaf(current.layout, leafId, navigationKey(selection)) ?? current.layout,
    }));
  },
  split(selection, leafId = focusedNow, id = 'pane-2') {
    setLayout((current) => ({
      focused: current.focused,
      layout: splitPaneLeaf(current.layout, leafId, 'row', createPaneLeaf(selection, id)),
    }));
  },
  focus(leafId) {
    setLayout((current) => ({ ...current, focused: leafId }));
  },
  activeOf: (leafId) => findPaneLeaf(layoutNow, leafId)?.activeKey,
};

// ───────────────────────────── what the user sees ─────────────────────────────

const round = (value) => Math.round(value * 10) / 10;
let watched = null;

/** One pane as painted now: the conversation surface its pane presents (not one kept mounted unseen, nor one being
 *  prepared behind it; a tree without the handover has neither attribute on the one it shows). */
const SLOT = 'pane-conversation-slot-';
/** The working band, not the line of a turn's folded work, which is drawn as one. */
const WORKING_BAND = '[data-tag="Thinking"] .live-activity-slot[data-busy="true"]';
const paneIdOf = (cell) => cell.querySelector('.pane-conversation-slot')?.id.slice(SLOT.length) ?? '';
const hostsOf = (leafId) => [...document.querySelectorAll(`#${SLOT}${leafId} > .persistent-pane-surface`)];
const paintedOpacity = (element) => {
  let opacity = 1;
  for (let at = element; at; at = at.parentElement) opacity *= Number(getComputedStyle(at).opacity);
  return opacity;
};

/** A conversation still prepared past the spinner's delay is put up over the one the pane shows (pane-layout.css). */
const surfaceOf = (leafId) => {
  const hosts = hostsOf(leafId);
  return (
    hosts.find((host) => host.hasAttribute('data-preparing') && paintedOpacity(host) > 0) ??
    hosts.find((host) => !host.hasAttribute('data-retained') && !host.hasAttribute('data-preparing'))
  );
};

function composerUsable(surface) {
  const form = surface.querySelector('form.composer');
  if (!form || form.closest('[inert]') || paintedOpacity(form) === 0) return false;
  const box = form.getBoundingClientRect();
  const hit = document.elementFromPoint(box.left + box.width / 2, box.top + box.height / 2);
  return Boolean(hit && form.contains(hit));
}

function indicatorOpacity(surface) {
  const mark = surface.querySelector('.pane-surface-cover > .desktop-loading-surface');
  return mark ? round(paintedOpacity(mark)) : null;
}

function paneView(cell) {
  const pane = paneIdOf(cell);
  return { ...surfaceView(pane, surfaceOf(pane), cell), drawn: drawnOf(pane) };
}

/** Every conversation host of the pane the compositor draws, whichever the pane presents: one not skipped (a retained
 *  host's content-visibility) and not transparent (a preparing host's opacity), by the session its transcript names ('' for
 *  one that names none yet). More than one is two conversations painting into the pane at once: under a skin every plate
 *  over them is a translucent veil, so each shows through the other. */
function drawnOf(leafId) {
  return hostsOf(leafId)
    .filter((host) =>
      host.querySelector('.conversation')?.checkVisibility({ opacityProperty: true, visibilityProperty: true })
    )
    .map((host) => host.querySelector('.transcript')?.dataset.sessionKey ?? '');
}

/** Where `row` is drawn: what it shows may glide within it. */
function drawnBox(row) {
  const { x, y, width, height } = row.getBoundingClientRect();
  const content = row.firstElementChild;
  const within = content ? new DOMMatrix(getComputedStyle(content).transform).m42 : 0;
  return new DOMRect(x, y + within, width, height);
}

/** A conversation surface as painted now: a pane's (`cell`: its cell), or the side dock's agent session panel's. */
export function surfaceView(pane, surface, cell) {
  const view = surface?.querySelector('.transcript');
  if (!view) return { pane, session: null };
  const box = view.getBoundingClientRect();
  const thread = view.querySelector('.thread');
  const threadBox = thread?.getBoundingClientRect();
  const hidden = getComputedStyle(view).visibility !== 'visible';
  const cover = Boolean(surface.querySelector('.pane-surface-cover'));
  const rows = [...view.querySelectorAll('.transcript-virtual-row')]
    .map((row) => ({
      row,
      index: Number(row.dataset.index),
      key: row.dataset.timelineKey,
      box: drawnBox(row),
    }))
    .sort((a, b) => a.index - b.index);
  const visible = rows.filter(
    ({ box: row }) => row.bottom > box.top + 0.5 && row.top < box.bottom - 0.5 && row.height > 0
  );
  const composer = surface.querySelector('form.composer')?.getBoundingClientRect();
  const dock = surface.querySelector('.composer-region')?.getBoundingClientRect();
  const rail = cell.querySelector('.session-rail')?.getBoundingClientRect();
  return {
    pane,
    session: view.dataset.sessionKey,
    following: view.dataset.following === 'true',
    cover,
    hidden,
    /** The pane says the session cannot be read. */
    unavailable: Boolean(surface.querySelector('.session-unavailable')),
    /** The rows a reader can see: null while the transcript is covered or held hidden, or shows no row of a session. */
    shown:
      cover || hidden || (visible.length === 0 && view.dataset.sessionKey !== 'new-task')
        ? null
        : visible.map(({ key, box: row }) => `${key}@${Math.round(row.top - box.top)}`),
    /** Each row in view's top from the view's top, to the tenth of a px, by key. */
    offsets: Object.fromEntries(visible.map(({ key, box: row }) => [key, round(row.top - box.top)])),
    blank: visible.length === 0,
    /** The session the pane is switching to, while it still shows another. */
    preparing:
      hostsOf(pane)
        .find((host) => host.hasAttribute('data-preparing'))
        ?.querySelector('.transcript')?.dataset.sessionKey ?? null,
    mounted: rows.map(({ index, key }) => `${index}:${key}`),
    /** The mounted rows a body of which still waits for its parse, by key. */
    pending: rows
      .filter(({ row }) => row.querySelector('[data-transcript-pending]:not([data-transcript-pending="read"])'))
      .map(({ key }) => key),
    /** How far from the view the farthest mounted row in the flow reaches, in px. */
    reach: Math.max(
      0,
      ...rows
        .filter(({ row }) => row.dataset.pinnedOutside !== 'true')
        .map(({ box: row }) => Math.max(box.top - row.bottom, row.top - box.bottom))
    ),
    first: visible[0] ? { key: visible[0].key, offset: round(visible[0].box.top - box.top) } : null,
    last: visible.at(-1) ? { key: visible.at(-1).key, bottom: round(visible.at(-1).box.bottom - box.top) } : null,
    /** The last row's content box across the page (its column's place and width). */
    lastBox: (() => {
      const body = visible.at(-1)?.row.querySelector('.message, .turn-status, .tool-activity, .transcript-row');
      const area = (body ?? visible.at(-1)?.row)?.getBoundingClientRect();
      return area ? { left: round(area.left), width: round(area.width) } : null;
    })(),
    gap: round(view.scrollHeight - view.clientHeight - view.scrollTop),
    top: round(view.scrollTop),
    height: round(view.scrollHeight),
    column: threadBox ? { left: round(threadBox.left), width: round(threadBox.width) } : null,
    viewport: { left: round(box.left), width: round(box.width), top: round(box.top), height: round(box.height) },
    composer: composer ? { left: round(composer.left), width: round(composer.width), top: round(composer.top) } : null,
    /** The top of the dock (composer, island and all) from the view's top, in px. */
    dock: dock ? round(dock.top - box.top) : null,
    /** The composer is painted and takes the pointer: no inert host, and its middle hits it. */
    composerUsable: composerUsable(surface),
    /** The conversation is covered whole, composer too, while its session's lane is read. */
    laneCover: Boolean(surface.querySelector('.pane-surface-cover[data-lane-pending]')),
    /** How opaque the cover's loading indicator paints, or null with no cover. */
    indicator: indicatorOpacity(surface),
    island: Boolean(surface.querySelector('.composer-island-slot')),
    rail: rail ? { left: round(rail.left), width: round(rail.width) } : null,
    busy: view.getAttribute('aria-busy') === 'true',
    question: Boolean(surface.querySelector('.question-option')),
    approval: Boolean(surface.querySelector('.approval-card, .approval-prompt')),
    liveBand: Boolean(view.querySelector(WORKING_BAND)),
    ...(watchingCalls ? callsOf(view, box) : {}),
    ...(watched ? { watched: rows.find(({ key }) => key === watched)?.row.textContent ?? null } : {}),
  };
}

/** `rig.watchCalls()`: every view also reads the tool call rows of the transcript (`calls`: how many, `callText`: their
 *  text in order) and where the working band stands from the view's top (`band`, to the tenth of a px). */
let watchingCalls = false;
function callsOf(view, box) {
  const calls = [...view.querySelectorAll('.tool-activity-item')];
  const band = view.querySelector(WORKING_BAND)?.getBoundingClientRect();
  return {
    calls: calls.length,
    callText: calls.map((call) => call.querySelector('.tool-header, header, button')?.textContent ?? call.textContent),
    band: band ? round(band.top - box.top) : null,
  };
}

/** The side dock's agent session panel (`rig.agentPanel`), mounted beside the panes; null while none is. */
let agentHost = null;
let agentRoot = null;
/** The sessions the side dock shows: the workspace names them visible with its panes' (`dockSessionIds`). */
let agentSessionIds = [];
const agentView = () => {
  const body = agentHost?.querySelector('.agent-session-panel-body');
  return body ? [surfaceView('agent', body, agentHost)] : [];
};

const view = () => [...[...document.querySelectorAll('.pane-cell')].map(paneView), ...agentView()];

/** The side dock shows session `id`'s conversation in its agent session panel, as a click on an agent row does
 *  (app-root/use-app-workbench-views.tsx); closed with none. */
function agentPanel(id) {
  if (!agentHost) {
    agentHost = document.createElement('div');
    agentHost.className = 'rig-agent-dock';
    agentHost.style.cssText =
      'position:fixed;right:0;top:0;bottom:0;width:520px;display:flex;flex-direction:column;z-index:10';
    document.body.append(agentHost);
    agentRoot = createRoot(agentHost);
  }
  agentSessionIds = id ? [id] : [];
  setLayout((current) => ({ ...current }));
  flushSync(() =>
    agentRoot.render(
      id ? (
        <AgentSessionPanel
          key={id}
          target={{ sessionId: id, title: id }}
          active
          renderConversation={(sessionId, _title, held) => (
            <PaneConversation {...conversationProps(session(sessionId), false, true, 'pane-1')} heldSnapshot={held} />
          )}
          onOpenAsTab={noop}
          onClose={noop}
        />
      ) : null
    )
  );
}

const nextFrame = () => new Promise((resolve) => requestAnimationFrame(() => setTimeout(resolve, 0)));

/** What the panes still owe, by their own signals: a handover not made, an entry not revealed, a reader's gesture the
 *  list holds its corrections for, sizes it has yet to relearn, a row height still easing (its last steps move a line by
 *  less than the view rounds to), a request the core stand-in has yet to answer. '' when they owe nothing. */
function owed() {
  if (document.querySelector('.persistent-pane-surface[data-preparing]')) return 'a pane is switching';
  for (const cell of document.querySelectorAll('.pane-cell')) {
    const surface = surfaceOf(paneIdOf(cell));
    if (!surface) return 'a pane presents nothing';
    if (surface.querySelector('.conversation[data-transcript-entering]')) return 'an entry is not revealed';
    if (surface.querySelector('.transcript[data-transcript-relearn]')) return 'row sizes are being relearned';
    if (surface.querySelector('[data-disclosure-animating="true"]')) return 'a row height is easing';
  }
  if (delivery === 'now' && pending.length > 0) return 'the core has not answered';
  return '';
}

// The product times a reader's gesture by `Date.now()` (use-transcript-follow.ts: the list holds its corrections while
// one is open). The rig is the reader: it says when its gesture is over by moving that clock past every such window,
// and never waits one out.
const wallClock = Date.now.bind(Date);
// The page's origin is not a secure context, where the app's is: ids a read's trace takes (session-read-diagnostics.ts).
if (typeof crypto.randomUUID !== 'function') {
  let uuids = 0;
  crypto.randomUUID = () => {
    uuids += 1;
    return `00000000-0000-4000-8000-${String(uuids).padStart(12, '0')}`;
  };
}
let clockAhead = 0;
Date.now = () => wallClock() + clockAhead;
// The page's other clock, moved with it by `advance`: nothing the panes present may depend on either.
const frameClock = performance.now.bind(performance);
let frameClockAhead = 0;
performance.now = () => frameClock() + frameClockAhead;
function advance(ms) {
  clockAhead += ms;
  frameClockAhead += ms;
}
let gesturing = false;
const GESTURE_OVER_MS = 60_000;

/** Resolves once the panes owe nothing and two frames in a row paint the same, the rig's own gesture over and what the
 *  list held for it landed. Never by a count of frames: a pane that does not come to rest fails the case, naming what
 *  it still owes. */
async function settle() {
  const started = frameClock();
  let before = '';
  for (;;) {
    await nextFrame();
    const waiting = owed();
    const now = waiting ? '' : JSON.stringify(view());
    if (!waiting && now === before) {
      if (!gesturing) return;
      gesturing = false;
      clockAhead += GESTURE_OVER_MS;
      before = '';
      continue;
    }
    before = now;
    if (frameClock() - started > 10_000)
      throw new Error(`the panes did not come to rest: ${waiting || 'the view keeps changing'}`);
  }
}

/** What each of `count` frames paints: sampled after its layout (by a ResizeObserver made in the frame, so after every
 *  observer of the panes, also one a pane made during the frames), with `act` run inside frame 1's animation callback and
 *  `then[k]` inside frame k's. */
function frames(count, act, then = {}) {
  return new Promise((done) => {
    const out = [];
    const probe = document.createElement('div');
    probe.style.cssText = 'position:fixed;left:-20px;top:0;width:1px;height:1px';
    document.body.append(probe);
    let frame = 0;
    let observer = null;
    const tick = () => {
      frame += 1;
      if (frame === 1) act();
      then[frame]?.();
      observer?.disconnect();
      observer = new ResizeObserver(() => {
        // `time`: the page's own clock when the frame was sampled, in ms.
        out.push(view().map((pane) => ({ ...pane, time: round(frameClock()) })));
      });
      observer.observe(probe);
      if (frame < count) requestAnimationFrame(tick);
      else
        requestAnimationFrame(() => {
          observer.disconnect();
          probe.remove();
          done(out);
        });
    };
    requestAnimationFrame(tick);
  });
}

/** One wheel notch and the scroll it makes. Chrome delivers a notch's scroll event in the frame of the notch; a
 *  scrollTop write's own event waits for the next frame, behind whatever tasks are queued, and the product takes a
 *  notch's scroll as the reader's only within a window of wall time (transcript-follow-rules.ts `wheelUpRecent`). */
function notch(leafId, deltaY) {
  gesturing = true;
  const log = surfaceOf(leafId).querySelector('.transcript');
  log.dispatchEvent(new WheelEvent('wheel', { deltaY, bubbles: true, cancelable: true }));
  log.scrollTop += deltaY;
  log.dispatchEvent(new Event('scroll'));
}

/** Scrolls the pane's transcript as a reader's wheel does. */
async function wheel(leafId, deltaY) {
  notch(leafId, deltaY);
  await settle();
}

/** Moves the pane's transcript in one step, as Home or a dragged scrollbar does. */
function jump(leafId, top) {
  gesturing = true;
  surfaceOf(leafId).querySelector('.transcript').scrollTop = top;
}

/** One wheel notch, with no wait after it. */
function nudge(leafId, deltaY) {
  notch(leafId, deltaY);
}

/** `rig.watchParked()`: from now on each frame that shows a transcript notes the parked blocks in its view (`blank`, by
 *  frame), read back with `rig.parkedSeen()`. */
let parkedSeen = null;
function watchParked() {
  parkedSeen = { shown: 0, blank: [] };
  const look = () => {
    for (const view of document.querySelectorAll('.conversation-persistent-surface .transcript')) {
      if (view.closest('[data-retained], [data-preparing]') || view.style.visibility === 'hidden') continue;
      const box = view.getBoundingClientRect();
      parkedSeen.shown += 1;
      const count = [...view.querySelectorAll('[data-md-parked]')].filter((block) => {
        const at = block.getBoundingClientRect();
        return at.bottom > box.top && at.top < box.bottom;
      }).length;
      if (count > 0) parkedSeen.blank.push(`frame ${parkedSeen.shown}: ${count}`);
    }
    requestAnimationFrame(look);
  };
  requestAnimationFrame(look);
}

/** Opens the session at a stored record, as choosing a search hit does (SessionSearchDialog.tsx `openRow`). */
function openAt(id, record, leafId = focusedNow) {
  requestTranscriptJump(id, pos(record));
  ws.open(session(id), leafId);
}

/** What the renderer holds, by layer: rows of followed sessions (the core's windows, as their lanes show them), rows
 *  of sessions no pane shows, rows mounted in the document, row sizes remembered, readers' places. */
function memory() {
  const followed = [...threads.values()].filter((t) => t.sub).map((t) => t.id);
  const stats = defaultSessionLaneStore.stats();
  return {
    followed,
    windowRows: Object.fromEntries(followed.map((id) => [id, laneRows(id)])),
    hiddenRows: defaultSessionLaneStore.hiddenRows(),
    lanes: stats.entries,
    hiddenBytes: stats.estimatedBytes,
    mountedRows: document.querySelectorAll('.transcript-virtual-row').length,
    conversations: document.querySelectorAll('.persistent-pane-surface .conversation').length,
    measuredRows: transcriptVirtualCacheStats(),
    places: readerPlaceCount(),
    heap: performance.memory?.usedJSHeapSize ?? 0,
  };
}

/** The rows the lane shows of a session: its tail's stretch and the one apart from it. */
function laneRows(id) {
  const lane = defaultSessionLaneStore.get(id);
  return (lane?.items?.length ?? 0) + (lane?.transcriptViewItems?.length ?? 0);
}

const rowText = (leafId, key) =>
  [...surfaceOf(leafId).querySelectorAll('.transcript-virtual-row')].find((row) => row.dataset.timelineKey === key)
    ?.textContent ?? null;

installChatTextSize();
// The sessions whose publications the phone's feed holds after the page was away (`rig.catchUp`).
let catchingUp = new Set();
setRemoteCatchUpSource((id) => catchingUp.has(id));
let panelHost = null;
createRoot(document.getElementById('root')).render(<Workspace />);
window.rig = {
  advance,
  onSubmit(send) {
    submitted = send;
  },
  /** The phone app's viewport variables, written as its boot writes them. */
  phoneViewport: installShellViewport,
  /** The renderer's idle reclaim: every parsed reply and cached read it may drop is dropped. */
  reclaim: _runIdleReclaimForTest,
  /** No reply of a turn's changes is held: each card reads again. */
  forgetChanges: resetTurnChangesCache,
  /** A history mutation of session `id` landed (an Undo): its session changes are read again. */
  mutated: bumpTurnChangesEpoch,
  core,
  ws,
  view,
  frames,
  settle,
  owed,
  wheel,
  nudge,
  jump,
  watchParked,
  parkedSeen: () => parkedSeen,
  openAt,
  agentPanel,
  memory,
  setTextSize: setChatTextSize,
  laneRows,
  rowText,
  /** Every record the renderer wrote to the desktop diagnostics file, in order. */
  diagnostics: () => [...diagnostics],
  /** Loads the Markdown body and the page's parser, as the app does once it starts
   *  (app-root/use-transcript-renderer-preload.ts). */
  loadParser: preloadMarkdownBody,
  /** Whether the reply of record `record` in `id` is parsed and kept (markdown-worker-client.ts): while `holdParses`
   *  holds the worker's answers, a reply parsed on the page. */
  replyParsed(id, record) {
    const reply = thread(id)
      .records.find((candidate) => candidate.id === record)
      ?.items.find((item) => item.type === 'agentMessage');
    return Boolean(reply && readCachedStreamingMarkdownAst(reply.text));
  },
  /** The row sizes the renderer learned of session `id` are let go: shown again, its rows stand at their estimates. */
  forgetSizes: forgetTranscriptVirtualSnapshot,
  /** The size remembered of each row of session `id`, by key, since its list last left the page. */
  rememberedSizes: (id) =>
    Object.fromEntries((readTranscriptVirtualSnapshot(id)?.measurements ?? []).map(({ key, size }) => [key, size])),
  /** Every view reads the text of the row `key` from now on (`watched`). */
  watch(key) {
    watched = key;
  },
  watchCalls() {
    watchingCalls = true;
  },
  store: defaultSessionLaneStore,
  /** The phone's feed holds the publications of sessions `ids` after the page was away, or (none) releases them, as its
   *  wake confirmation does (remote-session-states.ts `pending`). */
  catchUp(ids = []) {
    catchingUp = new Set(ids);
    remoteCatchUpChanged();
  },
  /** Every pane draws its side dock, folded, and its session panel beside the conversation (`sideDock`). */
  dock() {
    docked = true;
    setLayout((current) => ({ ...current }));
  },
  /** The session panel shown or hidden by the pane header's toggle (side-panel-preferences.ts). */
  panelShown: setSessionPanelShown,
  /** A skin on (`tint`, its plate tone) or off, as desktop-skin.ts marks the document: every plate over the panes, the
   *  conversation's covers included, turns a translucent veil (33-skin.css). */
  skin(tint) {
    const root = document.documentElement;
    if (tint) {
      root.setAttribute('data-mixdog-skin', 'rig');
      root.style.setProperty('--mx-skin-tint', tint);
    } else {
      root.removeAttribute('data-mixdog-skin');
      root.style.removeProperty('--mx-skin-tint');
    }
  },
  /** Each session's rows painted one flat colour (`colours`: by session id), so a screenshot tells whose rows it shows. */
  paintRows(colours) {
    let sheet = document.getElementById('rig-row-colours');
    if (!sheet) {
      sheet = document.createElement('style');
      sheet.id = 'rig-row-colours';
      document.head.append(sheet);
    }
    sheet.textContent = Object.entries(colours)
      .map(
        ([id, colour]) =>
          `.transcript[data-session-key="${id}"] .transcript-virtual-row { background: ${colour} !important; }`
      )
      .join('\n');
  },
  /** The page's clock as the browser's own (epoch ms): what a screencast frame's timestamp is read against. */
  wallNow: () => performance.timeOrigin + frameClock(),
  /** The box of the pane's conversation slot, and of the transcript it presents, in CSS px. */
  boxes(leafId = 'pane-1') {
    const box = (element) => {
      const rect = element?.getBoundingClientRect();
      return rect ? { left: rect.left, top: rect.top, width: rect.width, height: rect.height } : null;
    };
    return {
      slot: box(document.getElementById(`${SLOT}${leafId}`)),
      transcript: box(surfaceOf(leafId)?.querySelector('.transcript')),
    };
  },
  /** The side dock opened on its view (`open`), or folded. */
  openDock(open) {
    dockOpen = open;
    setLayout((current) => ({ ...current }));
  },
  /** The pane's session panel shown for session `id`, taking its conversation's island; closed without one. */
  panel(id) {
    if (id && !panelHost) {
      panelHost = document.createElement('div');
      document.body.append(panelHost);
    }
    publishSessionRailSlot('', id ? { element: panelHost, sessionId: id, draftId: '' } : null);
  },
};
