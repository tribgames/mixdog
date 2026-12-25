// A live reply's work for each delivery goes with the text the delivery adds, counted in characters read (no timing),
// and a text its source rewrote starts over.
import test from 'node:test';
import assert from 'node:assert/strict';

import React, { act } from 'react';

import { finishDocument, LiveMarkdownDocument } from './markdown-document';
import { MarkdownResponse } from './MarkdownResponse';
import { installTestDom } from './test-support/test-dom.mjs';
import {
  preloadSyncMarkdownParser,
  SYNC_MARKDOWN_PARSE_MAX_UTF16_UNITS,
  syncMarkdownParser,
} from './markdown-worker-client';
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

test('an open block the chunker finds rewritten, the blocks before it kept, shows its new text, not what showed of the old', async () => {
  await preloadSyncMarkdownParser();
  const doc = liveDocument();
  doc.update('First paragraph.\n\nOpen tail words here');
  assert.ok(pagesText(doc.current()).includes('Open tail words here'));
  const shown = pagesText(doc.update('First paragraph.\n\nOther'));
  assert.ok(shown.includes('First paragraph.') && shown.includes('Other'), shown);
  assert.ok(!shown.includes('Open tail'), shown);
});

/** The units of `page`, in order. */
const unitsIn = (page) => page.items.flatMap((item) => ('items' in item ? unitsIn(item) : [item]));

test('a finished reply keeps the node of each block whose final parse shows it the same', async () => {
  await preloadSyncMarkdownParser();
  const doc = liveDocument();
  const text = 'First paragraph.\n\n- one\n- two\n\nSecond **bold** words.\n\nThe last words';
  doc.update(text);
  const shown = doc.current();
  const before = new Map(unitsIn(shown).map((unit) => [unit.slotKey ?? unit.key, unit.node]));
  const finished = unitsIn(finishDocument(shown, syncMarkdownParser()(text), text.length));
  const kept = finished.filter((unit) => unit.node && before.get(unit.slotKey ?? unit.key) === unit.node);
  assert.deepEqual(
    kept.map((unit) => textOf(unit.node).trim()),
    finished.filter((unit) => unit.node?.type === 'element').map((unit) => textOf(unit.node).trim()),
    'every block the final parse shows alike keeps its node'
  );
});

test('a long open paragraph growing a few characters a frame parses about what was added, not the whole block each time', async () => {
  await preloadSyncMarkdownParser();
  const parse = syncMarkdownParser();
  let parsed = 0;
  const doc = liveDocument(() => (text) => {
    parsed += text.length;
    return parse(text);
  });
  let text = 'Intro.\n\n';
  while (text.length < 3_000) text += 'Words of a **long** paragraph that keeps on going. ';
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

test('an open code block under the live-parse cap, its parse lagging, reads per delivery about what the delivery adds', async () => {
  await preloadSyncMarkdownParser();
  const doc = liveDocument();
  doc.update(fence(40));
  doc.flush();
  const deliveries = Array.from({ length: 300 }, (_, index) => fence(240 + 5 * index));
  assert.ok(deliveries[0].length > SYNC_MARKDOWN_PARSE_MAX_UTF16_UNITS, 'it parses off the main thread');
  assert.ok(deliveries.at(-1).length < 64 * 1024, 'under the live-parse cap');
  doc.update(deliveries[0]);
  doc.flush();
  const added = deliveries.at(-1).length - deliveries[0].length;
  const work = countCharacterWork();
  for (const text of deliveries.slice(1)) {
    doc.update(text);
    doc.flush();
  }
  const read = work.stop();
  assert.ok(read < 10 * added, `read ${read} characters for ${added} added`);
});

test('a code block grown from its parse past the live-parse cap, then rewritten inside, shows and copies the new code', async (t) => {
  const { root, document } = installTestDom(t, { rootId: 'root' });
  await preloadSyncMarkdownParser();
  const render = (text, rewrites) =>
    act(async () => root.render(React.createElement(MarkdownResponse, { text, rewrites, streaming: true })));
  await render(fence(40), 0);
  const long = fence(2_000);
  assert.ok(long.length > 64 * 1024, 'past the live-parse cap, the code block grows from its parse');
  await render(long, 0);
  const rewritten = long.replace('const value1000 = 1000;', 'const VALUE1000 = 1000;');
  assert.equal(rewritten.slice(0, 128), long.slice(0, 128), 'its opening fence where it was');
  await render(rewritten, 1);
  const shown = document.querySelector('.markdown pre')?.textContent ?? '';
  assert.ok(shown.includes('const VALUE1000 = 1000;'), 'the rewritten line shows');
  assert.ok(!shown.includes('const value1000 = 1000;'), 'the line it replaced does not');
  let copied = '';
  Object.defineProperty(globalThis.navigator, 'clipboard', {
    configurable: true,
    value: { writeText: async (value) => (copied = value) },
  });
  await act(async () => document.querySelector('.markdown-code-copy')?.click());
  assert.equal(copied, rewritten.slice('```js\n'.length, -1), 'and its copy control copies it');
});

/** The characters a visible streamed reply's render reads per delivery when it first shows with a code block of `lines`
 *  lines already past the live-parse cap (no parse to grow from), growing a line at a time; and what Copy code copies. */
async function coldCodeBlockRenders(t, lines) {
  const { root, document } = installTestDom(t, { rootId: 'root' });
  await preloadSyncMarkdownParser();
  const render = (text) =>
    act(async () => root.render(React.createElement(MarkdownResponse, { text, streaming: true })));
  const deliveries = Array.from({ length: 41 }, (_, index) => `${fence(lines + index)}`);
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

test('a reply first shown with an open code block past the live-parse cap renders per delivery alike however long it is', async (t) => {
  let shorter;
  let longer;
  await t.test('1,900 lines', async (each) => {
    shorter = await coldCodeBlockRenders(each, 1_900);
  });
  await t.test('3,800 lines', async (each) => {
    longer = await coldCodeBlockRenders(each, 3_800);
  });
  assert.ok(
    longer.perDelivery < 1.25 * shorter.perDelivery,
    `${Math.round(longer.perDelivery)} characters read per delivery at 3,800 lines, ${Math.round(shorter.perDelivery)} at 1,900`
  );
  assert.equal(longer.copied, longer.last.slice('```js\n'.length, -1));
});

/** What a visible streamed reply's render reads per delivery while a code block of one line (minified JSON), `length`
 *  characters past the live-parse cap, grows a few characters at a time. */
async function longLineRenders(t, length) {
  const { root } = installTestDom(t, { rootId: 'root' });
  await preloadSyncMarkdownParser();
  const json = Array.from({ length: Math.ceil(length / 12) + 200 }, (_, index) => `"k${index}":${index},`).join('');
  const render = (text) =>
    act(async () => root.render(React.createElement(MarkdownResponse, { text, streaming: true })));
  await render(`\`\`\`json\n{${json.slice(0, 400)}`);
  await render(`\`\`\`json\n{${json.slice(0, length)}`);
  let read = 0;
  for (let index = 1; index <= 40; index += 1) {
    const text = `\`\`\`json\n{${json.slice(0, length + 37 * index)}`;
    const work = countCharacterWork();
    await render(text);
    read += work.stop();
  }
  return read / 40;
}

test('a code block of one long line growing past the live-parse cap renders per delivery alike however long the line is', async (t) => {
  let shorter;
  let longer;
  await t.test('80k', async (each) => {
    shorter = await longLineRenders(each, 80_000);
  });
  await t.test('240k', async (each) => {
    longer = await longLineRenders(each, 240_000);
  });
  assert.ok(
    longer < 1.25 * shorter,
    `${Math.round(longer)} read per delivery on a line of 240k, ${Math.round(shorter)} on one of 80k`
  );
  // Mostly React's own per-element work for the block's parsed part, the same at any length.
  assert.ok(longer < 60_000, `${Math.round(longer)} read per delivery`);
});
