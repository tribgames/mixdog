import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act, useState } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

test('a positioned pane with a short initial tail triggers older-page backfill as soon as the snapshot folds, without waiting for reveal', async () => {
  const { restore } = installTestDom(null, {
    html: '<!doctype html><main></main>',
    jsdom: { url: 'https://mixdog.test/' },
  });
  const { createRoot } = await import('react-dom/client');
  const { useTranscriptWindow } = await import('./use-transcript-history.ts');
  const moves = [];
  window.mixdogDesktop = {
    moveTranscriptWindow: async (_sessionId, move) => {
      moves.push(move);
      return true;
    },
  };
  const shortTail = Array.from({ length: 12 }, (_, index) => ({ id: `r${index}` }));
  const fullTail = Array.from({ length: 108 }, (_, index) => ({ id: `r${index}` }));
  function Pane({ items, hasOlder, version }) {
    useTranscriptWindow('s-short', items, hasOlder, true, undefined, undefined, { views: [], version });
    return null;
  }
  const root = createRoot(document.querySelector('main'));
  try {
    await act(async () => root.render(React.createElement(Pane, { items: shortTail, hasOlder: true, version: 1 })));
    assert.deepEqual(
      moves,
      [{ kind: 'read', first: 'r11', last: 'r11', end: true, reader: '' }],
      'short positioned tail triggers backfill immediately on snapshot fold'
    );
    // Once backfill brings the tail up to WINDOW_LEAD_ROWS, no second backfill fires.
    await act(async () => root.render(React.createElement(Pane, { items: fullTail, hasOlder: true, version: 2 })));
    assert.equal(moves.length, 1, 'no extra backfill once tail reaches WINDOW_LEAD_ROWS');
  } finally {
    await act(async () => root.unmount());
    restore();
  }
});

test('sending from history shows the live conversation without waiting for another page or host acknowledgement', async () => {
  const { document, restore } = installTestDom(null, {
    html: '<!doctype html><main></main>',
    jsdom: { url: 'https://mixdog.test/' },
  });
  const { createRoot } = await import('react-dom/client');
  const { useTranscriptWindow } = await import('./use-transcript-history.ts');
  const { useConversationSubmission } = await import('./use-conversation-submission.ts');
  const host = Promise.withResolvers();
  const live = [{ id: 'a', kind: 'assistant', text: 'latest reply' }];
  const older = Promise.withResolvers();
  window.mixdogDesktop = { readTranscriptHistory: () => older.promise };
  const snapshot = { sessionId: 's', items: live };
  let page, send, publish;
  function Pane() {
    const [items, setItems] = useState(live);
    const [following, follow] = useState(false);
    const history = useTranscriptWindow('s', items, true, following);
    const submission = useConversationSubmission(
      { snapshot, routeSnapshot: snapshot, submit: () => host.promise },
      {
        draftMode: false,
        settledItems: items,
        transcriptSessionKey: 's',
        routeSessionIdRef: { current: 's' },
        armFollow: () => follow(true),
        resetTranscriptToLive: history.resetToLive,
        promotedOwnDraft: { current: false },
        suppressDraftSubmitPaintHandoff: { current: false },
      }
    );
    page = history.requestEarlier;
    send = submission.actions.composerSubmit;
    publish = setItems;
    return [...history.items, ...submission.transcriptPendingPromptItems].map((row) =>
      React.createElement('p', { key: row.id }, row.text)
    );
  }
  const main = document.querySelector('main');
  const root = createRoot(main);
  try {
    await act(async () => root.render(React.createElement(Pane)));
    await act(async () => page());
    await act(async () => {
      void send('new prompt', { id: 'sent' });
    });
    assert.match(main.textContent, /new prompt/);
    await act(async () =>
      older.resolve({ items: [{ id: 'b', text: 'earlier reply' }], hasOlder: false, hasNewer: true })
    );
    await act(async () =>
      publish([...live, { id: 'sent', kind: 'user', text: 'new prompt' }, { id: 'reply', text: 'new reply' }])
    );
    assert.deepEqual(
      [...main.querySelectorAll('p')].map((p) => p.textContent),
      ['latest reply', 'new prompt', 'new reply']
    );
    await act(async () => host.resolve(true));
  } finally {
    await act(async () => root.unmount());
    restore();
  }
});
