// A live reply's work for each delivery goes with the text the delivery adds, counted in characters read (no timing),
// and a text its source rewrote starts over.
import test from 'node:test';
import assert from 'node:assert/strict';

import React, { act } from 'react';

import { LiveMarkdownDocument } from './markdown-document';
import { MarkdownResponse } from './MarkdownResponse';
import { installTestDom } from './test-support/test-dom.mjs';
import { preloadSyncMarkdownParser, syncMarkdownParser } from './markdown-worker-client';
import { drawnBudget } from './test-support/live-markdown-reveal.mjs';
import { countCharacterWork } from './test-support/character-work.mjs';

const never = () => new Promise(() => {});
/** A live reply whose every delivery comes in a frame of its own, its parses off the render never landing. */
function liveDocument(sync = syncMarkdownParser) {
  const { budget, frame } = drawnBudget();
  const doc = new LiveMarkdownDocument(() => {}, { block: never, open: never, sync, budget });
  const update = doc.update.bind(doc);
  doc.update = (text) => {
    frame();
    return update(text);
  };
  return doc;
}

const textOf = (node) => (node.type === 'text' ? String(node.value ?? '') : (node.children ?? []).map(textOf).join(''));
/** The text the pages show: each unit's parse, or its text while that waits. */
const pagesText = (page) =>
  page.items
    .map((item) => ('items' in item ? pagesText(item) : item.node ? textOf(item.node) : (item.text ?? '')))
    .join('');

const LINES = Array.from({ length: 4_000 }, (_, index) => `const value${index} = ${index}; // line ${index}`);
const fence = (count) => `\`\`\`js\n${LINES.slice(0, count).join('\n')}\n`;

test('a long open paragraph growing a few characters a frame parses about what was added, not the whole block each time', async (t) => {
  // The budget's frames are drawn here, so the time parses take of them is the test's too: a stall of the machine is none.
  t.mock.method(performance, 'now', () => 0);
  await preloadSyncMarkdownParser();
  const parse = syncMarkdownParser();
  let parsed = 0;
  const doc = liveDocument(() => (text) => {
    parsed += text.length;
    return parse(text);
  });
  let text = 'Intro.\n\n';
  while (text.length < 3_000) text += 'Words of a **long** paragraph that keeps on going. ';
  // A first parse compiles the parser and alone outlasts the frame's parse budget.
  parse(text);
  doc.update(text);
  parsed = 0;
  const deliveries = 200;
  for (let index = 0; index < deliveries; index += 1) {
    text += index % 2 ? 'more ' : 'word ';
    doc.update(text);
  }
  assert.ok(parsed / deliveries < 600, `${Math.round(parsed / deliveries)} characters parsed per delivery`);
  const shown = pagesText(doc.current());
  assert.ok(shown.includes(`going. ${'word more '.repeat(100).trimEnd()}`), `all of it shows: ${shown.slice(-80)}`);
  assert.ok(!shown.includes('**'), 'its emphasis shows parsed, not as markers');
});

/** The characters a visible streamed reply's render reads per delivery while a code block of `lines` lines past the
 *  live-parse cap grows a line at a time; and what its Copy code control copies at the end. */
async function codeBlockRenders(t, lines) {
  const { root, document } = installTestDom(t, { rootId: 'root' });
  await preloadSyncMarkdownParser();
  const render = (text) =>
    act(async () => root.render(React.createElement(MarkdownResponse, { text, streaming: true })));
  await render(fence(40));
  const deliveries = Array.from(
    { length: 41 },
    (_, index) => `${fence(lines)}${LINES.slice(lines, lines + index).join('\n')}`
  );
  assert.ok(deliveries[0].length > 64 * 1024, 'past the live-parse cap');
  await render(deliveries[0]);
  let read = 0;
  for (const text of deliveries.slice(1)) {
    const work = countCharacterWork();
    await render(text);
    read += work.stop();
  }
  let copied = '';
  Object.defineProperty(globalThis.navigator, 'clipboard', {
    configurable: true,
    value: { writeText: async (value) => (copied = value) },
  });
  await act(async () => document.querySelector('.markdown-code-copy')?.click());
  return { perDelivery: read / (deliveries.length - 1), copied, last: deliveries.at(-1) };
}

test('a visible code block growing past the live-parse cap renders per delivery alike however long it is, and copies all its lines', async (t) => {
  let shorter;
  let longer;
  await t.test('1,900 lines', async (each) => {
    shorter = await codeBlockRenders(each, 1_900);
  });
  await t.test('3,800 lines', async (each) => {
    longer = await codeBlockRenders(each, 3_800);
  });
  assert.ok(
    longer.perDelivery < 1.25 * shorter.perDelivery,
    `${Math.round(longer.perDelivery)} characters read per delivery at 3,800 lines, ${Math.round(shorter.perDelivery)} at 1,900`
  );
  assert.ok(longer.perDelivery < 20_000, `${Math.round(longer.perDelivery)} characters read per delivery`);
  assert.equal(longer.copied, longer.last.slice('```js\n'.length));
});
