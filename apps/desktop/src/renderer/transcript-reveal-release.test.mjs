import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { pretendToBeVisual: true },
  expose: ['HTMLElement', 'MutationObserver', 'navigator'],
});
const { TranscriptRow } = await import('./transcript-row.tsx');
const { MarkdownSessionContext } = await import('./MarkdownLink.tsx');
const { transcriptRevealHeld } = await import('./use-transcript-text-reveal.ts');
const { STREAM_FADE_DURATION_MS, streamFadeTimeline } = await import('./markdown-stream-fade.ts');
const { preloadMarkdownBody } = await import('./markdown-body-loader.ts');
const { preloadSyncMarkdownParser } = await import('./markdown-worker-client.ts');
await preloadMarkdownBody();
await preloadSyncMarkdownParser();

let timers = null;
const sleep = async (ms) => {
  await new Promise((resolve) => setImmediate(resolve));
  if (ms > 0) timers.tick(ms);
  await new Promise((resolve) => setImmediate(resolve));
};

async function parsed(host) {
  for (let i = 0; i < 400 && host.querySelector('[data-transcript-pending]'); i += 1) {
    await act(async () => sleep(5));
  }
  assert.equal(host.querySelector('[data-transcript-pending]'), null, 'the markdown parse landed');
}

/** A pane of `session` on a manual clock. */
async function pane(t, session) {
  let clock = performance.now();
  t.mock.method(performance, 'now', () => clock);
  t.mock.timers.enable({ apis: ['setTimeout'] });
  timers = t.mock.timers;
  t.after(() => {
    timers = null;
    t.mock.timers.reset();
  });
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  t.after(() => act(async () => root.unmount()));
  const render = async (rows) => {
    await act(async () =>
      root.render(
        React.createElement(
          MarkdownSessionContext.Provider,
          { value: session },
          rows.map((props) => React.createElement(TranscriptRow, { key: String(props.item.id), ...props }))
        )
      )
    );
    await parsed(host);
  };
  /** `ms` later, with the frames and timers due by then run. */
  const step = async (ms) => {
    clock += ms;
    await act(async () => sleep(40));
    await parsed(host);
  };
  return { host, render, step, key: (id) => `${session}:${id}` };
}

const prompt = { item: { id: 'u1', kind: 'user', text: '질문' } };
const reply = (session, id, text, streaming = true) => ({
  item: { id, kind: 'assistant', text, streaming },
  revealKey: `${session}:${id}`,
  paced: true,
});
const text = (index) => `Reply ${index}: ${'word '.repeat(40)}`;
const settled = (host) =>
  [...host.querySelectorAll('.message.assistant')].every((row) => row.classList.contains('settled'));

test('finished, cancelled and failed replies hold no reveal and no fade once they settled', async (t) => {
  const view = await pane(t, 'release');
  const rows = [prompt];
  const ids = [];
  const ending = [
    // Finished: the settled reply replaces the stream with what it streamed.
    (id, sent) => reply('release', id, sent, false),
    // Cancelled: the reply stops where it was, text still waiting to reveal.
    (id, sent) => reply('release', id, sent.slice(0, 30), false),
    // Failed: the stream ends with more than reached the row.
    (id, sent) => reply('release', id, `${sent}and then it failed`, false),
  ];
  for (let index = 0; index < 9; index += 1) {
    const id = `r${index}`;
    ids.push(id);
    const sent = text(index);
    await view.render([...rows, reply('release', id, 'Reply ')]);
    await view.render([...rows, reply('release', id, sent)]);
    await view.step(80);
    const ended = ending[index % 3](id, sent);
    rows.push(ended);
    await view.render(rows);
    for (let frame = 0; frame < 30 && !settled(view.host); frame += 1) await view.step(16);
    await view.step(STREAM_FADE_DURATION_MS);
    assert.ok(settled(view.host), `reply ${index} settled`);
  }
  assert.deepEqual(transcriptRevealHeld(), { entries: 0, characters: 0 }, 'no reveal outlives its reply');
  for (const id of ids) assert.equal(streamFadeTimeline(view.key(id), false), null, `no fade timeline for ${id}`);
});

test('a reply that ends while the document is hidden lets its reveal go at once', async (t) => {
  let hidden = false;
  Object.defineProperty(document, 'hidden', { configurable: true, get: () => hidden });
  t.after(() => delete document.hidden);
  const view = await pane(t, 'hidden');
  await view.render([prompt, reply('hidden', 'h1', 'Reply ')]);
  await view.render([prompt, reply('hidden', 'h1', text(0))]);
  hidden = true;
  await act(async () => document.dispatchEvent(new window.Event('visibilitychange')));
  await view.render([prompt, reply('hidden', 'h1', text(0), false)]);
  assert.equal(view.host.querySelector('.markdown').textContent, text(0).trim(), 'all of it');
  assert.deepEqual(transcriptRevealHeld(), { entries: 0, characters: 0 });
});

test('a live row that unmounts keeps no text and no fade timeline; mounted again, nothing it showed fades again', async (t) => {
  const view = await pane(t, 'remount');
  const held = transcriptRevealHeld().entries;
  await view.render([prompt, reply('remount', 'm1', 'Reply ')]);
  await view.render([prompt, reply('remount', 'm1', text(0))]);
  await view.step(60);
  const shown = view.host.querySelector('.markdown').textContent;
  assert.ok(view.host.querySelector('[data-stream-fade]'), 'its words fade in');
  await view.render([prompt]);
  assert.deepEqual(
    transcriptRevealHeld(),
    { entries: held, characters: 0 },
    'the unmounted row holds no reveal, only its mark'
  );
  assert.equal(streamFadeTimeline(view.key('m1'), false), null, 'nor a fade timeline');
  await view.render([prompt, reply('remount', 'm1', text(0))]);
  assert.equal(view.host.querySelector('.markdown').textContent, shown, 'what showed shows again, nothing more');
  assert.deepEqual([...view.host.querySelectorAll('[data-stream-fade]')], [], 'and does not fade in again');
  await view.step(16);
  const more = view.host.querySelector('.markdown').textContent;
  assert.ok(more.length > shown.length, 'the reveal goes on');
  const fadingNow = [...view.host.querySelectorAll('[data-stream-fade]')].map((node) => node.textContent).join('');
  assert.ok(
    fadingNow.length > 0 && fadingNow.length <= more.length - shown.length,
    `only new text fades (${fadingNow})`
  );
});

test('a row whose fades ended follows its timeline no more, before it renders again', async (t) => {
  const view = await pane(t, 'follow');
  await view.render([prompt, reply('follow', 'w1', 'Reply ')]);
  await view.render([prompt, reply('follow', 'w1', text(0))]);
  await view.step(60);
  const timeline = streamFadeTimeline(view.key('w1'), false);
  assert.ok(timeline, 'a streaming row has a fade timeline');
  await view.render([prompt, reply('follow', 'w1', text(0), false)]);
  for (let frame = 0; frame < 30 && !settled(view.host); frame += 1) await view.step(16);
  await view.step(STREAM_FADE_DURATION_MS);
  assert.ok(settled(view.host), 'settled once its fades ended');
  assert.equal(timeline.listeners.size, 0, 'nothing follows the timeline');
  assert.equal(streamFadeTimeline(view.key('w1'), false), null);
});

test('a short reply that settled and was let go, its row mounted again settled, fades nothing it showed when it streams on', async (t) => {
  const view = await pane(t, 'again');
  // An earlier test's live row, unmounted, still keeps how far it showed (no text).
  const before = transcriptRevealHeld();
  const first = 'A short reply.';
  await view.render([prompt, reply('again', 'g1', first)]);
  for (let frame = 0; frame < 30; frame += 1) await view.step(16);
  await view.render([prompt, reply('again', 'g1', first, false)]);
  await view.step(STREAM_FADE_DURATION_MS + 50);
  assert.ok(settled(view.host), 'settled');
  assert.deepEqual(transcriptRevealHeld(), { entries: before.entries, characters: 0 }, 'its reveal was let go');
  await view.render([prompt]);
  await view.render([prompt, reply('again', 'g1', first, false)]);
  await view.render([prompt, reply('again', 'g1', `${first} And more words follow it now.`)]);
  const fading = [...view.host.querySelectorAll('[data-stream-fade]')].map((node) => node.textContent).join('');
  assert.ok(!fading.includes('short'), `what showed does not fade in again (${fading})`);
  assert.ok(view.host.querySelector('.markdown').textContent.startsWith(first), 'and still shows');
});
