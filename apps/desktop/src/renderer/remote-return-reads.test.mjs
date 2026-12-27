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
