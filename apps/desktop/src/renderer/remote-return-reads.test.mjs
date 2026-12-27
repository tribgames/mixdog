import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';
import { PaneKeyContext } from './pane-key-context.ts';
import { useTranscriptWindow } from './use-transcript-history.ts';
import { useSessionLaneRead } from './use-session-lane-read.ts';
import { requestSessionRead } from './session-read-request.ts';
import { openReaderPlace, pendingReaderPlace, voidReaderPlace } from './transcript-list-reader-place.ts';
import { defaultSessionLaneStore } from './session-lane-store.ts';
import { TRANSCRIPT_READ_TIMEOUT_MS } from '../shared/transcript-read-policy.ts';
import {
  clearRemoteConnectionState,
  markRemoteLegLost,
  remoteConnectionInterruptedError,
  setRemoteConnectionState,
} from './remote-connection-state.ts';

// The phone's page goes to the background and comes back while a read of the conversation is owed: what its panes say.

const SESSION = 's-return';
const PANE = 'pane-return';

/** A page whose timers run only by `pass`. `link`: 'phone' is connected to its PC, 'desktop' has no remote connection. */
function openPage(t, link = 'phone') {
  const { dom, restore } = installTestDom(null);
  const clock = { now: 0, ids: 0, due: new Map() };
  dom.window.setTimeout = (run, ms = 0) => {
    clock.due.set(++clock.ids, { at: clock.now + ms, run });
    return clock.ids;
  };
  dom.window.clearTimeout = (id) => clock.due.delete(id);
  if (link === 'phone') setRemoteConnectionState('connected');
  const root = createRoot(document.getElementById('root'));
  const owed = [];
  t.after(async () => {
    await act(async () => {
      for (const { resolve } of owed) resolve(true);
    });
    await act(async () => root.unmount());
    voidReaderPlace(PANE, SESSION);
    defaultSessionLaneStore.clear();
    clearRemoteConnectionState();
    restore();
  });
  const visibility = (state) => {
    Object.defineProperty(document, 'visibilityState', { configurable: true, value: state });
    document.dispatchEvent(new dom.window.Event('visibilitychange'));
  };
  return {
    root,
    /** Answers still out when the test ends. */
    owed,
    pass: (ms) =>
      act(async () => {
        const end = clock.now + ms;
        for (;;) {
          const next = [...clock.due].filter(([, { at }]) => at <= end).sort((a, b) => a[1].at - b[1].at)[0];
          if (!next) break;
          clock.due.delete(next[0]);
          clock.now = Math.max(clock.now, next[1].at);
          next[1].run();
          await Promise.resolve();
        }
        clock.now = end;
      }),
    hide: () => act(async () => visibility('hidden')),
    show: () => act(async () => visibility('visible')),
    state: (state) => act(async () => setRemoteConnectionState(state)),
    leg: (lost) => act(async () => markRemoteLegLost(lost)),
    clear: () => act(async () => clearRemoteConnectionState()),
  };
}

const rows = Array.from({ length: 12 }, (_, at) => ({ id: `item-${at}` }));

/** A pane over a positioned window whose short tail owes the page above it. */
async function showTranscript(page, { following = true } = {}) {
  const moves = [];
  window.mixdogDesktop = {
    moveTranscriptWindow: (_id, move) => {
      if (move.kind === 'follow') return Promise.resolve(true);
      const answer = Promise.withResolvers();
      moves.push({ move, ...answer });
      page.owed.push(answer);
      return answer.promise;
    },
  };
  let shown;
  const Pane = ({ version, sessionId }) => {
    shown = useTranscriptWindow(sessionId, rows, true, following, undefined, undefined, { views: [], version });
    return null;
  };
  const render = (version, sessionId = SESSION) =>
    act(async () =>
      page.root.render(
        React.createElement(PaneKeyContext.Provider, { value: PANE }, React.createElement(Pane, { version, sessionId }))
      )
    );
  await render(1);
  return { moves, render, shown: () => shown };
}

/** A read of a lane answered by hand; what each was asked with. */
function handRead() {
  const reads = [];
  const read = (_sessionId, options) => {
    const answer = Promise.withResolvers();
    reads.push({ retry: options?.retry === true, ...answer });
    return answer.promise;
  };
  return { reads, read };
}
const unanswered = () => new Error('The transcript window went unanswered.');

test('the page above the tail, cut by the connection the phone lost: no notice, and it is asked again once the link is back', async (t) => {
  const page = openPage(t);
  const { moves, shown } = await showTranscript(page);
  assert.equal(moves.length, 1);
  await page.hide();
  await page.state('connecting');
  await act(async () => moves[0].reject(remoteConnectionInterruptedError()));
  assert.equal(shown().historyFailed, false);
  await page.show();
  assert.equal(shown().historyFailed, false, 'back in front, the link still down');
  assert.deepEqual([shown().items, shown().olderReading], [rows, false], 'the rows in hand are shown meanwhile');
  await page.state('syncing');
  assert.equal(moves.length, 1, 'asked only once the link is back');
  await page.state('connected');
  assert.equal(moves.length, 2);
  await act(async () => moves[1].resolve(true));
  assert.equal(shown().historyFailed, false);
});

test('a read whose bound ran out while the page was away is asked again on the return; one that fails with the link up tells it', async (t) => {
  const page = openPage(t);
  const { moves, shown } = await showTranscript(page);
  await page.hide();
  await page.show();
  // The bound falls due as the page thaws, its socket still taken for alive.
  await act(async () => moves[0].reject(unanswered()));
  assert.equal(shown().historyFailed, false);
  assert.equal(moves.length, 2, 'asked again at once');
  // The dead socket is noticed only now.
  await page.leg(true);
  await act(async () => moves[1].reject(unanswered()));
  assert.equal(shown().historyFailed, false);
  assert.equal(moves.length, 2);
  await page.leg(false);
  assert.equal(moves.length, 3);
  await act(async () => moves[2].reject(unanswered()));
  assert.equal(shown().historyFailed, false, 'unanswered for its full bound over a live link: asked once more');
  assert.equal(moves.length, 4);
  await act(async () => moves[3].reject(unanswered()));
  assert.equal(shown().historyFailed, true, 'and told when that fails too');
  assert.equal(moves.length, 4);
  await act(async () => shown().retryHistory());
  assert.equal(moves.length, 5, 'Retry asks');
  assert.equal(shown().historyFailed, false);
});

test('a read cut before the connection state says so is asked again, not told', async (t) => {
  const page = openPage(t);
  const { moves, shown } = await showTranscript(page);
  await act(async () => {
    moves[0].reject(remoteConnectionInterruptedError());
    await Promise.resolve();
    setRemoteConnectionState('reconnecting');
  });
  assert.equal(shown().historyFailed, false);
  const before = moves.length;
  for (const { reject } of moves) reject(remoteConnectionInterruptedError());
  await page.state('connected');
  assert.ok(moves.length > before);
});

test('the notice of a read that failed goes on the next return, which asks it again', async (t) => {
  const page = openPage(t);
  const { moves, shown } = await showTranscript(page);
  await act(async () => moves[0].reject(unanswered()));
  await act(async () => moves[1].reject(unanswered()));
  assert.equal(shown().historyFailed, true);
  await page.hide();
  await page.show();
  assert.equal(shown().historyFailed, false);
  assert.equal(moves.length, 3);
});

test("the reader's place, its read cut by the return: the place is kept and read again, not left for the end", async (t) => {
  const page = openPage(t);
  openReaderPlace(PANE, SESSION, { position: 'p:far', top: 'center' });
  const { moves, shown } = await showTranscript(page, { following: false });
  const at = () => moves.filter(({ move }) => move.kind === 'at');
  assert.equal(at().length, 1);
  await page.hide();
  await page.state('connecting');
  // A thread not followed yet on the new connection is refused; a cut request rejects. Neither says the record is gone.
  await act(async () => at()[0].resolve(false));
  assert.equal(pendingReaderPlace(PANE, SESSION)?.position, 'p:far');
  await page.show();
  await page.state('connected');
  assert.equal(at().length, 2);
  await page.leg(true);
  await act(async () => at()[1].reject(remoteConnectionInterruptedError()));
  assert.equal(pendingReaderPlace(PANE, SESSION)?.position, 'p:far');
  assert.equal(shown().historyFailed, false);
  await page.leg(false);
  assert.equal(at().length, 3);
  await act(async () => at()[2].reject(unanswered()));
  assert.equal(pendingReaderPlace(PANE, SESSION)?.position, 'p:far', 'asked once more');
  await act(async () => at()[3].reject(unanswered()));
  assert.equal(pendingReaderPlace(PANE, SESSION), null);
  assert.equal(shown().historyFailed, true, 'a real failure is told as before');
});

test('a desktop window tells a page that failed twice, hidden meanwhile or not', async (t) => {
  const page = openPage(t, 'desktop');
  const { moves, shown } = await showTranscript(page);
  await page.hide();
  await page.show();
  await act(async () => moves[0].reject(unanswered()));
  assert.deepEqual([shown().historyFailed, moves.length], [false, 2]);
  await act(async () => moves[1].reject(unanswered()));
  assert.equal(shown().historyFailed, true);
  await page.hide();
  await page.show();
  assert.deepEqual([shown().historyFailed, moves.length], [true, 2], 'and keeps it until Retry');
});

test('a page cut by a connection that then ended for good is asked once more, and its failure told', async (t) => {
  const page = openPage(t);
  const { moves, shown } = await showTranscript(page);
  await page.state('connecting');
  await act(async () => moves[0].reject(remoteConnectionInterruptedError()));
  await page.clear();
  assert.equal(moves.length, 2);
  await act(async () => moves[1].reject(unanswered()));
  await act(async () => moves[2].reject(unanswered()));
  assert.equal(shown().historyFailed, true);
});

/** Who follows the link now: what each wait on it adds to the page, it takes back. */
function countFollowers() {
  const followers = new Set();
  const { addEventListener, removeEventListener } = document;
  document.addEventListener = function (type, listener, ...rest) {
    if (type === 'visibilitychange') followers.add(listener);
    return addEventListener.call(this, type, listener, ...rest);
  };
  document.removeEventListener = function (type, listener, ...rest) {
    if (type === 'visibilitychange') followers.delete(listener);
    return removeEventListener.call(this, type, listener, ...rest);
  };
  return followers;
}

test('a pane that leaves a session, or closes, with a read out follows the link for it no longer', async (t) => {
  const page = openPage(t);
  const followers = countFollowers();
  const { moves, render, shown } = await showTranscript(page);
  assert.equal(followers.size, 1, 'the read out');
  await render(1, 's-other');
  assert.equal(moves.length, 2);
  assert.equal(followers.size, 1, "only the other session's");
  await page.state('reconnecting');
  await act(async () => moves[0].reject(remoteConnectionInterruptedError()));
  assert.equal(shown().historyFailed, false);
  await page.state('connected');
  assert.equal(moves.length, 2, 'what the left session owed is not asked for this one');
  await act(async () => page.root.render(null));
  assert.equal(followers.size, 0);
});

/** A pane that waits for a lane it does not have, or (`hasLane`) for the restore of the one it shows. */
async function waitForLane(page, read, hasLane = false) {
  let state;
  const Pane = () => {
    state = useSessionLaneRead({
      sessionId: SESSION,
      visit: 1,
      hasLane,
      hidden: false,
      reconcileOnMount: true,
      read,
    });
    return null;
  };
  await act(async () => page.root.render(React.createElement(Pane)));
  return () => state;
}

test("a lane's wait does not run out over the time the phone was away: it has its full bound from the link's return", async (t) => {
  const page = openPage(t);
  const reads = [];
  window.mixdogDesktop = {
    prefetchSession: () => {
      const answer = Promise.withResolvers();
      reads.push(answer);
      return answer.promise;
    },
  };
  const state = await waitForLane(page, requestSessionRead);
  assert.equal(reads.length, 1);
  await page.pass(TRANSCRIPT_READ_TIMEOUT_MS - 1000);
  await page.hide();
  await page.pass(TRANSCRIPT_READ_TIMEOUT_MS * 20);
  assert.equal(state().readUnavailable, false, 'hidden');
  await page.show();
  await page.state('reconnecting');
  await page.pass(TRANSCRIPT_READ_TIMEOUT_MS * 2);
  assert.equal(state().readUnavailable, false, 'in front, the link down: the lost connection is what is told');
  await page.state('syncing');
  await page.pass(TRANSCRIPT_READ_TIMEOUT_MS * 2);
  assert.equal(state().readUnavailable, false, 'the restore of the link is not the wait');
  await page.state('connected');
  await page.pass(TRANSCRIPT_READ_TIMEOUT_MS - 1);
  assert.equal(state().readUnavailable, false);
  await page.pass(1);
  assert.equal(state().readUnavailable, true, 'unanswered for its full bound over a live link');
});

test("a lane's read refused because the link was lost is read again on its return, and told when it fails with the link up", async (t) => {
  const page = openPage(t);
  const { reads, read } = handRead();
  const state = await waitForLane(page, read);
  await page.state('reconnecting');
  await act(async () => reads[0].resolve(false));
  assert.equal(state().readUnavailable, false);
  assert.equal(reads.length, 1);
  await page.state('connected');
  assert.equal(reads.length, 2);
  await act(async () => reads[1].resolve(false));
  assert.equal(state().readUnavailable, true);
  await page.hide();
  await page.show();
  assert.equal(state().readUnavailable, false, 'the next return asks again by itself');
  assert.equal(reads.length, 3);
});

test('a lane read refused just after the return, for the link lost while it was out, is read again and not told', async (t) => {
  const page = openPage(t);
  const { reads, read } = handRead();
  const state = await waitForLane(page, read);
  await page.hide();
  await page.show();
  await act(async () => reads[0].resolve(false));
  assert.equal(state().readUnavailable, false);
  assert.equal(reads.length, 2);
  await act(async () => reads[1].resolve(false));
  assert.equal(state().readUnavailable, true, 'refused over a live link');
});

test('a pane closed while the read asked again on the return is out follows the link no longer', async (t) => {
  const page = openPage(t);
  const followers = countFollowers();
  const { reads, read } = handRead();
  await waitForLane(page, read);
  await page.hide();
  await page.show();
  await act(async () => reads[0].resolve(false));
  assert.equal(reads.length, 2);
  assert.ok(followers.size > 0);
  await act(async () => page.root.render(null));
  assert.equal(followers.size, 0);
});

test('a pane closed while its fetch hangs over a lost link leaves no paused deadline, and a new pane fetches anew', async (t) => {
  const page = openPage(t);
  const followers = countFollowers();
  let fetches = 0;
  window.mixdogDesktop = {
    prefetchSession: () => {
      fetches += 1;
      return new Promise(() => {});
    },
  };
  await waitForLane(page, requestSessionRead);
  assert.equal(fetches, 1);
  await page.state('reconnecting');
  assert.ok(followers.size > 0);
  await act(async () => page.root.render(null));
  assert.equal(followers.size, 0);
  await page.state('connected');
  await waitForLane(page, requestSessionRead);
  assert.equal(fetches, 2);
  await act(async () => page.root.render(null));
  assert.equal(followers.size, 0);
});

test('a lane waited on while the connection ends for good runs out, or is read again, and is told', async (t) => {
  const page = openPage(t);
  const { reads, read } = handRead();
  const state = await waitForLane(page, read);
  await page.state('connecting');
  await page.clear();
  await page.pass(TRANSCRIPT_READ_TIMEOUT_MS);
  assert.equal(state().readUnavailable, true, 'the wait runs out');
  await page.state('connecting');
  await act(async () => state().retryRead());
  await act(async () => reads.at(-1).resolve(false));
  assert.equal(state().readUnavailable, false);
  const before = reads.length;
  await page.clear();
  assert.equal(reads.length, before + 1, 'the refused read is asked again');
  await act(async () => reads.at(-1).resolve(false));
  assert.equal(state().readUnavailable, true);
});

test('Retry over a lane that awaits its restore, cut by a lost link, is asked again as the Retry it was', async (t) => {
  const page = openPage(t);
  const frame = { sessionId: SESSION, frameSource: 'live', snapshot: { sessionId: SESSION, items: rows } };
  defaultSessionLaneStore.apply(frame);
  defaultSessionLaneStore.apply({
    ...frame,
    frameSource: 'replay',
    snapshot: { ...frame.snapshot, restoreOwed: true },
  });
  const { reads, read } = handRead();
  const state = await waitForLane(page, read, true);
  await page.pass(TRANSCRIPT_READ_TIMEOUT_MS);
  assert.equal(state().readUnavailable, true);
  assert.equal(reads.length, 0);
  await act(async () => state().retryRead());
  await page.state('reconnecting');
  await act(async () => reads[0].resolve(false));
  await page.state('connected');
  assert.deepEqual(
    reads.map(({ retry }) => retry),
    [true, true]
  );
  assert.equal(state().readUnavailable, false);
});

test("a desktop window's wait for a lane runs hidden or not, as ever", async (t) => {
  const page = openPage(t, 'desktop');
  const state = await waitForLane(page, () => new Promise(() => {}));
  await page.hide();
  await page.pass(TRANSCRIPT_READ_TIMEOUT_MS);
  assert.equal(state().readUnavailable, true);
  await page.show();
  assert.equal(state().readUnavailable, true);
});
