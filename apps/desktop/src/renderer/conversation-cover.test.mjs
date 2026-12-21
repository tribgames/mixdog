import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { flushSync } from 'react-dom';
import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null, {
  html: '<!doctype html><html data-mixdog-mobile-tabs><body></body></html>',
  jsdom: { pretendToBeVisual: true },
  expose: ['HTMLElement', 'navigator'],
});
const { coverConversation } = await import('./conversation-cover.ts');
const { PaneKeyContext } = await import('./pane-key-context.ts');
const { useClock } = await import('./use-clock.ts');
const { useTranscriptTextReveal } = await import('./use-transcript-text-reveal.ts');

const FRAME_MS = 16;
const covered = () => document.documentElement.hasAttribute('data-mixdog-conversation-covered');

/** One clock for `Date`, `performance.now`, timers and test-dom's animation frames. */
function installClock(t) {
  let now = 10_000;
  t.mock.method(performance, 'now', () => now);
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval', 'Date'] });
  return async (ms) => {
    for (let at = 0; at < ms; at += 1) {
      now += 1;
      await act(async () => t.mock.timers.tick(1));
    }
  };
}

/** An opaque sheet over the whole screen, whose own animations are the ones `moving` holds. */
function sheet(t) {
  const element = document.createElement('div');
  element.style.background = 'rgb(17, 17, 19)';
  element.getBoundingClientRect = () => new window.DOMRect(0, 0, window.innerWidth, window.innerHeight);
  document.body.append(element);
  t.after(() => element.remove());
  const moving = new Set();
  element.getAnimations = () => [...moving];
  return {
    element,
    /** An entrance running on the sheet; the returned call ends it. */
    slide() {
      let end;
      const animation = { playState: 'running', finished: new Promise((resolve) => (end = resolve)) };
      moving.add(animation);
      return async () => {
        moving.delete(animation);
        await act(async () => end());
      };
    },
  };
}

/** `Probe` inside a pane's conversation and again outside every pane. */
async function mount(t, Probe, props) {
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  t.after(() => act(async () => root.unmount()));
  const render = (next) =>
    act(async () =>
      root.render([
        React.createElement(
          PaneKeyContext.Provider,
          { key: 'pane', value: 'pane-1' },
          React.createElement(Probe, { ...next, id: 'in-pane' })
        ),
        React.createElement(Probe, { ...next, key: 'dock', id: 'in-dock' }),
      ])
    );
  await render(props);
  return { render, inPane: () => host.children[0].textContent, inDock: () => host.children[1].textContent };
}

test('a sheet covers from the end of its entrance, and no longer once a drag paints it or it is released', async (t) => {
  const advance = installClock(t);
  const { element, slide } = sheet(t);
  const arrive = slide();
  const release = coverConversation(element);
  await advance(10 * FRAME_MS);
  assert.equal(covered(), false, 'sliding in: the conversation still shows beside it');
  await arrive();
  await advance(FRAME_MS);
  assert.equal(covered(), true, 'at rest');

  element.setAttribute('data-drawer-live', 'drag');
  await Promise.resolve();
  assert.equal(covered(), false, 'the finger moves it: uncovered before the next frame');
  await advance(4 * FRAME_MS);
  assert.equal(covered(), false, 'and stays so while the drag paints it');
  const back = slide();
  element.removeAttribute('data-drawer-live');
  await advance(4 * FRAME_MS);
  assert.equal(covered(), false, 'let go, it still glides back');
  await back();
  await advance(FRAME_MS);
  assert.equal(covered(), true, 'back at rest');

  release();
  assert.equal(covered(), false, 'closed: at once');
  await advance(4 * FRAME_MS);
  assert.equal(covered(), false);
});

test('a sheet closed during its entrance never covers', async (t) => {
  const advance = installClock(t);
  const { element, slide } = sheet(t);
  const arrive = slide();
  const release = coverConversation(element);
  await advance(2 * FRAME_MS);
  release();
  await arrive();
  await advance(4 * FRAME_MS);
  assert.equal(covered(), false);
});

test('a sheet the look turns translucent, or the screen outgrows, covers no longer; opaque and full again, it does', async (t) => {
  const advance = installClock(t);
  const { element } = sheet(t);
  const root = document.documentElement;
  const release = coverConversation(element);
  t.after(() => {
    release();
    root.removeAttribute('data-mixdog-skin');
  });
  await advance(2 * FRAME_MS);
  assert.equal(covered(), true);

  element.style.background = 'rgba(17, 17, 19, 0.6)';
  root.setAttribute('data-mixdog-skin', 'aurora');
  await advance(2 * FRAME_MS);
  assert.equal(covered(), false, 'a skin whose plate lets the conversation through');
  element.style.background = 'rgb(17, 17, 19)';
  element.setAttribute('data-overlay', 'true');
  await advance(2 * FRAME_MS);
  assert.equal(covered(), true, "the skin's floating form is opaque");
  element.setAttribute('data-overlay', 'false');
  await Promise.resolve();
  assert.equal(covered(), false, 'its form changes: read anew, uncovered before the next frame');
  await advance(2 * FRAME_MS);
  assert.equal(covered(), true);

  const full = element.getBoundingClientRect;
  element.getBoundingClientRect = () => new window.DOMRect(0, 0, window.innerWidth, window.innerHeight - 300);
  window.dispatchEvent(new window.Event('resize'));
  await advance(2 * FRAME_MS);
  assert.equal(covered(), false, 'the conversation shows below it');
  element.getBoundingClientRect = full;
  window.dispatchEvent(new window.Event('resize'));
  await advance(2 * FRAME_MS);
  assert.equal(covered(), true);
  release();
  assert.equal(covered(), false);
});

test('the conversation stays covered until the last of two sheets goes', async (t) => {
  const advance = installClock(t);
  const under = coverConversation(sheet(t).element);
  const over = coverConversation(sheet(t).element);
  await advance(FRAME_MS);
  under();
  assert.equal(covered(), true);
  over();
  assert.equal(covered(), false);
});

test("a covered conversation's clock stops, the sheet's own runs, and uncovered it is right in that same render", async (t) => {
  const advance = installClock(t);
  const start = Date.now();
  const view = await mount(t, () => React.createElement('p', null, String(useClock(true) - start)));
  await advance(1000);
  assert.deepEqual([view.inPane(), view.inDock()], ['1000', '1000']);
  const release = coverConversation(sheet(t).element);
  await advance(3000);
  assert.deepEqual([view.inPane(), view.inDock()], ['1000', '4000'], 'only the covered one stops');
  await advance(500);
  // No timer and no frame runs between the release and this read.
  flushSync(release);
  assert.equal(view.inPane(), '4500', 'shown again: the present time');
  await advance(1000);
  assert.ok(Number(view.inPane()) >= 5000, 'and it ticks on');
});

test("a covered conversation's text reveals every 100 ms, the sheet's own every frame; uncovered, every frame again", async (t) => {
  const advance = installClock(t);
  const words = (count) => Array.from({ length: count }, (_, at) => `w${String(at).padStart(3, '0')} `).join('');
  const Probe = ({ id, text }) =>
    React.createElement(
      'p',
      null,
      useTranscriptTextReveal({ key: `cover-${id}`, text, streaming: true, paced: true }).text
    );
  const view = await mount(t, Probe, { text: 'Hi ' });
  const release = coverConversation(sheet(t).element);
  await advance(3 * FRAME_MS);
  await view.render({ text: `Hi ${words(100)}` });
  const reveals = async (read, count) => {
    let grew = 0;
    for (let frame = 0; frame < count; frame += 1) {
      const before = read().length;
      await advance(FRAME_MS);
      if (read().length > before) grew += 1;
    }
    return grew;
  };
  const pane = view.inPane().length;
  const inPane = await reveals(view.inPane, 12);
  assert.ok(inPane <= 2, `at most every 100 ms over 192 ms: ${inPane}`);
  assert.ok(view.inPane().length > pane, 'it keeps revealing');
  await view.render({ text: `Hi ${words(300)}` });
  assert.equal(await reveals(view.inDock, 5), 5, 'the sheet itself is in view: every frame');
  const waiting = view.inPane().length;
  assert.ok(waiting < `Hi ${words(300)}`.length, `text still waits: ${waiting}`);
  flushSync(release);
  assert.ok(view.inPane().length > waiting, 'the release itself reveals what the tick owed');
  await view.render({ text: `Hi ${words(600)}` });
  assert.equal(await reveals(view.inPane, 6), 6, 'and every frame reveals again');
});
