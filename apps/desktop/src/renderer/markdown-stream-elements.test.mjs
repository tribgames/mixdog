// A streamed block's elements: what a parse leaves as it was renders no more, and what shows is the same as if every
// element were made again.
import { renderCount, resetRenderCount } from './test-support/react-render-count.mjs';
import test from 'node:test';
import assert from 'node:assert/strict';

import React, { act } from 'react';
import { createRoot } from 'react-dom/client';

import { parseMarkdownToHast } from './markdown-ast';
import { markdownComponents } from './markdown-components';
import { MarkdownDocumentView } from './MarkdownDocumentView';
import { markdownElements } from './markdown-held-elements';
import { StreamFadeTimeline } from './markdown-stream-fade';
import { preloadMarkdownMath, preloadSyncMarkdownParser } from './markdown-worker-client';
import { heldLiveDocument } from './test-support/live-markdown-reveal.mjs';
import { STREAMED_REPLIES } from './test-support/streamed-replies.mjs';
import { assertStreamedAlike, streamedClock } from './test-support/streamed-twins.mjs';
import { installTestDom } from './test-support/test-dom.mjs';

const NoCopy = () => null;
const ROWS = {
  list: { head: '', row: (n) => `- item ${n} changes \`file${n}.ts\`, see [the **docs**](https://e.co/${n})\n` },
  table: {
    head: '| file | change |\n| --- | ---: |\n',
    row: (n) => `| file${n} | [change ${n}](https://e.co/${n}) |\n`,
  },
  paragraph: { head: '', row: (n) => `Sentence ${n} has **bold**, [a link](https://e.co/${n}) and \`code\`. ` },
};

/** How many of the block's own components (its links and cells) each delivery of a few characters, one every 40ms, renders
 *  in an open block of `rows` rows. */
async function rendersPerDelivery(clock, { head, row }, rows, fading) {
  const text = (count) => `Intro.\n\n${head}${Array.from({ length: count }, (_, n) => row(n)).join('')}`;
  const from = text(rows).length;
  const whole = text(rows + 4);
  const { doc, pending, answer } = heldLiveDocument();
  const root = createRoot(document.body.appendChild(document.createElement('div')));
  const timeline = fading ? new StreamFadeTimeline(whole.slice(0, from)) : null;
  const show = async (delivered) => {
    const pass = timeline?.read(delivered, clock.now());
    await act(async () =>
      root.render(
        React.createElement(MarkdownDocumentView, { root: doc.current(), fadeTimeline: timeline, copyControl: NoCopy })
      )
    );
    timeline?.commit(pass);
  };
  const deliver = async (delivered) => {
    doc.update(delivered);
    await show(delivered);
    doc.flush();
    while (pending.length > 0) {
      await answer(pending[0]);
      await show(delivered);
    }
    await clock.pass(40);
  };
  for (let at = 200; at < from; at += 200) await deliver(whole.slice(0, at));
  for (let at = from; at < from + 24; at += 8) await deliver(whole.slice(0, at));
  resetRenderCount();
  let deliveries = 0;
  for (let at = from + 24; at < whole.length; at += 8) {
    await deliver(whole.slice(0, at));
    deliveries += 1;
  }
  const { MarkdownLink = 0, MarkdownTableCell = 0 } = renderCount().names;
  await act(async () => root.unmount());
  doc.retire();
  return (MarkdownLink + MarkdownTableCell) / deliveries;
}

test('a delivery to an open list, table or paragraph renders what it adds, however long the block is', async (t) => {
  installTestDom(t);
  await preloadSyncMarkdownParser();
  const clock = streamedClock(t);
  for (const [name, block] of Object.entries(ROWS)) {
    for (const fading of [false, true]) {
      const short = await rendersPerDelivery(clock, block, 24, fading);
      const long = await rendersPerDelivery(clock, block, 72, fading);
      const label = `${name}${fading ? ', fading in' : ''}: ${long.toFixed(1)} renders at 72 rows, ${short.toFixed(1)} at 24`;
      t.diagnostic(label);
      assert.ok(long < short + 1, label);
      assert.ok(long < 12, label);
    }
  }
});

/** Replies whose elements change after they showed, one for each way they do. */
const CHANGED_LATER = {
  'code blocks in list items':
    '1. a\n\n   ```js\n   one();\n   ```\n\n2. b\n\n   ```sh\n   two\n   ```\n\n   ```\n   three\n   ```\n\nEnd.',
  'a room that names its members':
    'Ask @Ada and @Bob.\n\n- @Ada does **this**, then @Ada again\n- @Bob waits\n\nEnd @Ada',
  'links and task lists':
    '- [ ] open `one`\n- [x] done [two](https://e.co/2 "Two")\n- [ ] three <https://e.co>\n  - [x] nested src/app.ts\n\nEnd',
  'a nested list that turns loose': '- a\n  - b\n    - c\n  - d\n- e\n\n- f\n\nEnd',
  'a table whose alignment arrives late':
    '| a | b | c |\n| --- | :-: | ---: |\n| 1 | **2** | `3` |\n| [4](https://e.co) | \\| | 6 |\n\nEnd',
  'a quote and a list whose reference and table columns are told late':
    '> See [guide][g].\n>\n> [g]: /guide/a\n>\n> | a | b |\n> | - | -: |\n> | 1 | 2 |\n\n- [x y][y]\n\n  [y]: https://e.co "Two"\n\nEnd',
  'text that turns into a heading, a rule and a table':
    'Title *one*\n===\n\nTitle two\n---\n\nnot a rule\n\n---\n\n| x |\n| - |\n| y |',
  'a paragraph that turns into a list': '1 apple\n1. apple\n2. pear **ripe**\n10) other\n\n+ plus\n+ more',
  'quotes and escapes over lines':
    '> a \\* b\n> **c\n> d** `e`\n> - f\n>   g\n\n\\# no heading &amp; more\\\nbreak  \nend',
};

test('a streamed reply shows at every step what it shows with every element made again, wrappers and fade times included', async (t) => {
  installTestDom(t);
  await preloadSyncMarkdownParser();
  await preloadMarkdownMath();
  const clock = streamedClock(t);
  const cutsOf = (text, step) => [...Array(Math.ceil(text.length / step) - 1).keys()].map((n) => (n + 1) * step);
  for (const [label, text] of Object.entries({ ...STREAMED_REPLIES, ...CHANGED_LATER })) {
    const names = label.startsWith('a room') ? ['Ada', 'Bob'] : null;
    const steps = label in CHANGED_LATER ? [3, 1] : [11, 7];
    await assertStreamedAlike(clock, { label, text, cuts: cutsOf(text, steps[0]), fading: false, names });
    await assertStreamedAlike(clock, { label, text, cuts: cutsOf(text, steps[1]), fading: true, names });
  }
});

/** The first place the element trees `left` and `right` differ (null: none). */
function difference(left, right, at = 'root') {
  if (Array.isArray(left) && Array.isArray(right) && left.length === right.length) {
    for (const [index, child] of left.entries()) {
      const found = difference(child, right[index], `${at}[${index}]`);
      if (found) return found;
    }
    return null;
  }
  if (!React.isValidElement(left) || !React.isValidElement(right)) return Object.is(left, right) ? null : at;
  if (left.type !== right.type || left.key !== right.key) return `${at} <${left.key}>`;
  const names = Object.keys(left.props);
  if (names.join() !== Object.keys(right.props).join()) return `${at} <${left.key}> ${names}`;
  for (const name of names) {
    if (name === 'style') assert.deepEqual(left.props.style, right.props.style);
    else {
      const found = difference(left.props[name], right.props[name], `${at} <${left.key}> ${name}`);
      if (found) return found;
    }
  }
  return null;
}

test('a held element is told its key and its code block its place as if made now, whatever changes before it', () => {
  const components = markdownComponents(NoCopy);
  const item = (body) => parseMarkdownToHast(body).children[0].children.find((node) => node.type === 'element');
  const code = (name) => item(`- ${name}\n\n  \`\`\`js\n  ${name}();\n  \`\`\``);
  const [one, two, three] = ['one', 'two', 'three'].map(code);
  const plain = item('- plain [link](https://e.co)');
  const twice = item('- both\n\n  ```js\n  a();\n  ```\n\n  ```js\n  b();\n  ```');
  const paragraph = parseMarkdownToHast('A **paragraph**.').children[0];
  const held = new WeakMap();
  const list = (...children) => ({ type: 'element', tagName: 'ul', properties: {}, children });
  for (const [index, children] of [
    [list(one, two)],
    [list(one, two, three)],
    [list(plain, one, two, three)],
    [list(twice, two, plain, one)],
    [paragraph, list(twice, two, three, plain)],
    [list(three), paragraph, list(two, one), paragraph],
    [list(three), paragraph, list(two, one), paragraph],
  ].entries()) {
    const root = { type: 'root', children };
    const made = markdownElements(root, components, 'unit', held);
    assert.equal(difference(made, markdownElements(root, components, 'unit', null)), null, `step ${index}`);
  }
});
