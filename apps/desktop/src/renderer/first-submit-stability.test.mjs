import assert from 'node:assert/strict';
import { test } from 'node:test';
import {
  conversationCoverBasis,
  conversationCoverIdentity,
  conversationDraftPromotion,
  conversationPresentedSessionId,
  conversationSwitchPaintGate,
  nextConversationCoverId,
} from './first-submit-stability.ts';

test('opening an existing cold session from New Task covers until its lane can paint', () => {
  const promotion = conversationDraftPromotion(false, '', 'session-a');
  assert.equal(promotion, false);
  const basis = conversationCoverBasis('draft', 'session-a', promotion);
  const { coverKey, promotingFromDraft } = conversationCoverIdentity(basis, 'session-a', false);
  assert.equal(coverKey, 'session-a');
  assert.equal(promotingFromDraft, false);
  assert.deepEqual(conversationSwitchPaintGate('draft', 'session-a', { contentReady: false }), {
    adoptNow: false,
    reveal: false,
  });
  // The lane landed after the click: one covered frame, then reveal.
  assert.deepEqual(conversationSwitchPaintGate('draft', 'session-a', { contentReady: true }), {
    adoptNow: false,
    reveal: false,
  });
  assert.deepEqual(conversationSwitchPaintGate('session-a', 'session-a', { contentReady: true }), {
    adoptNow: true,
    reveal: true,
  });
  assert.equal(nextConversationCoverId('draft', 'session-a', false, promotion), 'session-a');
});

test('a warm session opened from New Task adopts in the click commit', () => {
  assert.deepEqual(
    conversationSwitchPaintGate('draft', 'session-a', { contentReady: true, preparedBeforeSwitch: true }),
    { adoptNow: true, reveal: true }
  );
});

test('the session after one opened from New Task still takes a normal covered switch', () => {
  const coverId = nextConversationCoverId('draft', 'session-a', true, false);
  assert.equal(coverId, 'session-a');
  const promotion = conversationDraftPromotion(false, 'session-a', 'session-b');
  const { coverKey, promotingFromDraft } = conversationCoverIdentity(
    conversationCoverBasis(coverId, 'session-b', promotion),
    'session-b',
    false
  );
  assert.equal(coverKey, 'session-b');
  assert.equal(promotingFromDraft, false);
  assert.equal(conversationPresentedSessionId('session-a', 'session-b', { incomingReady: false }), 'session-a');
});

test("a draft's own first submit still promotes without a cover", () => {
  const promotion = conversationDraftPromotion(true, '', 'session-new');
  assert.equal(promotion, true);
  const { coverKey, promotingFromDraft } = conversationCoverIdentity(
    conversationCoverBasis('draft', 'session-new', promotion),
    'session-new',
    false
  );
  assert.equal(coverKey, 'draft');
  assert.equal(promotingFromDraft, true);
  assert.deepEqual(conversationSwitchPaintGate('draft', 'session-new', { promotingFromDraft }), {
    adoptNow: true,
    reveal: true,
  });
  // The promoted session keeps the draft cover after settle.
  assert.equal(nextConversationCoverId('draft', 'session-new', true, true), 'draft');
  // Leaving the promoted session is no longer a promotion.
  assert.equal(conversationDraftPromotion(true, 'session-new', 'session-b'), false);
  assert.equal(conversationCoverBasis('draft', 'session-b', false), 'session-b');
});

test('the first prompt has its date before the draft becomes a session', async (t) => {
  const { act, createElement } = await import('react');
  const { installPhonePaneDom } = await import('./test-support/phone-pane-dom.mjs');
  const pane = await installPhonePaneDom(t, { mobile: false });
  const { window } = pane.dom;
  const doc = window.document;
  let prompt;
  const show = (id) =>
    act(async () => {
      pane.root.render(
        createElement(pane.PaneConversation, {
          ...pane.props(id),
          draftMode: !id,
          draftId: id ? '' : 'first',
          draftModelSelection: id ? undefined : { provider: 'test', model: 'model' },
          submit: async (text, { id, submittedAt }) => {
            prompt = { kind: 'user', id, text, at: submittedAt };
            return true;
          },
        })
      );
    });
  await show('');
  const input = doc.querySelector('.composer textarea');
  await act(async () => {
    Object.getOwnPropertyDescriptor(window.HTMLTextAreaElement.prototype, 'value').set.call(input, 'First prompt');
    input.dispatchEvent(new window.Event('input', { bubbles: true }));
  });
  await act(async () => {
    input.dispatchEvent(new window.KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }));
  });
  const bubble = doc.querySelector('.message.user');
  assert.match(bubble.textContent, /First prompt/);
  const day = () => doc.querySelector('.transcript-day-divider time')?.dateTime;
  const date = day();
  assert.ok(date, 'the optimistic prompt already has its date');
  await show('created');
  assert.equal(day(), date, 'the date stays while the first session state is on its way');
  await act(async () => {
    pane.defaultSessionLaneStore.apply({
      sessionId: 'created',
      frameSource: 'live',
      snapshot: { sessionId: 'created', items: [prompt], busy: true, transcriptHistory: 'held' },
    });
  });
  assert.equal(day(), date);
  assert.equal(doc.querySelector('.message.user'), bubble);
});

test('a populated boot preview parses while hidden and holds reveal until the authoritative live frame lands', async (t) => {
  const React = (await import('react')).default;
  const { act } = await import('react');
  const { installPhonePaneDom } = await import('./test-support/phone-pane-dom.mjs');
  const pane = await installPhonePaneDom(t, { mobile: false });
  await (await import('./markdown-body-loader.ts')).preloadMarkdownBody();
  const doc = pane.dom.window.document;
  pane.dom.window.mixdogDesktop = {
    prefetchSession: () => new Promise(() => {}),
    invokeCapability: async () => ({
      value: { supported: true, authoritative: true, snapshotKind: 'worktree', patch: '', files: [], agents: [] },
    }),
  };
  t.after(() => {
    delete pane.dom.window.mixdogDesktop;
  });
  const runFrames = () =>
    act(async () => {
      for (let round = 0; round < 6 && pane.frames.size; round += 1) {
        const due = [...pane.frames.values()];
        pane.frames.clear();
        for (const cb of due) cb(performance.now());
      }
    });

  const sid = 'boot-preview-session';
  pane.defaultSessionLaneStore.seedPreview(sid, {
    sessionId: sid,
    items: [
      { kind: 'user', id: 'p-u', text: 'preview prompt' },
      { kind: 'assistant', id: 'p-a', text: 'preview answer' },
    ],
  });
  await act(async () => pane.root.render(React.createElement(pane.PaneConversation, pane.props(sid))));
  await runFrames();
  await runFrames();
  const previewLog = doc.querySelector('.transcript');
  assert.ok(previewLog?.textContent.includes('preview answer'), 'preview rows mount and pre-parse while hidden');
  assert.equal(
    previewLog.style.visibility,
    'hidden',
    'populated boot preview stays hidden instead of completing entry before live data arrives'
  );
  assert.ok(doc.querySelector('.pane-surface-cover'), 'cover remains up while only preview rows are present');

  await act(async () => {
    pane.defaultSessionLaneStore.apply({
      sessionId: sid,
      frameSource: 'live',
      snapshot: {
        sessionId: sid,
        items: [
          { kind: 'user', id: 'l-u', text: 'live prompt' },
          { kind: 'assistant', id: 'l-a', text: 'live authoritative answer' },
        ],
      },
    });
  });
  await runFrames();
  await runFrames();
  const liveLog = doc.querySelector('.transcript');
  assert.notEqual(liveLog?.style.visibility, 'hidden', 'reveals once authoritative live frame settles');
  assert.ok(liveLog?.textContent.includes('live authoritative answer'));
  assert.equal(doc.querySelector('.pane-surface-cover'), null, 'cover lifts only after authoritative reveal');
});

/** A pane revealed on a populated session, then handed over to `sid`, whose loaded lane holds no row and states older
 *  history. `bridge` answers the pane's reads of older rows: `page` (a sized `prefetchSession`) and `move`. `scrolledUp`
 *  reads the outgoing session away from its end first. */
async function handOverToRowlessLane(t, sid, lane, bridge, { scrolledUp = false } = {}) {
  const React = (await import('react')).default;
  const { act } = await import('react');
  const { installPhonePaneDom, laneSnapshot } = await import('./test-support/phone-pane-dom.mjs');
  const pane = await installPhonePaneDom(t, { mobile: false });
  await (await import('./markdown-body-loader.ts')).preloadMarkdownBody();
  const doc = pane.dom.window.document;
  pane.dom.window.mixdogDesktop = {
    // The lane read names no size and is never answered: only a read of older rows is.
    prefetchSession: (_id, limit) =>
      typeof limit === 'number' && bridge.page ? bridge.page(limit) : new Promise(() => {}),
    ...(bridge.move ? { moveTranscriptWindow: (_id, move) => bridge.move(move) } : {}),
    invokeCapability: async () => ({
      value: { supported: true, authoritative: true, snapshotKind: 'worktree', patch: '', files: [], agents: [] },
    }),
  };
  t.after(() => {
    delete pane.dom.window.mixdogDesktop;
  });
  const runFrames = () =>
    act(async () => {
      for (let round = 0; round < 6 && pane.frames.size; round += 1) {
        const due = [...pane.frames.values()];
        pane.frames.clear();
        for (const cb of due) cb(performance.now());
      }
    });
  const from = 'populated-session';
  pane.defaultSessionLaneStore.setShownSessionIds([from, sid]);
  t.after(() => pane.defaultSessionLaneStore.setShownSessionIds([]));
  pane.defaultSessionLaneStore.apply({ ...laneSnapshot(from), frameSource: 'live' });
  await act(async () => pane.root.render(React.createElement(pane.PaneConversation, pane.props(from))));
  await runFrames();
  await runFrames();
  assert.equal(doc.querySelector('.pane-surface-cover'), null, 'the outgoing session is revealed');
  if (scrolledUp) {
    const { PointerEvent, Event } = pane.dom.window;
    const log = doc.querySelector('.transcript');
    await act(async () => {
      log.dispatchEvent(
        new PointerEvent('pointerdown', { bubbles: true, clientX: 410, button: 0, pointerType: 'mouse' })
      );
      log.scrollTop = 0;
      log.dispatchEvent(new Event('scroll'));
      pane.dom.window.dispatchEvent(new PointerEvent('pointerup', { button: 0, pointerType: 'mouse' }));
    });
    await runFrames();
    const jump = doc.querySelector('.jump-to-latest');
    assert.ok(jump && jump.getAttribute('aria-hidden') === null, 'the outgoing session is read away from its end');
  }
  pane.defaultSessionLaneStore.apply({ sessionId: sid, frameSource: 'live', snapshot: { sessionId: sid, ...lane } });
  await act(async () => pane.root.render(React.createElement(pane.PaneConversation, pane.props(sid))));
  await runFrames();
  await runFrames();
  return { pane, doc, act, runFrames };
}

test('a hand-over into a loaded window with no row and older history is entered once its page read fails', async (t) => {
  const pages = [];
  const sid = 'rowless-legacy';
  const { doc, act, runFrames } = await handOverToRowlessLane(
    t,
    sid,
    { items: [], transcriptHistory: 'older', transcriptHasOlder: true },
    {
      page: () => {
        const page = Promise.withResolvers();
        pages.push(page);
        return page.promise;
      },
    }
  );
  assert.equal(pages.length, 1, 'the window with no row asks for its page');
  assert.ok(doc.querySelector('.pane-surface-cover'), 'covered while the page is out');
  await act(async () => pages[0].reject(new Error('connection lost')));
  await runFrames();
  await runFrames();
  assert.equal(doc.querySelector('.pane-surface-cover'), null, 'the failed read ends the wait, with no publication');
});

const positionedStated = {
  transcriptPositioned: true,
  transcriptViews: [],
  transcriptHistory: 'older',
  transcriptHasOlder: true,
};

/** The positioned `move` bridge: reads are kept in `reads`, each answered by `answer` at once when it is set, else held
 *  open on its own `answer` resolver. */
function positionedReads() {
  const reads = [];
  const bridge = {
    answer: null,
    move: (move) => {
      if (move.kind !== 'read') return Promise.resolve(true);
      reads.push(move);
      if (bridge.answer !== null) return Promise.resolve(bridge.answer);
      const read = Promise.withResolvers();
      reads.at(-1).answer = read;
      return read.promise;
    },
  };
  return { reads, bridge };
}

/** The window's state once the page above the tail is served: its rows, and no older history left. */
const servedOlderPage = (sid) => ({
  sessionId: sid,
  frameSource: 'live',
  snapshot: {
    sessionId: sid,
    ...positionedStated,
    transcriptHistory: 'held',
    transcriptHasOlder: undefined,
    transcriptWindowVersion: 2,
    items: [
      { kind: 'user', id: 'o-u', text: 'older prompt' },
      { kind: 'assistant', id: 'o-a', text: 'older answer' },
    ],
  },
});

for (const { served, scrolledUp } of [
  { served: false, scrolledUp: false },
  { served: true, scrolledUp: false },
  { served: true, scrolledUp: true },
]) {
  test(`a hand-over${scrolledUp ? ' from a session read away from its end' : ''} into a positioned tail with no row and older history reads its page and is entered when the read is ${served ? 'served with rows' : 'refused'}`, async (t) => {
    const { reads, bridge } = positionedReads();
    const sid = `rowless-positioned-${served}-${scrolledUp}`;
    const { pane, doc, act, runFrames } = await handOverToRowlessLane(
      t,
      sid,
      { ...positionedStated, items: [], transcriptWindowVersion: 1 },
      bridge,
      { scrolledUp }
    );
    assert.equal(reads.length, 1, 'the tail with no row asks once for the page above it');
    assert.deepEqual([reads[0].first, reads[0].last, reads[0].end], ['', '', true]);
    assert.ok(doc.querySelector('.pane-surface-cover'), 'covered while the read is out');
    bridge.answer = served;
    await act(async () => {
      if (served) pane.defaultSessionLaneStore.apply(servedOlderPage(sid));
      reads[0].answer.resolve(served);
    });
    await runFrames();
    await runFrames();
    // The rows served are then reported where the reader is (`first`/`last` name them): the tail's read is not repeated.
    assert.equal(reads.filter((read) => read.first === '').length, 1, 'the answered tail read is not asked again');
    assert.equal(doc.querySelector('.pane-surface-cover'), null, 'the answered read ends the wait');
    if (served) assert.ok(doc.querySelector('.transcript')?.textContent.includes('older answer'), 'its rows are shown');
  });
}
