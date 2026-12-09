import assert from 'node:assert/strict';
import { test } from 'node:test';
import {
  conversationCoverBasis,
  conversationCoverIdentity,
  conversationDraftPromotion,
  conversationLaneIsEmpty,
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

test('only a loaded lane without rows has no entry to wait for', () => {
  assert.equal(conversationLaneIsEmpty(null), false, 'an unloaded lane is not empty');
  assert.equal(conversationLaneIsEmpty({ items: [] }), true);
  assert.equal(conversationLaneIsEmpty({}), true);
  assert.equal(conversationLaneIsEmpty({ items: [{ id: 'u1' }] }), false);
  assert.equal(conversationLaneIsEmpty({ items: [], streamingTail: { id: 't' } }), false);
  assert.equal(conversationLaneIsEmpty({ items: [], transcriptPreview: true }), false, 'empty preview waits for live');
  assert.equal(conversationLaneIsEmpty({ items: [], transcriptHasOlder: true }), false, 'empty window with older history waits for backfill');
  assert.equal(conversationLaneIsEmpty({ items: [], transcriptHistory: 'older' }), false);
  assert.equal(conversationLaneIsEmpty({ items: [], transcriptHistory: 'both' }), false);
  assert.equal(conversationLaneIsEmpty({ items: [], transcriptHistoryBefore: 5 }), false);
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
