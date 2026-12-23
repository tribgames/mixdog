import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';
import { waitFor } from './test-support/wait-for.mjs';

installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { pretendToBeVisual: true },
  expose: ['HTMLElement', 'MutationObserver', 'navigator', 'requestAnimationFrame', 'cancelAnimationFrame'],
});
const { TranscriptRow } = await import('./transcript-row.tsx');
const { MarkdownSessionContext } = await import('./MarkdownLink.tsx');
const { subscribeSyncMarkdownParser, syncMarkdownParser, syncMarkdownParserLoad } = await import(
  './markdown-worker-client.ts'
);
const { STREAM_FADE_DURATION_MS } = await import('./markdown-stream-fade.ts');

test('a reply ending before the parser loaded keeps streaming, then ends with its tail in that commit, fading in', async (t) => {
  // One clock for the reveal's frames, the fades and the timers that end them.
  let now = performance.now();
  t.mock.method(performance, 'now', () => now);
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const frames = new Map();
  let handles = 0;
  t.mock.method(globalThis, 'requestAnimationFrame', (run) => {
    handles += 1;
    frames.set(handles, run);
    return handles;
  });
  t.mock.method(globalThis, 'cancelAnimationFrame', (handle) => frames.delete(handle));
  const nextFrame = () => {
    now += 16;
    t.mock.timers.tick(16);
    for (const [handle, run] of [...frames]) if (frames.delete(handle)) run(now);
  };
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  const row = (text, streaming) =>
    React.createElement(
      MarkdownSessionContext.Provider,
      { value: 'cold' },
      React.createElement(TranscriptRow, {
        item: { id: 'r1', kind: 'assistant', text, streaming },
        revealKey: 'cold:r1',
        paced: true,
      })
    );
  const full = `Intro ${'word '.repeat(1000)}end`;
  const article = () => host.querySelector('.message.assistant');
  const shown = () => host.querySelector('.markdown')?.textContent ?? '';
  // Every committed state from the end on: whether the row presents as ended
  // (no longer `aria-live="off"`), and whether its tail had shown. The commit
  // that shows the tail tells its fade: a timer unwraps it once it is over.
  const states = [];
  let tailFade;
  const observer = new MutationObserver(() => {
    const tail = shown().endsWith('end');
    states.push({ ended: article()?.getAttribute('aria-live') !== 'off', tail });
    if (!tail || tailFade) return;
    const word = [...host.querySelectorAll('[data-stream-fade]')].at(-1);
    tailFade = {
      text: word?.textContent,
      ms: word?.style.getPropertyValue('--mx-fade-ms'),
      delay: Number.parseInt(word?.style.getPropertyValue('--mx-fade-delay'), 10),
    };
  });
  // Streams, then ends, with no turn between: the parser's import, started
  // as the row mounted, has not resolved.
  assert.equal(syncMarkdownParserLoad(), 'idle', 'nothing has asked for the parser yet');
  act(() => root.render(row('Intro ', true)));
  assert.equal(syncMarkdownParserLoad(), 'pending', 'the row asked for the parser as it mounted');
  observer.observe(host, { subtree: true, childList: true, attributes: true, characterData: true });
  act(() => root.render(row(full, false)));
  assert.equal(syncMarkdownParser(), null, 'the reply ended before the parser loaded');
  assert.equal(article().getAttribute('aria-live'), 'off', 'still in its streaming presentation');
  // The row's own import lands; the test only listens for it.
  await act(
    () =>
      new Promise((resolve) => {
        const stop = subscribeSyncMarkdownParser(() => {
          stop();
          resolve();
        });
      })
  );
  await waitFor(() => states.some((state) => state.ended), nextFrame);
  observer.disconnect();
  assert.deepEqual(
    states.filter((state) => state.ended && !state.tail),
    [],
    'no commit of the ended reply without its tail'
  );
  assert.match(tailFade.text, /word word[\s\S]*end$/);
  assert.equal(tailFade.ms, `${STREAM_FADE_DURATION_MS}ms`);
  // The fade is stamped as the ending render runs: on the test's clock it starts in the commit that shows it.
  assert.ok(tailFade.delay <= 0 && tailFade.delay > -50, `its fade starts as it shows (${tailFade.delay} ms)`);
  await act(async () => root.unmount());
});
