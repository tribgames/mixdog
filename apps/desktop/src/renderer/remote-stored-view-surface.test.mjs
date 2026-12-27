// A phone's cold start over its stored last view (remote-stored-view.ts), on the screen: the cover, the connection's line, and
// the conversation as the PC's state takes the stored one's place.
import assert from 'node:assert/strict';
import test from 'node:test';
import { act } from 'react';
import { installPhonePaneDom } from './test-support/phone-pane-dom.mjs';

const SESSION = 'stored-session';
const message = (index) => ({
  id: `m${index}`,
  kind: index % 2 ? 'assistant' : 'user',
  text: `message number ${index} end`,
});
const range = (from, to) => Array.from({ length: to - from }, (_, index) => message(from + index));

/** The conversation's pane on a phone that starts over the stored `rows`. */
async function startOver(t, rows) {
  const pane = await installPhonePaneDom(t);
  const { clearRemoteConnectionState, markStoredViewShown, setRemoteConnectionState } = await import(
    './remote-connection-state.ts'
  );
  const { voidReaderPlace } = await import('./transcript-list-reader-place.ts');
  await (await import('./markdown-body-loader.ts')).preloadMarkdownBody();
  const reads = [];
  const read = (name) => (id) => {
    reads.push([name, id]);
    return new Promise(() => {});
  };
  pane.dom.window.mixdogDesktop = {
    prefetchSession: read('prefetchSession'),
    loadEarlierTranscript: read('loadEarlierTranscript'),
    moveTranscriptWindow: read('moveTranscriptWindow'),
  };
  t.after(() => {
    delete pane.dom.window.mixdogDesktop;
    voidReaderPlace(undefined, SESSION);
    clearRemoteConnectionState();
  });
  const doc = pane.dom.window.document;
  const apply = (frameSource, items, more = {}) =>
    act(async () =>
      pane.defaultSessionLaneStore.apply({
        sessionId: SESSION,
        frameSource,
        snapshot: { sessionId: SESSION, items, transcriptHistory: 'older', transcriptHasOlder: true, ...more },
      })
    );
  await act(async () => {
    setRemoteConnectionState('connecting');
    markStoredViewShown();
  });
  await apply('replay', rows, { transcriptPreview: true, transcriptStored: true });
  await act(async () => pane.root.render(pane.element(SESSION)));
  const log = () => doc.querySelector('.transcript');
  const blanks = [];
  const settle = async () => {
    for (let round = 0; round < 20; round += 1) {
      await act(async () => {
        await new Promise((resolve) => setImmediate(resolve));
        for (const [id, callback] of [...pane.frames]) {
          pane.frames.delete(id);
          callback(performance.now());
        }
      });
      if (!log()?.querySelector('.transcript-virtual-row') || log().style.visibility === 'hidden') blanks.push(round);
    }
  };
  await settle();
  return {
    log,
    reads,
    settle,
    blanks,
    composer: () => doc.querySelector('.composer textarea, .composer [contenteditable]'),
    covered: () => Boolean(doc.querySelector('.pane-surface-cover')),
    shown: () => [...log().textContent.matchAll(/message number (\d+) end/gu)].map(([, index]) => Number(index)),
    /** Where a message's row stands in the viewport. */
    top: (index) =>
      [...doc.querySelectorAll('.transcript-virtual-row')]
        .find((row) => row.textContent.includes(`message number ${index} end`))
        ?.getBoundingClientRect().top,
    scrollTo: (top) =>
      act(async () => {
        log().dispatchEvent(new pane.dom.window.WheelEvent('wheel', { deltaY: -120, bubbles: true }));
        log().scrollTop = top;
        log().dispatchEvent(new pane.dom.window.Event('scroll'));
      }),
    atEnd: () => log().scrollTop + log().clientHeight >= log().scrollHeight - 1,
    live: async (items, more = {}) => {
      await act(async () => setRemoteConnectionState('connected'));
      await apply('live', items, { transcriptGeneration: 'g1', ...more });
      await settle();
    },
  };
}

test('the stored conversation is readable at once, reads nothing, and the PC’s state takes its place with no blank and no double row', async (t) => {
  const p = await startOver(t, range(0, 8));
  assert.equal(p.covered(), false);
  assert.ok(p.shown().includes(7), 'its end');
  assert.equal(p.atEnd(), true);
  assert.deepEqual(p.reads, [], 'nothing is asked for over a stored view');
  const composer = p.composer();
  assert.ok(composer, 'a draft may be typed');

  p.blanks.length = 0;
  await p.live(range(0, 10));
  assert.deepEqual(p.blanks, [], 'no blank frame');
  assert.equal(p.covered(), false);
  const shown = p.shown();
  assert.equal(new Set(shown).size, shown.length, 'no double rows');
  assert.ok(shown.includes(9));
  assert.equal(p.atEnd(), true, 'the end is followed');
  assert.equal(p.composer(), composer, 'the draft’s own composer stays');
});

test('a reader in the stored rows stays on their row when the PC’s state arrives', async (t) => {
  const p = await startOver(t, range(0, 8));
  await p.scrollTo(1_200);
  await p.settle();
  const reading = p.shown().find((index) => (p.top(index) ?? -1) >= 0);
  const before = p.top(reading);
  await p.live(range(0, 10));
  assert.ok(Math.abs(p.top(reading) - before) <= 1, `message ${reading}: ${before} → ${p.top(reading)}`);
  assert.equal(p.atEnd(), false);
});
