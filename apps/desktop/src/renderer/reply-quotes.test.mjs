import assert from 'node:assert/strict';
import test, { beforeEach } from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';
import {
  addReplyQuote,
  consumeReplyQuotes,
  removeReplyQuote,
  replyQuotesFor,
  resetReplyQuotes,
} from './reply-quotes.ts';

beforeEach(resetReplyQuotes);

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
