// Long replies past the main-thread parse bound: what a streamed reply shows with the elements it holds is what it shows
// with every element made again, however its parses answer.
import test from 'node:test';

import { preloadSyncMarkdownParser } from './markdown-worker-client';
import { ANSWERS, generatedReplies, seededRandom } from './test-support/streamed-replies.mjs';
import { assertStreamedAlike, streamedClock } from './test-support/streamed-twins.mjs';
import { installTestDom } from './test-support/test-dom.mjs';

test('a long streamed reply shows at every step what it shows with every element made again, its parses held, delayed or out of order', async (t) => {
  installTestDom(t);
  await preloadSyncMarkdownParser();
  const clock = streamedClock(t);
  const strategies = Object.keys(ANSWERS);
  for (const [run, { label, lead, rest }] of generatedReplies().entries()) {
    const random = seededRandom(run + 1);
    const text = `${lead}${rest}`;
    const cuts = [Math.floor(lead.length / 3), Math.floor((2 * lead.length) / 3), lead.length];
    while (cuts.at(-1) < text.length)
      cuts.push(Math.min(text.length, cuts.at(-1) + 1 + Math.floor(random() * (rest.length > 200 ? 40 : 12))));
    for (const fading of [false, true]) {
      const strategy = strategies[(run + (fading ? 1 : 0)) % strategies.length];
      await assertStreamedAlike(clock, {
        label: `${label} (${strategy}${fading ? ', fading' : ''})`,
        text,
        cuts,
        fading,
        answers: (pending) => ANSWERS[strategy](pending, random),
      });
    }
  }
});
