// A session pane's transcript as the pane mounts it (rows, their renderer and the changed-files card), and the frames a
// user sees as the pane renders one state after another.
import assert from 'node:assert/strict';
import React, { act } from 'react';
import { installTestDom } from './test-dom.mjs';
import { TranscriptList } from '../TranscriptList.tsx';
import { TurnEndWorkContext } from '../transcript-status.tsx';
import { TurnLoopContext } from '../turn-loop.ts';
import { MarkdownProjectContext } from '../MarkdownLink.tsx';
import { TurnCardsDrawnContext, TurnChangesContext, TurnRowsContext } from '../TurnChangesCard.tsx';
import { createDrawnTurnChanges, resetTurnChangesCache } from '../turn-changes-model.ts';
import { wholeRows } from '../turn-fold.ts';
import { resetTurnPreviews, runningTurnKeyOf } from '../turn-preview-model.ts';
import { trailingTurnRuns, useConversationLinkSurfaces } from '../use-conversation-link-surfaces.ts';
import { useConversationRowRenderer } from '../use-conversation-row-renderer.ts';
import { releaseTranscriptRowLifecycle, useTranscriptRows } from '../use-conversation-rows.ts';

const h = React.createElement;

/** The pane of `view`: its rows, their renderer and the changed-files card. */
function Pane({
  view,
  items,
  busy = false,
  shellJobs,
  agentWorkers,
  agentJobs,
  turnLoop: openLoop = null,
  liveItem = null,
  activityAt = 0,
  steerItems = [],
  pendingItems = [],
  questionCard = null,
  failedTurnKeys = [],
  liveThought = null,
}) {
  const { transcriptRows, settledTurnKeys, turnPastEnd, trailingTurnRunning, trailingCheckpointShown } =
    useTranscriptRows({
      identity: 's1',
      sessionKey: 's1',
      settledItems: items,
      settledRowItems: items,
      failedTurnKeys,
      precomputedTurnKeys: null,
      pendingItems,
      steerItems,
      liveItem,
      liveThought,
      busy,
      commandBusy: false,
      commandActivityVisible: activityAt > 0,
      commandActivityStartedAt: activityAt,
      optimisticActivityStartedAt: 0,
      footerFollowsCards: true,
    });
  const links = useConversationLinkSurfaces(
    {},
    {
      turnChangesSessionId: 's1',
      turnChangesBusy: busy,
      turnChangesRunning: trailingTurnRunning,
      trailingCheckpointShown,
      runningTurnKey: trailingTurnRuns(busy, 0, turnPastEnd)
        ? runningTurnKeyOf(items, settledTurnKeys, settledTurnKeys.at(-1) ?? '')
        : '',
    }
  );
  const sessionWork = React.useMemo(
    () => ({ sessionId: '', of: () => ({ shellJobs, agentWorkers, agentJobs, turnLoop: openLoop }) }),
    [shellJobs, agentWorkers, agentJobs, openLoop]
  );
  const { renderTranscriptRow, turnLoop, turnEndWork } = useConversationRowRenderer({
    snapshot: { sessionId: 's1', busy, turnLoop: openLoop },
    sessionWork,
    disclosureScope: 's1',
    readOnly: false,
    transitioning: false,
    onOpenSettings() {},
    settledItems: items,
    settledTurnKeys,
    optimisticActivityStartedAt: 0,
    submit: async () => true,
    questionCard,
    agentMode: view.agentMode,
  });
  const drawnCards = React.useMemo(createDrawnTurnChanges, []);
  const viewport = React.useRef(null);
  const content = React.useRef(null);
  const scrollToEndRef = React.useRef(() => {});
  view.rows = transcriptRows;
  const rowsOf = () => wholeRows(view.rows);
  const keyed = (row, index, rows) => {
    const node = renderTranscriptRow(row, index, rows);
    return node == null ? node : h('div', { 'data-row-key': row.key }, node);
  };
  const drawn = view.list
    ? h(
        'div',
        { className: 'transcript', ref: viewport },
        h(TranscriptList, {
          sessionKey: 's1',
          rows: transcriptRows,
          viewport,
          content,
          shouldAnchorBottom: true,
          scrollToEndRef,
          renderRow: keyed,
          hasScrollGesture: () => false,
          onSelectionAutoScroll() {},
        })
      )
    : transcriptRows.map((row, index) =>
        h('div', { key: row.key, 'data-row-key': row.key }, renderTranscriptRow(row, index, transcriptRows))
      );
  return h(
    MarkdownProjectContext.Provider,
    { value: view.rootDir },
    h(
      TurnChangesContext.Provider,
      { value: links.turnChangesSurface },
      h(
        TurnRowsContext.Provider,
        { value: rowsOf },
        h(
          TurnCardsDrawnContext.Provider,
          { value: drawnCards },
          h(
            TurnLoopContext.Provider,
            { value: turnLoop },
            h(TurnEndWorkContext.Provider, { value: turnEndWork }, drawn)
          )
        )
      )
    )
  );
}

/** Mounts a pane over `props` (`items`, `busy`, `liveItem`, `liveThought`, `steerItems`, `pendingItems`, `activityAt`, `questionCard`).
 *  The record of a turn's changes answers `pending` until `view.sealed`. Every render is kept as a frame. `list`: the
 *  rows are the transcript list's (TranscriptList), as the session pane mounts them, not a plain stack. `agentMode`: the
 *  rows as an agent's chat draws them. */
export async function mountTranscriptPane(t, { list = false, agentMode = false } = {}) {
  resetTurnChangesCache();
  resetTurnPreviews();
  releaseTranscriptRowLifecycle('s1');
  t.after(() => releaseTranscriptRowLifecycle('s1'));
  const { dom, document, root } = installTestDom(t, {
    expose: ['Element', 'HTMLElement', 'Node', 'Event', 'MouseEvent', 'CustomEvent', 'MutationObserver'],
    rootId: 'root',
  });
  const defaultFiles = [
    { path: 'src/a.ts', status: 'M', additions: 2, deletions: 1, state: 'applied', revertable: true },
  ];
  const heldResolvers = [];
  const view = {
    list,
    agentMode,
    sealed: true,
    holdReads: false,
    failReads: null,
    files: defaultFiles,
    rootDir: 'C:/Project/app',
    reads: 0,
    read: [],
    rows: [],
    frames: [],
    document,
    dom,
  };
  // The reads a render started and the pane has not been answered yet.
  const reading = new Set();
  const answer = async (request) => {
    if (request.capability !== 'getTurnChanges') return { value: null };
    view.reads += 1;
    const checkpointId = request.args[0].checkpointId;
    view.read.push(checkpointId);
    if (view.holdReads) {
      await new Promise((resolve) => heldResolvers.push(resolve));
    }
    if (view.failReads) {
      const failure = typeof view.failReads === 'function' ? view.failReads(checkpointId) : view.failReads;
      if (failure) throw failure instanceof Error ? failure : new Error(String(failure));
    }
    const files = typeof view.files === 'function' ? view.files(checkpointId) : view.files;
    const toolFiles = files.filter((entry) => !entry.outsideTools && !entry.outside);
    const appliedTools = toolFiles.filter((entry) => entry.state !== 'reverted');
    const canUndo = view.sealed && appliedTools.length > 0 && appliedTools.every((entry) => entry.revertable !== false);
    const canReapply =
      view.sealed && toolFiles.some((entry) => entry.state === 'reverted' && entry.revertable !== false);
    const reason =
      view.sealed && toolFiles.length === 0 && files.some((entry) => entry.outsideTools)
        ? 'changed during this turn, outside file tools'
        : undefined;
    return {
      value: {
        status: view.sealed ? 'ready' : 'pending',
        checkpointId,
        revision: 1,
        root: view.rootDir,
        files: view.sealed ? files : [],
        canUndo,
        canReapply,
        ...(reason ? { reason } : {}),
      },
    };
  };
  dom.window.mixdogDesktop = {
    invokeCapability(request) {
      const read = answer(request);
      const tracked = read.then(
        () => undefined,
        () => undefined
      );
      reading.add(tracked);
      tracked.finally(() => reading.delete(tracked));
      return read;
    },
    visualizeCommand: async () => undefined,
  };
  /** Every read the pane started is answered, and what it drew from the answer is committed. */
  const settle = async () => {
    do await act(async () => void (await Promise.all(reading)));
    while (reading.size > 0);
  };
  view.settleReads = settle;
  view.releaseReads = async () => {
    const queued = heldResolvers.splice(0);
    for (const resolve of queued) resolve();
    await settle();
  };
  view.root = root;
  /** The pane element for `props`. */
  view.pane = (props) => h(Pane, { ...props, view });
  view.render = async (props) => {
    await act(async () => root.render(view.pane(props)));
    if (!view.holdReads) await settle();
    view.frames.push(view.frame());
  };
  view.renderSync = (props) => {
    act(() => {
      root.render(view.pane(props));
    });
  };
  /** What the user sees now: each row's tag, key and drawn text. */
  view.frame = () => {
    const nodes = new Map([...document.querySelectorAll('[data-row-key]')].map((node) => [node.dataset.rowKey, node]));
    return view.rows.map((row) => ({
      tag: row._tag,
      key: row.key,
      text: (nodes.get(row.key)?.textContent || '').replace(/\s+/g, ' ').trim(),
    }));
  };
  view.tags = () => view.rows.map((row) => row._tag);
  view.text = () => (document.getElementById('root')?.textContent || '').replace(/\s+/g, ' ').trim();
  view.card = () => document.querySelector('.turn-changes-card');
  view.cards = () => document.querySelectorAll('.turn-changes-card').length;
  view.visualizeCards = () => document.querySelectorAll('.transcript-visualize-turn').length;
  view.visualizeTiles = () => document.querySelectorAll('.transcript-visualize-tile').length;
  view.status = (selector = '.turn-status') => [...document.querySelectorAll(selector)].map((node) => node.className);
  return view;
}

/** The content rows: a message, a reply, a tool group, an error. The band and gaps come and go with the turn. */
const CONTENT = new Set(['UserMessage', 'AssistantPart', 'ToolActivity', 'Error']);

/** The frames a user saw in order hold every row once, keep the order of the rows two frames share, and never drop a
 *  content row (one that comes back later, or for good). `allowedGone`: keys a frame may lose for good. */
export function assertSteadyFrames(frames, { allowedGone = [] } = {}) {
  frames.forEach((frame, at) => {
    const keys = frame.map((row) => row.key);
    assert.equal(new Set(keys).size, keys.length, `frame ${at}: a row is drawn twice: ${keys.join(', ')}`);
  });
  for (let at = 1; at < frames.length; at += 1) {
    const before = frames[at - 1].map((row) => row.key);
    const now = frames[at].map((row) => row.key);
    const shared = now.filter((key) => before.includes(key));
    assert.deepEqual(
      shared,
      before.filter((key) => now.includes(key)),
      `frame ${at}: rows changed places: ${before.join(', ')} -> ${now.join(', ')}`
    );
    for (const row of frames[at - 1]) {
      if (now.includes(row.key) || allowedGone.includes(row.key)) continue;
      const back = frames.slice(at + 1).some((frame) => frame.some((later) => later.key === row.key));
      assert.ok(!back, `frame ${at}: row ${row.key} disappears and comes back`);
      assert.ok(!CONTENT.has(row.tag), `frame ${at}: ${row.tag} ${row.key} disappears`);
    }
  }
}
