import test from 'node:test';
import assert from 'node:assert/strict';
import { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';
import { preloadSyncMarkdownParser, SYNC_MARKDOWN_PARSE_BUDGET_MS } from './markdown-worker-client';
import {
  assertKept,
  heldLiveDocument,
  lettersOf,
  lettersShown,
  owedLetters,
  shownOf,
  shownTextOf,
  viewOf,
} from './test-support/live-markdown-reveal.mjs';
import { ANSWERS, generatedReplies, seededRandom } from './test-support/streamed-replies.mjs';

test('a live reply keeps all it showed and shows all it was delivered after every delivery and every parse answer, held, delayed or out of order', async (t) => {
  const { root, document } = installTestDom(t, { rootId: 'root' });
  await preloadSyncMarkdownParser();
  // Every third run each main-thread parse takes longer than its budget: text such a page has no time for in a frame
  // shows with the worker's answer.
  // The clock moves only as the test says: no other parse runs past its budget, however busy the machine.
  // A plain replacement, not t.mock: a mock keeps a record of every call.
  let lag = 0;
  const now = performance.now;
  performance.now = () => lag;
  t.after(() => {
    performance.now = now;
  });
  const strategies = Object.keys(ANSWERS);
  let run = 0;
  for (const reply of generatedReplies()) {
    for (let turn = 0; turn < (reply.turns ?? strategies.length); turn += 1) {
      run += 1;
      const answers = strategies[run % strategies.length];
      const strategy = `${answers}${run % 3 ? '' : ', slow'}`;
      const random = seededRandom(run);
      const live = heldLiveDocument(run % 3 ? undefined : () => (lag += SYNC_MARKDOWN_PARSE_BUDGET_MS + 1));
      const text = `${reply.lead}${reply.rest}`;
      const cuts = [Math.floor(reply.lead.length / 3), Math.floor((2 * reply.lead.length) / 3), reply.lead.length];
      for (let at = reply.lead.length; at < text.length; ) {
        at = Math.min(text.length, at + 1 + Math.floor(random() * 9));
        cuts.push(at);
      }
      let delivered = '';
      let owed = '';
      let source = '';
      let before = [];
      const check = (when) => {
        const label = `${reply.label} (${strategy}), ${when} of …${JSON.stringify(delivered.slice(-60))}`;
        const shown = shownOf(document.getElementById('root'));
        assertKept(before, shown, label);
        before = shown;
        const chars = shownTextOf(shown);
        const at = lettersShown(owed, chars);
        if (run % 3 === 0 && at < owed.length && live.pending.length > 0) return;
        assert.equal(
          at,
          owed.length,
          `${label}: shows …${owed.slice(Math.max(0, at - 30), at)}| but not ${owed.slice(at, at + 30)}… ` +
            `of …${JSON.stringify(delivered.slice(-80))}`
        );
        const letters = lettersOf(chars);
        assert.equal(lettersShown(letters, source), letters.length, `${label}: shows letters it was not delivered`);
      };
      const show = () => act(async () => root.render(viewOf(`run-${run}`, live.doc.current())));
      const answer = async (entry, when) => {
        if (!live.pending.includes(entry)) return;
        await live.answer(entry);
        await show();
        check(when);
      };
      for (const cut of cuts) {
        delivered = text.slice(0, cut);
        owed = owedLetters(delivered);
        source = lettersOf(delivered);
        live.doc.update(delivered);
        await show();
        live.doc.flush();
        check(`delivered ${cut}`);
        for (const entry of ANSWERS[answers](live.pending, random)) await answer(entry, `answer after ${cut}`);
      }
      while (live.pending.length > 0) {
        await answer(live.pending[Math.floor(random() * live.pending.length)], 'answer after the end');
      }
      live.doc.retire();
    }
  }
  await act(async () => root.render(null));
});
