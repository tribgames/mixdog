import assert from 'node:assert/strict';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { finishDocument } from '../markdown-document';
import { MarkdownDocumentView } from '../MarkdownDocumentView';
import { MarkdownMentionNamesContext } from '../markdown-mentions';
import { StreamFadeTimeline } from '../markdown-stream-fade';
import { syncMarkdownParser } from '../markdown-worker-client';
import { heldLiveDocument } from './live-markdown-reveal.mjs';

/** A parse no element of which is alike in the parse before: each carries the number of its parse, in a property and in
 *  `jumps` (which no element has), so a comparison that forgot either still tells them apart. */
const stamping = () => {
  let parses = 0;
  const stamped = (node, parse) => ({
    ...node,
    ...(node.type === 'element'
      ? { jumps: [0, parse], properties: { ...node.properties, dataStamp: parse } }
      : undefined),
    ...(node.children ? { children: node.children.map((child) => stamped(child, parse)) } : undefined),
  });
  return (root) => {
    parses += 1;
    return stamped(root, parses);
  };
};
const htmlOf = (host) => host.innerHTML.replace(/ data-stamp="\d+"/g, '');

/** Asserts the same HTML, telling where it first differs. */
function assertSameHtml(html, expected, when) {
  if (html === expected) return;
  let at = 0;
  while (html[at] === expected[at]) at += 1;
  const from = (text) => text.slice(Math.max(0, at - 60), at + 160);
  assert.equal(from(html), from(expected), when);
}

/** Shows the code it would copy: a control left with an old block's text differs. */
const CopyControl = ({ value, label, className }) =>
  React.createElement('button', { type: 'button', className, 'aria-label': label, 'data-copy': value.text() });

/** What `element` shows when it mounts now. */
async function mountedHtml(element) {
  const host = document.createElement('div');
  const root = createRoot(host);
  await act(async () => root.render(element));
  const html = host.innerHTML;
  await act(async () => root.unmount());
  return html;
}

/** A clock for a streamed reply's fades: `performance.now` reads it, and `pass` moves it and the timers
 *  (mocked) together. */
export function streamedClock(t) {
  let at = 1_000;
  const now = performance.now;
  performance.now = () => at;
  t.mock.timers.enable({ apis: ['setTimeout'] });
  t.after(() => {
    performance.now = now;
  });
  return {
    now: () => at,
    pass: (ms) =>
      act(async () => {
        at += ms;
        t.mock.timers.tick(ms);
      }),
  };
}

/** Streams `text`, cut at each of `cuts`, to a live reply as the app shows it and to its twin, which shares no element
 *  with the parse before and so makes and renders all of the open block again at each parse. After every delivery and
 *  every answer (`answers`: which of the pending parses answer) both show the same HTML, wrappers and fade times
 *  included, and without fades (`fading`) also what the same pages show when mounted then. They end alike too, once
 *  their fades did: a finished reply keeps the wrappers of what its last parse shows the same, which none of the twin's
 *  is. `names`: those of the room. */
export async function assertStreamedAlike(
  clock,
  { label, text, cuts, fading, names = null, answers = (pending) => pending.slice() }
) {
  const twins = [heldLiveDocument(), heldLiveDocument(undefined, stamping())].map((live) => {
    const host = document.body.appendChild(document.createElement('div'));
    return { live, host, root: createRoot(host), timeline: fading ? new StreamFadeTimeline() : null };
  });
  const [shown, twin] = twins;
  const view = (pages, timeline) =>
    React.createElement(
      MarkdownMentionNamesContext.Provider,
      { value: names },
      React.createElement(MarkdownDocumentView, { root: pages, fadeTimeline: timeline, copyControl: CopyControl })
    );
  let delivered = '';
  const show = async (pagesOf, when) => {
    const passes = twins.map(({ timeline }) => timeline?.read(delivered, clock.now()));
    await act(async () => {
      for (const { live, root, timeline } of twins) root.render(view(pagesOf(live.doc), timeline));
    });
    for (const [index, { timeline }] of twins.entries()) timeline?.commit(passes[index]);
    if (when === 'ended' && fading) return;
    const where = `${label}, ${when} of …${JSON.stringify(delivered.slice(-60))}`;
    assertSameHtml(htmlOf(shown.host), htmlOf(twin.host), where);
    if (!fading) assertSameHtml(htmlOf(shown.host), await mountedHtml(view(pagesOf(shown.live.doc), null)), where);
  };
  const current = (doc) => doc.current();
  for (const cut of cuts) {
    delivered = text.slice(0, cut);
    for (const { live } of twins) live.doc.update(delivered);
    await show(current, `delivered ${cut}`);
    for (const { live } of twins) live.doc.flush();
    const pending = [shown.live.pending, twin.live.pending];
    assert.deepEqual(
      pending[0].map((entry) => entry.text),
      pending[1].map((entry) => entry.text)
    );
    for (const entry of answers(shown.live.pending)) {
      const at = shown.live.pending.indexOf(entry);
      if (at < 0) continue;
      const other = twin.live.pending[at];
      await shown.live.answer(entry);
      await twin.live.answer(other);
      await show(current, `answer after ${cut}`);
    }
    await clock.pass(40);
    assertSameHtml(htmlOf(shown.host), htmlOf(twin.host), `${label}, 40ms after ${cut}`);
  }
  const whole = syncMarkdownParser()(text);
  const finished = new Map(twins.map(({ live }) => [live.doc, finishDocument(live.doc.current(), whole, text.length)]));
  await show((doc) => finished.get(doc), 'ended');
  await clock.pass(1_000);
  assertSameHtml(htmlOf(shown.host), htmlOf(twin.host), `${label}, its fades ended`);
  for (const { live, root, host } of twins) {
    await act(async () => root.unmount());
    host.remove();
    live.doc.retire();
  }
}
