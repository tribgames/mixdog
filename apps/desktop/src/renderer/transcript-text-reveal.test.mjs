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
const { preloadMarkdownBody } = await import('./markdown-body-loader.ts');
const { preloadSyncMarkdownParser } = await import('./markdown-worker-client.ts');
await preloadMarkdownBody();
await preloadSyncMarkdownParser();

let activeMockTimers = null;
const sleep = async (ms) => {
  if (!activeMockTimers) {
    await new Promise((resolve) => setTimeout(resolve, ms));
    return;
  }
  await new Promise((resolve) => setImmediate(resolve));
  if (ms > 0) activeMockTimers.tick(ms);
  await new Promise((resolve) => setImmediate(resolve));
};
const BIG = '이어지는 긴 문단입니다. '.repeat(60);

/** Wait for the markdown tree of the painted text. */
async function parsed(host) {
  for (let i = 0; i < 400 && host.querySelector('[data-transcript-pending]'); i += 1) {
    await act(async () => sleep(5));
  }
  assert.equal(host.querySelector('[data-transcript-pending]'), null, 'the markdown parse landed');
}

/** A pane: the session's rows inside its MarkdownSessionContext. */
async function mountPane(session, rows) {
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  const render = async (next) => {
    await act(async () =>
      root.render(
        React.createElement(
          MarkdownSessionContext.Provider,
          { value: session },
          next.map((props) => React.createElement(TranscriptRow, { key: String(props.item.id), ...props }))
        )
      )
    );
    await parsed(host);
  };
  await render(rows);
  return { host, render, cleanup: () => act(async () => root.unmount()) };
}

const prompt = (id) => ({ item: { id, kind: 'user', text: '질문' } });
/** A live reply of the coding transcript (`paced`), or of agent chat. */
const live = (session, id, text, streaming = true, paced = true) => ({
  item: { id, kind: 'assistant', text, streaming },
  revealKey: `${session}:${id}`,
  paced,
});

/** A manual clock for the reveal's steps and the fade placement. */
function installClock(t) {
  let clock = performance.now();
  t.mock.method(performance, 'now', () => clock);
  t.mock.timers.enable({ apis: ['setTimeout'] });
  activeMockTimers = t.mock.timers;
  t.after(() => {
    activeMockTimers = null;
    t.mock.timers.reset();
  });
  return (ms) => {
    clock += ms;
  };
}

const fading = (host) => [...host.querySelectorAll('[data-stream-fade]')];
const painted = (host) => (host.querySelectorAll('.message.assistant .markdown')[0]?.textContent ?? '').length;

async function pane(t, session) {
  const tick = installClock(t);
  const view = await mountPane(session, [prompt('u1')]);
  return { view, tick };
}

/** Advance the clock `ms`, then let the animation frames and timers run. */
async function step(view, tick, ms) {
  tick(ms);
  await act(async () => sleep(40));
  await parsed(view.host);
}

test('coding: a part that ended while no row showed it shows whole when its row mounts again', async (t) => {
  const { view, tick } = await pane(t, 'away');
  const full = `Hi ${'word '.repeat(40)}`;
  await view.render([prompt('u1'), live('away', 'a1', 'Hi ')]);
  await view.render([prompt('u1'), live('away', 'a1', full)]);
  assert.ok(painted(view.host) < full.trim().length, 'streaming, it paces');
  // The pane leaves the session: the row unmounts with text still waiting, and the part ends meanwhile.
  await view.render([prompt('u1')]);
  tick(80);
  await view.render([prompt('u1'), live('away', 'a1', `${full}away`, false)]);
  assert.equal(view.host.querySelector('.markdown').textContent, `${full}away`, 'all of it on its first frame back');
  await view.cleanup();
});

test('coding: text shown when a hidden tab returns shows at once, unfaded', async (t) => {
  const { view, tick } = await pane(t, 'hidden');
  const full = `Hi ${'word '.repeat(40)}`;
  await view.render([prompt('u1'), live('hidden', 'v1', 'Hi ')]);
  await step(view, tick, 5);
  await view.render([prompt('u1'), live('hidden', 'v1', full)]);
  assert.ok(painted(view.host) < full.trim().length);
  let hidden = true;
  Object.defineProperty(document, 'hidden', { configurable: true, get: () => hidden });
  t.after(() => delete document.hidden);
  tick(5000);
  hidden = false;
  await act(async () => document.dispatchEvent(new window.Event('visibilitychange')));
  await parsed(view.host);
  assert.equal(view.host.querySelector('.markdown').textContent, full.trim(), 'all of it shows');
  assert.deepEqual(
    fading(view.host).filter((phrase) => /word/.test(phrase.textContent)),
    [],
    'what showed on return is not faded in'
  );
  await view.cleanup();
});

test('a mounted live row keeps revealing when more than 64 other live rows are recorded', async (t) => {
  const { view, tick } = await pane(t, 'evict');
  await view.render([prompt('u1'), live('evict', 'e1', 'Hi')]);
  const others = await mountPane(
    'evict-others',
    Array.from({ length: 70 }, (_, index) => live('evict-others', `o${index}`, `다른 답 ${index}`))
  );
  const full = `Hi ${BIG}`;
  await view.render([prompt('u1'), live('evict', 'e1', full)]);
  for (let i = 0; i < 40 && painted(view.host) < full.trim().length; i += 1) await step(view, tick, 200);
  assert.equal(view.host.querySelector('.markdown').textContent, full.trim(), 'the reveal reached the end');
  await others.cleanup();
  await view.cleanup();
});
