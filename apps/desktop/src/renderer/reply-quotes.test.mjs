import assert from 'node:assert/strict';
import test, { beforeEach } from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';
import {
  addReplyQuote,
  consumeReplyQuotes,
  draftWithReplyQuotes,
  MAX_REPLY_QUOTES,
  removeReplyQuote,
  replyQuotesFor,
  resetReplyQuotes,
  selectionMenuPosition,
  splitLeadingQuotes,
} from './reply-quotes.ts';

beforeEach(resetReplyQuotes);

test('a quoted passage leads the sent draft, every line of it marked', () => {
  assert.equal(draftWithReplyQuotes(['one\ntwo'], ' why? '), '> one\n> two\n\nwhy?');
  assert.equal(draftWithReplyQuotes(['one', 'two'], ''), '> one\n\n> two');
  assert.equal(draftWithReplyQuotes([], ' typed '), ' typed ');
});

test('a sent message gives back the passages it quoted and the text after them', () => {
  const sent = draftWithReplyQuotes(['one\ntwo', 'three'], 'why?\n> not a quote');
  assert.deepEqual(splitLeadingQuotes(sent), { quotes: ['one\ntwo', 'three'], rest: 'why?\n> not a quote' });
  assert.deepEqual(splitLeadingQuotes('plain\n> later'), { quotes: [], rest: 'plain\n> later' });
});

test('a passage with blank lines stays one quote, its indented lines as they were', () => {
  addReplyQuote('s1', '  first\n\n  second  \n');
  assert.deepEqual(replyQuotesFor('s1'), ['first\n  second']);
  assert.deepEqual(splitLeadingQuotes(draftWithReplyQuotes(replyQuotesFor('s1'), 'q')).quotes, ['first\n  second']);
});

test('a refused send restores the quote as a block unless its session was deleted; acceptance consumes it', async () => {
  const { restore, document } = installTestDom(null, {
    html: '<!doctype html><html><body><div id="root"></div></body></html>',
    jsdom: { url: 'https://mixdog.test/' },
    expose: ['Element', 'HTMLElement', 'Node', 'Event', 'CustomEvent'],
  });
  try {
    const { createRoot } = await import('react-dom/client');
    const { useComposerSubmission } = await import('./use-composer-submission.ts');
    const { forgetComposerScope, takeRejectedComposerSubmissionRecoveries } = await import('./composer-draft.ts');
    const sent = [];
    let accept = () => false;
    let send;
    function Harness() {
      ({ send } = useComposerSubmission({
        turnBusy: false,
        commandBusy: false,
        recoveryScope: 'quote-scope',
        sessionId: 's1',
        textarea: { current: { value: 'why?' } },
        draftRef: { current: 'why?' },
        attachmentsRef: { current: [] },
        pendingLoads: { current: 0 },
        transitioningRef: { current: false },
        composingRef: { current: false },
        submittingRef: { current: false },
        submissionRetryRef: { current: null },
        mountedRef: { current: true },
        historyNavigation: { current: { index: -1, seed: '' } },
        setDraft() {},
        setSubmitting() {},
        setSubmissionRecoveryVersion() {},
        clearNotice() {},
        setAttachmentError() {},
        removeAttachments() {},
        mergeRestoredAttachments: (_restored, text) => text,
        restoredAttachments: (_value, text) => ({ attachments: [], text }),
        executeSlash: async () => false,
        rememberPrompt() {},
        submit: async (content) => {
          sent.push(content);
          return accept();
        },
        abort: async () => ({}),
      }));
      return null;
    }
    const root = createRoot(document.getElementById('root'));
    await act(async () => root.render(React.createElement(Harness)));
    addReplyQuote('s1', 'the passage');
    await act(async () => {
      await send('', 'form-submit');
    });
    assert.deepEqual(sent, ['> the passage\n\nwhy?']);
    assert.deepEqual(replyQuotesFor('s1'), ['the passage']);
    assert.deepEqual(
      takeRejectedComposerSubmissionRecoveries('quote-scope').map((recovery) => recovery.text),
      ['why?']
    );
    accept = () => true;
    await act(async () => {
      await send('', 'form-submit');
    });
    assert.deepEqual(sent, ['> the passage\n\nwhy?', '> the passage\n\nwhy?']);
    assert.deepEqual(replyQuotesFor('s1'), []);
    addReplyQuote('s1', 'in flight');
    accept = () => {
      forgetComposerScope('s1');
      return false;
    };
    await act(async () => {
      await send('', 'form-submit');
    });
    assert.equal(sent[2], '> in flight\n\nwhy?');
    assert.deepEqual(replyQuotesFor('s1'), []);
    assert.deepEqual(takeRejectedComposerSubmissionRecoveries('quote-scope'), []);
    await act(async () => root.unmount());
  } finally {
    restore();
  }
});

test('quotes are kept per session, once each, up to the limit', () => {
  assert.equal(addReplyQuote('s1', 'a'), true);
  assert.equal(addReplyQuote('s1', 'a'), true);
  assert.equal(addReplyQuote('s1', '   '), false);
  assert.deepEqual(replyQuotesFor('s1'), ['a']);
  assert.deepEqual(replyQuotesFor('s2'), []);
  for (let index = 1; index < MAX_REPLY_QUOTES; index += 1) addReplyQuote('s1', `q${index}`);
  assert.equal(addReplyQuote('s1', 'one too many'), false);
  assert.equal(replyQuotesFor('s1').length, MAX_REPLY_QUOTES);
});

test('sending drops the quotes it carried and keeps one added meanwhile', () => {
  addReplyQuote('s1', 'a');
  addReplyQuote('s1', 'b');
  const sent = replyQuotesFor('s1');
  addReplyQuote('s1', 'late');
  consumeReplyQuotes('s1', sent);
  assert.deepEqual(replyQuotesFor('s1'), ['late']);
  removeReplyQuote('s1', 0);
  assert.deepEqual(replyQuotesFor('s1'), []);
});

test('the selection menu sits over the first line, inside the viewport', () => {
  const menu = { width: 200, height: 40 };
  const view = { width: 400, height: 800 };
  const line = (left, right, top) => ({ left, right, top, bottom: top + 20 });
  assert.deepEqual(selectionMenuPosition([line(100, 300, 300), line(20, 80, 320)], menu, view, false), {
    left: 100,
    top: 252,
  });
  // A selection at the right edge keeps the menu on screen; one at the top puts it underneath.
  assert.deepEqual(selectionMenuPosition([line(360, 400, 10)], menu, view, false), { left: 192, top: 38 });
});

test('on a phone the menu sits under the last line, clear of the system copy menu', () => {
  const menu = { width: 200, height: 40 };
  const view = { width: 400, height: 800 };
  const line = (left, right, top) => ({ left, right, top, bottom: top + 20 });
  assert.deepEqual(selectionMenuPosition([line(100, 300, 300), line(20, 80, 320)], menu, view, true), {
    left: 8,
    top: 348,
  });
  // No room underneath: it goes above the last line instead of off screen.
  assert.equal(selectionMenuPosition([line(100, 300, 770)], menu, view, true).top, 722);
});
