import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';
import { PaneKeyContext } from './pane-key-context.ts';
import { SurfaceActiveContext } from './surface-activity.ts';
import {
  TRANSCRIPT_HISTORY_TOP_PX,
  transcriptHistoryLead,
  useTranscriptHistory,
  useTranscriptHistoryFill,
  useTranscriptWindow,
} from './use-transcript-history.ts';
import { registerTranscriptScrollGeometry } from './use-transcript-follow.ts';
import { historyPagePending, resetFullToolOutputs } from './tool-full-output.tsx';
import { openReaderPlace, voidReaderPlace } from './transcript-list-reader-place.ts';
import { resetTurnChangesCache } from './turn-changes-model.ts';
import { desktopSessionState, sessionReducer } from '../../../../packages/protocol-client/src/index.ts';
import { setHistoryPositions } from '../../../../packages/protocol-client/src/rows.ts';

/** A DOM whose desktop bridge records each `prefetchSession` request so a test
 *  can settle it by hand. */
function installHistoryDom() {
  const { restore } = installTestDom(null, { jsdom: { url: 'http://localhost/' } });
  const requests = [];
  window.mixdogDesktop = {
    prefetchSession(sessionId, limit) {
      const result = Promise.withResolvers();
      requests.push({ sessionId, limit, ...result });
      return result.promise;
    },
  };
  return { restore, requests };
}

async function restoreHistoryDom({ restore, requests }, root) {
  await act(async () => {
    for (const request of requests) request.resolve(false);
    root.unmount();
  });
  restore();
}

test('tail windows page older history from transcriptHasOlder, one page per published window', async () => {
  const env = installHistoryDom();
  const { requests } = env;
  const root = createRoot(document.getElementById('root'));
  const Reader = ({ count, hasOlder }) =>
    React.createElement('button', { type: 'button', onClick: useTranscriptHistory('a', count, hasOlder) }, 'Earlier');
  const render = (count, hasOlder) =>
    act(async () => {
      root.render(React.createElement(Reader, { count, hasOlder }));
    });
  const earlier = () => act(async () => document.querySelector('button').click());
  try {
    // A byte-budgeted first window (16 items) with older history.
    await render(16, true);
    await earlier();
    await earlier();
    assert.deepEqual(
      requests.map(({ limit }) => limit),
      [80],
      'one page past the current count, never while pending'
    );
    await act(async () => requests[0].resolve(true));
    await earlier();
    assert.equal(requests.length, 1, 'an ACK before the grown window arrives cannot skip ahead');
    // A live append can land while the page is in flight: count, not the
    // request, sizes the next page.
    await render(81, true);
    await earlier();
    assert.equal(requests[1].limit, 145);
    await act(async () => requests[1].resolve(true));
    // The host bounds a page by bytes: it can land with fewer than 64 rows,
    // and the next page still follows from what landed.
    await render(95, true);
    await earlier();
    assert.equal(requests[2].limit, 159, 'a byte-budgeted page does not stall paging');
    await act(async () => requests[2].resolve(true));
    await render(120, false);
    await earlier();
    assert.equal(requests.length, 3, 'the host said no older history exists');
    // A host that predates transcriptHasOlder keeps the count-based pages.
    await render(512, undefined);
    await earlier();
    assert.equal(requests[3].limit, 1024);
  } finally {
    await restoreHistoryDom(env, root);
  }
});

test('a window grown for rows held at an earlier request asks for those rows plus a page, not for the rows held now', async () => {
  const env = installHistoryDom();
  const { requests } = env;
  const root = createRoot(document.getElementById('root'));
  let grow;
  const Reader = ({ count }) => {
    grow = useTranscriptHistory('a', count, true);
    return React.createElement('button', { type: 'button', onClick: grow }, 'Earlier');
  };
  try {
    // The rows moved to 31 while a page asked at 32 was on its way: the window read again is the 32 plus a page.
    await act(async () => root.render(React.createElement(Reader, { count: 31 })));
    await act(async () => grow(32));
    assert.deepEqual(
      requests.map(({ limit }) => limit),
      [96]
    );
  } finally {
    await restoreHistoryDom(env, root);
  }
});

test('a window the host restarted from a shorter tail pages again, with no item ceiling', async () => {
  const env = installHistoryDom();
  const { requests } = env;
  const root = createRoot(document.getElementById('root'));
  const Reader = ({ count, hasOlder }) =>
    React.createElement('button', { type: 'button', onClick: useTranscriptHistory('a', count, hasOlder) }, 'Earlier');
  const render = (count, hasOlder) =>
    act(async () => {
      root.render(React.createElement(Reader, { count, hasOlder }));
    });
  const earlier = () => act(async () => document.querySelector('button').click());
  try {
    await render(20_000, true);
    await earlier();
    assert.equal(requests[0].limit, 20_064, 'deep history keeps paging');
    await act(async () => requests[0].resolve(true));
    // The page never landed: the host answered a whole window as a fresh tail.
    await render(512, true);
    await earlier();
    assert.equal(requests[1].limit, 576, 'the shorter tail pages again at once');
    // Restarted while a page was in flight: its ACK does not block the next.
    await render(300, true);
    await act(async () => requests[1].resolve(true));
    await earlier();
    assert.equal(requests[2].limit, 364);
  } finally {
    await restoreHistoryDom(env, root);
  }
});

async function withHeldReader(body) {
  const env = installHistoryDom();
  const { requests } = env;
  resetFullToolOutputs();
  const root = createRoot(document.getElementById('root'));
  const Reader = ({ sessionId, count, hasOlder }) =>
    React.createElement(
      'button',
      { type: 'button', onClick: useTranscriptHistory(sessionId, count, hasOlder) },
      'Earlier'
    );
  const render = (count, hasOlder = true, sessionId = 'a') =>
    act(async () => {
      root.render(React.createElement(Reader, { sessionId, count, hasOlder }));
    });
  const earlier = () => act(async () => document.querySelector('button').click());
  try {
    await body({ requests, render, earlier, root });
  } finally {
    await act(async () => {
      for (const request of requests) request.resolve(false);
    });
    env.restore();
  }
}

test('background output reads stay held after a page ACK until the page rows are applied', () =>
  withHeldReader(async ({ requests, render, earlier }) => {
    await render(8);
    await earlier();
    assert.equal(historyPagePending(), true, 'held while the page is asked for');
    await act(async () => requests[0].resolve(true));
    assert.equal(historyPagePending(), true, 'the ACK is not the page');
    await render(8);
    assert.equal(historyPagePending(), true, 'a frame without the page keeps the hold');
    await render(40);
    assert.equal(historyPagePending(), false, 'released once the page rows are applied');
  }));

test('a page that lands before its ACK releases the background output reads as it lands', () =>
  withHeldReader(async ({ requests, render, earlier }) => {
    await render(8);
    await earlier();
    await render(60);
    assert.equal(historyPagePending(), false);
    await act(async () => requests[0].resolve(true));
    assert.equal(historyPagePending(), false);
  }));

test('the host saying nothing older exists releases the background output reads', () =>
  withHeldReader(async ({ requests, render, earlier }) => {
    await render(8);
    await earlier();
    await act(async () => requests[0].resolve(true));
    await render(8, false);
    assert.equal(historyPagePending(), false);
  }));

test('a failed or refused page read releases the background output reads at once', () =>
  withHeldReader(async ({ requests, render, earlier }) => {
    await render(70);
    await earlier();
    await act(async () => requests[0].reject(new Error('connection lost')));
    assert.equal(historyPagePending(), false, 'a failure releases');
    await earlier();
    await act(async () => requests[1].resolve(false));
    assert.equal(historyPagePending(), false, 'a refusal releases');
  }));

test('a session switch or unmount cancels the wait for the page', () =>
  withHeldReader(async ({ requests, render, earlier, root }) => {
    await render(8);
    await earlier();
    await act(async () => requests[0].resolve(true));
    assert.equal(historyPagePending(), true);
    await render(8, true, 'b');
    assert.equal(historyPagePending(), false, 'a session switch releases');
    await earlier();
    assert.equal(historyPagePending(), true);
    await act(async () => root.unmount());
    assert.equal(historyPagePending(), false, 'unmounting releases');
  }));
test('a scroll asks for older history screens before the top, so a fling never runs out of rows first', () => {
  // #104: a phone fling crosses hundreds of px per frame; asked for only at
  // the old 320px band, it hit the top edge and died before the page landed.
  assert.equal(transcriptHistoryLead(711), 7_110);
  // An unmeasured or tiny pane still asks within the old band.
  assert.equal(transcriptHistoryLead(0), TRANSCRIPT_HISTORY_TOP_PX);
  assert.equal(transcriptHistoryLead(20), TRANSCRIPT_HISTORY_TOP_PX);
});

test('a first window that does not fill the pane loads older history without a scroll', async () => {
  const env = installHistoryDom();
  const { requests } = env;
  // The pane is 900 px tall; the transcript's height is whatever the test says.
  const geometry = { content: 400 };
  const root = createRoot(document.getElementById('root'));
  const Reader = ({ count, hasOlder, ready }) => {
    const viewport = React.useRef(null);
    const requestEarlier = useTranscriptHistory('a', count, hasOlder);
    useTranscriptHistoryFill(viewport, requestEarlier, count, ready);
    return React.createElement('div', {
      ref: (element) => {
        viewport.current = element;
        if (!element) return;
        // The mounted timeline answers for the pane's extent.
        registerTranscriptScrollGeometry(element, {
          viewportHeight: () => 900,
          contentHeight: () => geometry.content,
          scrollTop: () => 0,
        });
      },
    });
  };
  const render = (count, hasOlder, ready = true) =>
    act(async () => {
      root.render(React.createElement(Reader, { count, hasOlder, ready }));
    });
  try {
    // Not revealed yet: geometry is not settled, nothing is asked.
    await render(8, true, false);
    assert.equal(requests.length, 0);
    // Eight huge rows collapse to 400 px: nothing to scroll, so the pane
    // asks for the next page on its own.
    await render(8, true);
    assert.deepEqual(
      requests.map(({ limit }) => limit),
      [72]
    );
    await act(async () => requests[0].resolve(true));
    // The page landed and still does not fill the pane: one more.
    geometry.content = 800;
    await render(16, true);
    assert.equal(requests[1]?.limit, 80);
    await act(async () => requests[1].resolve(true));
    // It scrolls now, but holds less than the scroll lead (10 screens) above
    // the tail: a fling could cross it before the next page's round trip, so
    // the pane keeps asking before the reader can fling.
    geometry.content = 2_000;
    await render(24, true);
    assert.equal(requests[2]?.limit, 88);
    await act(async () => requests[2].resolve(true));
    // Past the lead: scrolling takes over.
    geometry.content = 900 + 9_001;
    await render(32, true);
    assert.equal(requests.length, 3);
    // A short session with nothing older never pages.
    geometry.content = 300;
    await render(40, false);
    assert.equal(requests.length, 3);
  } finally {
    await restoreHistoryDom(env, root);
  }
});

test('a scrollable first window extends toward the lead by at most four pages per entry', async () => {
  const env = installHistoryDom();
  const { requests } = env;
  const geometry = { content: 2_000 };
  const root = createRoot(document.getElementById('root'));
  const Reader = ({ count, ready }) => {
    const viewport = React.useRef(null);
    const requestEarlier = useTranscriptHistory('a', count, true);
    useTranscriptHistoryFill(viewport, requestEarlier, count, ready);
    return React.createElement('div', {
      ref: (element) => {
        viewport.current = element;
        if (!element) return;
        registerTranscriptScrollGeometry(element, {
          viewportHeight: () => 900,
          contentHeight: () => geometry.content,
          scrollTop: () => 0,
        });
      },
    });
  };
  const render = (count, ready = true) =>
    act(async () => {
      root.render(React.createElement(Reader, { count, ready }));
    });
  try {
    // Pages of tiny rows barely grow the transcript: the lead is never
    // reached, and an entry must not page the whole history in for it.
    for (const count of [8, 16, 24, 32]) {
      await render(count);
      await act(async () => requests.at(-1).resolve(true));
      geometry.content += 10;
    }
    assert.equal(requests.length, 4);
    await render(40);
    assert.equal(requests.length, 4, 'the fifth page waits for a scroll');
    // Re-entry (the transcript is revealed again) earns a fresh allowance.
    await render(40, false);
    await render(40);
    assert.equal(requests.length, 5);
  } finally {
    await restoreHistoryDom(env, root);
  }
});

test('cold history pages load on demand, survive delayed publications and stay session-scoped', async () => {
  const env = installHistoryDom();
  const { requests } = env;
  const root = createRoot(document.getElementById('root'));
  const Reader = ({ sessionId, count }) =>
    React.createElement('button', { type: 'button', onClick: useTranscriptHistory(sessionId, count) }, 'Earlier');
  const render = (sessionId, count) =>
    act(async () => {
      root.render(React.createElement(Reader, { sessionId, count }));
    });
  const earlier = () => act(async () => document.querySelector('button').click());
  try {
    await render('a', 0);
    await earlier();
    assert.equal(requests.length, 0);
    await render('a', 512);
    await earlier();
    await earlier();
    assert.deepEqual(
      requests.map(({ sessionId, limit }) => [sessionId, limit]),
      [['a', 1024]]
    );
    await act(async () => requests[0].resolve(true));
    await earlier();
    assert.equal(requests.length, 1, 'an ACK before publication cannot skip to another page');
    await render('a', 1024);
    await earlier();
    assert.equal(requests[1].limit, 1536, 'delayed history does not mark the session exhausted');
    await render('b', 512);
    await earlier();
    assert.deepEqual([requests[2].sessionId, requests[2].limit], ['b', 1024]);
    await render('a', 512);
    await act(async () => requests[1].resolve(true));
    await earlier();
    assert.equal(requests[3].limit, 1024, "a previous visit's ACK does not change this visit");
    await act(async () => requests[3].reject(new Error('connection lost')));
    await earlier();
    assert.equal(requests[4].limit, 1024, 'failed reads remain retryable');
    await act(async () => requests[4].resolve(true));
    await render('a', 900);
    await earlier();
    assert.equal(requests.length, 5, 'a short returned page is complete');
    await render('a', 2048);
    await earlier();
    assert.equal(requests[5].limit, 2560, 'history has no item ceiling: a full window pages on');
  } finally {
    await restoreHistoryDom(env, root);
  }
});

const rowsOf = (count) => Array.from({ length: count }, (_, index) => ({ id: `r${index}` }));

test('a read of older rows is out until the host answers it: also when its page never lands, and when it fails', async () => {
  const env = installHistoryDom();
  const { requests } = env;
  const root = createRoot(document.getElementById('root'));
  let shown;
  const Pane = ({ count }) => {
    shown = useTranscriptWindow('a', rowsOf(count), true, true);
    return null;
  };
  const render = (count) => act(async () => root.render(React.createElement(Pane, { count })));
  try {
    await render(16);
    assert.equal(shown.olderReading, false);
    await act(async () => shown.requestEarlier());
    assert.equal(requests.length, 1);
    assert.equal(shown.olderReading, true, 'asked, not answered');
    await act(async () => requests[0].resolve(true));
    assert.equal(shown.olderReading, false, 'the host took the read and no page landed');
    // A live row moved the window: the next read goes out, and fails.
    await render(17);
    await act(async () => shown.requestEarlier());
    assert.equal(requests.length, 2);
    assert.equal(shown.olderReading, true);
    await act(async () => requests[1].reject(new Error('connection lost')));
    assert.equal(shown.olderReading, false, 'a failed read is answered');
  } finally {
    await restoreHistoryDom(env, root);
  }
});

test("a positioned short tail's backfill is out from the render that owes it until the core answers it, served without a page or failed", async () => {
  const env = installHistoryDom();
  const moves = [];
  window.mixdogDesktop.moveTranscriptWindow = (_sessionId, move) => {
    const answer = Promise.withResolvers();
    moves.push({ kind: move.kind, ...answer });
    return answer.promise;
  };
  const root = createRoot(document.getElementById('root'));
  const seen = [];
  let shown;
  const Pane = ({ version }) => {
    shown = useTranscriptWindow('s', rowsOf(12), true, true, undefined, undefined, { views: [], version });
    seen.push(shown.olderReading);
    return null;
  };
  const render = (version) => act(async () => root.render(React.createElement(Pane, { version })));
  try {
    await render(1);
    assert.equal(seen[0], true, 'the first render, before its effect asks');
    assert.deepEqual(
      moves.map(({ kind }) => kind),
      ['read']
    );
    assert.equal(shown.olderReading, true);
    await act(async () => moves[0].resolve(true));
    assert.equal(shown.olderReading, false, 'served, and no page landed');
    await render(2);
    assert.equal(moves.length, 2, 'the window advanced: the backfill is asked again');
    assert.equal(shown.olderReading, true);
    await act(async () => moves[1].reject(new Error('connection lost')));
    assert.equal(shown.olderReading, true, 'a failed read is asked once more');
    await act(async () => moves[2].reject(new Error('connection lost')));
    assert.equal(shown.olderReading, false, 'a read that failed twice is answered');
  } finally {
    await act(async () => {
      for (const move of moves) move.resolve(false);
    });
    await restoreHistoryDom(env, root);
  }
});

test('after /clear in a positioned session with older history, the renderer read path sends zero requests across window versions', async () => {
  for (const agentMode of [false, true]) {
    const env = installHistoryDom();
    const moves = [];
    window.mixdogDesktop.moveTranscriptWindow = (_sessionId, move) => {
      moves.push(move);
      return Promise.resolve(true);
    };
    let fold = sessionReducer.initial({
      thread: { id: 's-clear' },
      state: {},
      items: [],
      hasOlder: true,
      window: {
        windowVersion: 1,
        lineage: 1,
        ranges: [{ id: 'tail', older: { kind: 'continuation', position: 'pos:m1' }, newer: { kind: 'end' } }],
        added: [
          {
            range: 'tail',
            units: [
              {
                position: 'pos:m1',
                items: [{ type: 'userMessage', id: 'm1', content: [{ type: 'text', text: 'hi' }], meta: {} }],
              },
            ],
          },
        ],
        followTail: true,
      },
    });
    // /clear arrives: core sends thread/historyReset with hasOlder: false and empties the window.
    fold = sessionReducer.apply(fold, {
      method: 'thread/historyReset',
      params: { threadId: 's-clear', reason: 'clear', hasOlder: false },
    });
    const cleared = desktopSessionState(fold, []);
    assert.deepEqual(cleared.items, []);
    assert.equal(cleared.transcriptHasOlder, undefined, 'clear drops stale older-history flag');

    const root = createRoot(document.getElementById('root'));
    let shown;
    const Pane = ({ version }) => {
      shown = useTranscriptWindow(
        's-clear',
        cleared.items,
        cleared.transcriptHasOlder === true,
        true,
        undefined,
        cleared.transcriptGeneration,
        { views: [], version },
        agentMode
      );
      return null;
    };
    try {
      // Drive the renderer read path across multiple window versions while idle after /clear.
      for (let version = 2; version <= 6; version += 1) {
        await act(async () => root.render(React.createElement(Pane, { version })));
        await act(async () => shown.requestEarlier());
      }
      assert.equal(moves.length, 0, `agentMode=${agentMode}: zero requests while idle after /clear`);
      assert.equal(shown.olderReading, false);
    } finally {
      await restoreHistoryDom(env, root);
    }
  }
});

test('non-bot positioned sessions keep requestEarlier as a no-op and send older: true only for a view their rows do not fill', async () => {
  const env = installHistoryDom();
  const moves = [];
  window.mixdogDesktop.moveTranscriptWindow = (_sessionId, move) => {
    moves.push(move);
    return Promise.resolve(true);
  };
  const root = createRoot(document.getElementById('root'));
  let shown;
  const items = rowsOf(128);
  const Pane = () => {
    shown = useTranscriptWindow('s-normal', items, true, true, undefined, undefined, { views: [], version: 1 }, false);
    return null;
  };
  try {
    await act(async () => root.render(React.createElement(Pane)));
    await act(async () => {
      shown.requestEarlier();
      shown.readerAt('item-127', 'item-127');
      shown.readerAt('item-127', 'item-127', true);
    });
    assert.deepEqual(moves, [
      { kind: 'read', first: 'item-127', last: 'item-127', end: true, reader: '' },
      { kind: 'read', first: 'item-127', last: 'item-127', end: true, older: true, reader: '' },
    ]);
    assert.equal(shown.olderCapped, false);
  } finally {
    await restoreHistoryDom(env, root);
  }
});

test('olderReading stays true when moveTranscriptWindow settles before a newer window version in the lane store commits', async () => {
  const env = installHistoryDom();
  const { defaultSessionLaneStore } = await import('./session-lane-store.ts');
  const moves = [];
  window.mixdogDesktop.moveTranscriptWindow = (_sessionId, move) => {
    const answer = Promise.withResolvers();
    moves.push({ move, ...answer });
    return answer.promise;
  };
  const root = createRoot(document.getElementById('root'));
  let shown;
  const Pane = ({ items, version }) => {
    shown = useTranscriptWindow('s-deferred-ver', items, true, true, undefined, undefined, { views: [], version });
    return null;
  };
  const render = (items, version) => act(async () => root.render(React.createElement(Pane, { items, version })));
  try {
    const v1Items = rowsOf(12);
    const v2Items = rowsOf(16);
    defaultSessionLaneStore.apply({
      sessionId: 's-deferred-ver',
      frameSource: 'live',
      snapshot: {
        sessionId: 's-deferred-ver',
        items: v1Items,
        transcriptPositioned: true,
        transcriptWindowVersion: 1,
        transcriptHistory: 'older',
      },
    });
    await render(v1Items, 1);
    assert.equal(shown.olderReading, true);
    // Simulate state-publisher writing v2 into the lane store (scheduled for next rAF) right before invoke resolves.
    defaultSessionLaneStore.apply({
      sessionId: 's-deferred-ver',
      frameSource: 'live',
      snapshot: {
        sessionId: 's-deferred-ver',
        items: v2Items,
        transcriptPositioned: true,
        transcriptWindowVersion: 2,
        transcriptHistory: 'older',
      },
    });
    await act(async () => moves[0].resolve(true));
    assert.equal(
      shown.olderReading,
      true,
      'olderReading must stay true while v2 is already in the lane store waiting to commit'
    );
    await render(v2Items, 2);
    assert.equal(moves.length, 2, 'v2 commits and asks for the next page');
  } finally {
    await act(async () => {
      for (const move of moves) move.resolve(false);
    });
    defaultSessionLaneStore.clear();
    await restoreHistoryDom(env, root);
  }
});

function positionedTurn(prefix, index, checkpointId) {
  return [
    setHistoryPositions(
      { id: `${prefix}-u${index}`, kind: 'user', text: `prompt ${index}`, checkpointId },
      `${prefix}:u${index}`,
      `${prefix}:u${index}`
    ),
    setHistoryPositions(
      { id: `${prefix}-a${index}`, kind: 'assistant', text: `reply ${index}` },
      `${prefix}:a${index}`,
      `${prefix}:a${index}`
    ),
    setHistoryPositions(
      { id: `${prefix}-d${index}`, kind: 'turndone', status: 'completed', checkpointId },
      `${prefix}:d${index}`,
      `${prefix}:d${index}`
    ),
  ];
}

test('returning to live releases obsolete historical rows retained by place-card caches while preserving prefetch, dedup, in-flight and hidden history readers', async () => {
  const env = installHistoryDom();
  const paneId = 'pane-place-release';
  const sessionId = 's-place-release';
  const moves = [];
  const capabilityCalls = [];
  window.innerHeight = 800;
  window.mixdogDesktop.moveTranscriptWindow = (_sessionId, move) => {
    moves.push(move);
    return Promise.resolve(true);
  };
  window.mixdogDesktop.invokeCapability = async ({ capability, args }) => {
    capabilityCalls.push({ capability, checkpointId: args?.[0]?.checkpointId });
    // `pending` is not cached in turn-changes-model replyCache, so dedup is observed directly on usePlaceCards.
    return {
      value: {
        status: 'pending',
        checkpointId: String(args?.[0]?.checkpointId ?? ''),
        revision: 1,
        root: '',
        files: [],
        canUndo: false,
        canReapply: false,
      },
    };
  };
  const root = createRoot(document.getElementById('root'));
  let shown;
  const Pane = ({ liveItems, following, positioned }) => {
    shown = useTranscriptWindow(sessionId, liveItems, true, following, undefined, undefined, positioned);
    return null;
  };
  const render = ({ active = true, ...props }) =>
    act(async () =>
      root.render(
        React.createElement(
          PaneKeyContext.Provider,
          { value: paneId },
          React.createElement(SurfaceActiveContext.Provider, { value: active }, React.createElement(Pane, props))
        )
      )
    );

  try {
    const live = positionedTurn(sessionId, 300, 'cp-300');
    await render({ liveItems: live, following: true, positioned: { views: [], version: 1 } });

    // In-flight jump: committed live rows stay shown until the historical stretch arrives.
    await act(async () => openReaderPlace(paneId, sessionId, { position: `${sessionId}:u40`, top: 'center' }));
    await render({ liveItems: live, following: false, positioned: { views: [], version: 1 } });
    assert.equal(shown.aroundReading, true);
    assert.equal(shown.items, live);
    assert.equal(capabilityCalls.length, 0);

    // Historical stretch arrives: prefetches card around the place once and deduplicates repeat commits.
    let oldHistReads = 0;
    const hist1 = new Proxy(positionedTurn(sessionId, 40, 'cp-40'), {
      get(target, prop, receiver) {
        if (prop === '0') oldHistReads += 1;
        return Reflect.get(target, prop, receiver);
      },
    });
    const view1 = { views: [{ items: hist1, older: true, newer: true }], version: 2 };
    await render({ liveItems: live, following: false, positioned: view1 });
    assert.equal(shown.items, hist1);
    assert.equal(shown.historyActive, true);
    assert.deepEqual(capabilityCalls, [{ capability: 'getTurnChanges', checkpointId: 'cp-40' }]);

    await render({ liveItems: live, following: false, positioned: view1 });
    assert.equal(capabilityCalls.length, 1, 'place-card prefetch deduplicates repeated commits while opening');

    // Hidden history reader withdraws from the shared window yet keeps its committed historical rows when detached.
    await render({ liveItems: live, following: false, positioned: view1, active: false });
    assert.equal(moves.at(-1)?.kind, 'follow', 'hiding withdraws from the shared window');
    await render({ liveItems: live, following: false, positioned: { views: [], version: 3 }, active: false });
    assert.equal(shown.items, hist1, 'hidden history reader keeps its committed rows');
    assert.equal(shown.historyActive, true);

    // Return to live: both the place-card projector and asked cache release obsolete historical rows.
    await act(async () => voidReaderPlace(paneId, sessionId));
    await render({ liveItems: live, following: true, positioned: { views: [], version: 4 }, active: true });
    assert.equal(shown.items, live);
    assert.equal(shown.historyActive, false);

    // Next jump to another historical stretch must not read the released hist1 from place-card projector cache.
    oldHistReads = 0;
    const hist2 = positionedTurn(sessionId, 50, 'cp-50');
    await act(async () => openReaderPlace(paneId, sessionId, { position: `${sessionId}:u50`, top: 'center' }));
    await render({
      liveItems: live,
      following: false,
      positioned: { views: [{ items: hist2, older: true, newer: true }], version: 5 },
      active: true,
    });
    assert.equal(oldHistReads, 0, 'place-card projector released pre-live historical rows');
    assert.deepEqual(capabilityCalls.at(-1), { capability: 'getTurnChanges', checkpointId: 'cp-50' });

    // Return to live again, then re-open the same hist2 reference: asked cache must have been released on live return.
    await act(async () => voidReaderPlace(paneId, sessionId));
    await render({ liveItems: live, following: true, positioned: { views: [], version: 6 }, active: true });
    await act(async () => openReaderPlace(paneId, sessionId, { position: `${sessionId}:u50`, top: 'center' }));
    await render({
      liveItems: live,
      following: false,
      positioned: { views: [{ items: hist2, older: true, newer: true }], version: 7 },
      active: true,
    });
    assert.equal(
      capabilityCalls.length,
      3,
      'place-card asked cache released pre-live stretch so a later jump prefetches again'
    );
  } finally {
    await restoreHistoryDom(env, root);
    voidReaderPlace(paneId, sessionId);
    resetTurnChangesCache();
  }
});

test('useTranscriptWindow reports hasNewer for past stretches and detached rows, and false at the live tail', async () => {
  const env = installHistoryDom();
  const paneId = 'pane-has-newer';
  const sessionId = 's-has-newer';
  const live = positionedTurn(sessionId, 200, 'cp-200');
  const past = positionedTurn(sessionId, 10, 'cp-10');
  const root = createRoot(document.getElementById('root'));
  let shown;
  function Pane({ following, positioned }) {
    shown = useTranscriptWindow(sessionId, live, true, following, undefined, 0, positioned);
    return null;
  }
  const render = (props) =>
    act(async () =>
      root.render(
        React.createElement(
          PaneKeyContext.Provider,
          { value: paneId },
          React.createElement(SurfaceActiveContext.Provider, { value: true }, React.createElement(Pane, props))
        )
      )
    );
  try {
    await act(async () => openReaderPlace(paneId, sessionId, { position: `${sessionId}:u10`, top: 'center' }));
    await render({ following: false, positioned: { views: [{ items: past, older: true, newer: true }], version: 1 } });
    assert.equal(shown.historyActive, true);
    assert.equal(shown.hasNewer, true, 'past stretch continuing toward newer rows');

    await render({ following: false, positioned: { views: [], version: 2 } });
    assert.equal(shown.items, past);
    assert.equal(shown.historyActive, true);
    assert.equal(shown.hasNewer, true, 'retained past rows stay marked hasNewer while detached from live tail');

    await render({ following: false, positioned: { views: [{ items: past, older: true, newer: false }], version: 3 } });
    assert.equal(shown.hasNewer, false, 'stretch with newer: false has reached the end');

    await act(async () => voidReaderPlace(paneId, sessionId));
    await render({ following: true, positioned: { views: [], version: 4 } });
    assert.equal(shown.items, live);
    assert.equal(shown.hasNewer, false, 'live tail has no newer rows');
  } finally {
    await restoreHistoryDom(env, root);
    voidReaderPlace(paneId, sessionId);
  }
});
