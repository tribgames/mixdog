import test from 'node:test';
import assert from 'node:assert/strict';
import { isMarkdownPage } from './markdown-document';
import { preloadSyncMarkdownParser, SYNC_MARKDOWN_PARSE_BUDGET_MS } from './markdown-worker-client';
import { parseMarkdownToHast } from './markdown-ast';
import { healStreamingMarkdownTail } from './streaming-markdown';
import { drawnBudget, heldLiveDocument } from './test-support/live-markdown-reveal.mjs';

// What a live reply once painted as formatted stays so while the parse of its longer text is out, whichever parses in
// the render run past their time budget and so stop there. The clock is the test's: a parse costs what the test says.

const raw = String.raw;
const SOURCES = {
  link: 'See [the docs](https://example.org/help) next, and [more](https://example.org/more "Title") end',
  'link to a path': raw`See [t](C:\a\.b) next my\_var and **bold** end`,
  'link in brackets': 'See **[the docs](https://example.org/a_(b))** next words',
  emphasis: 'Some **bold words** and *soft ones* and ~~old~~ then text',
  'inline code': 'Run `npm test` and then `npm run build` to end',
  image: 'See ![a chart](https://example.org/chart.png) next words and `code`',
  'code block': 'Intro:\n```js\nconst a = 1;\nlet b;\n```\nthen **bold** text',
  list: '- one\n- two **bold** and `code`\n  - nested [l](https://example.org) x\n- three',
  'numbered list': '1. one\n2. two **bold**\n3. three\n',
  'code block in a list': '- one\n\n  ```js\n  const a = 1;\n  ```\n- two **bold** end',
  table: '| A | B |\n|---|---|\n| one **x** | two |\n| [l](https://example.org) | `four` |\n',
  quote: '> quoted **bold** text\n> more [l](https://example.org) x',
  heading: '## Title with `code` and **bold**\nand text',
};
/** Elements a reader sees as formatting. */
const FORMATS = new Set(
  'a strong em del code pre li blockquote h1 h2 h3 table td th img mx-local-image hr input'.split(' ')
);

/** Those that draw with no text in them. */
const DRAWN_EMPTY = new Set(['li', 'blockquote', 'img', 'mx-local-image', 'hr', 'input']);

/** The letters `node` shows; `placed`: without those shown as written, which may be Markdown yet to go. */
const lettersIn = (node, placed) => {
  if (node.type === 'text') return (String(node.value).match(/[\p{L}\p{N}]/gu) ?? []).join('');
  if (placed && node.properties?.className?.includes('markdown-source')) return '';
  return (node.children ?? []).map((child) => lettersIn(child, placed)).join('');
};

/** Each formatted element `page` shows, by tag and place in the reply. */
function formatsOf(page, into = new Map()) {
  const walk = (node, base) => {
    if (node.type !== 'element') return;
    if (FORMATS.has(node.tagName) && node.offset !== undefined && (DRAWN_EMPTY.has(node.tagName) || lettersIn(node))) {
      into.set(`${node.tagName}@${base + node.offset}`, node);
    }
    for (const child of node.children ?? []) walk(child, base);
  };
  for (const item of page.items) {
    if (isMarkdownPage(item)) formatsOf(item, into);
    else if (item.node) walk(item.node, item.base);
  }
  return into;
}

/** Streams `source` a character at a time from the one before `from`, where `slow` parses in a row start to take longer
 *  than their budget, the worker answering `late` deliveries behind (never: Infinity). What was formatted and went is
 *  added to `lost`. */
async function stream(source, { from, slow, late, clock, lost }) {
  let end = 0;
  let left = slow;
  const live = heldLiveDocument(() => {
    if (end >= from && left-- > 0) clock.now += SYNC_MARKDOWN_PARSE_BUDGET_MS + 1;
  });
  const asked = new Map();
  let before = new Map();
  let painted = 0;
  const check = (when) => {
    const shown = formatsOf(live.doc.current());
    painted += shown.size;
    for (const [place, node] of before) {
      const was = lettersIn(node, true);
      const now = shown.get(place);
      if (now && lettersIn(now).startsWith(was)) continue;
      const at = source.slice(Math.max(0, end - 20), end);
      lost.push(`${slow} slow from ${from}: ${place} ${JSON.stringify(was)} went at ${when} of …${at}`);
    }
    before = shown;
  };
  for (end = Math.max(1, from - 1); end <= source.length; end += 1) {
    live.doc.update(source.slice(0, end));
    live.doc.flush();
    check('the delivery');
    for (const entry of live.pending) if (!asked.has(entry)) asked.set(entry, end);
    for (const [entry, at] of asked) {
      if (end - at < late || !live.pending.includes(entry)) continue;
      await live.answer(entry);
      check('an answer');
    }
  }
  live.doc.retire();
  return painted;
}

for (const [kind, source] of Object.entries(SOURCES)) {
  test(`${kind}: streamed a character at a time, no slow parse and no late answer takes its formatting back`, async (t) => {
    await preloadSyncMarkdownParser();
    const clock = { now: 0 };
    t.mock.method(performance, 'now', () => clock.now);
    const lost = [];
    const never = Number.POSITIVE_INFINITY;
    let painted = await stream(source, { from: 1, slow: 0, late: never, clock, lost });
    for (let from = 1; from <= source.length; from += 1) {
      for (const slow of [2, never]) painted += await stream(source, { from, slow, late: never, clock, lost });
      if (from % 8 === 1) painted += await stream(source, { from, slow: never, late: 3, clock, lost });
    }
    assert.ok(painted > 0, 'formatting shows');
    assert.deepEqual(lost.slice(0, 5), [], `${lost.length} times`);
  });
}

test('a link whose destination cannot be parsed yet waits for it alone: what follows it shows at once', async (t) => {
  await preloadSyncMarkdownParser();
  let now = 0;
  t.mock.method(performance, 'now', () => now);
  const shows = (source) => {
    let end = 0;
    const live = heldLiveDocument(() => {
      // The label's last two characters: the page parses nothing of what comes after.
      if (end >= source.indexOf(']') - 1) now += SYNC_MARKDOWN_PARSE_BUDGET_MS + 1;
    });
    for (end = 1; end <= source.length; end += 1) live.doc.update(source.slice(0, end));
    const text = (page) =>
      page.items
        .map((item) => (isMarkdownPage(item) ? text(item) : item.node ? textIn(item.node) : item.text))
        .join('');
    const shown = text(live.doc.current());
    live.doc.retire();
    return shown;
  };
  const textIn = (node) => (node.type === 'text' ? node.value : (node.children ?? []).map(textIn).join(''));
  assert.equal(shows('See [docs](https://example.org/a_(b)'), 'See docs', 'the destination waits');
  assert.equal(shows('See [docs](https://example.org/a_(b)) next'), 'See docs next');
  assert.equal(shows('See [docs](<https://example.org/a b> "A title") next'), 'See docs next');
  assert.equal(shows(raw`See [docs](C:\a\.b) next`), 'See docs next');
  // No link: its brackets and parentheses are the reply's text.
  assert.equal(shows('See [docs](one two) next'), 'See [docs](one two) next');
});

const words = (count, from) =>
  Array.from({ length: count }, (_, at) => `word${from + at}${at % 6 === 5 ? ' **bold**' : ''}`).join(' ');
const tableOf = (rows) =>
  `| Name | What | How |\n|---|---|---|\n${Array.from({ length: rows }, (_, at) => `| row${at} | ${words(3, at)} | \`code${at}\` |\n`).join('')}`;
const listOf = (items) =>
  Array.from(
    { length: items },
    (_, at) =>
      `- item${at} ${words(3, at)}\n  - under${at} ${words(2, at)}\n    1. deep${at} here\n    2. deeper${at}\n`
  ).join('');
const quoteOf = (parts) =>
  Array.from(
    { length: parts },
    (_, at) => `> said${at} ${words(4, at)}\n>\n> - point${at} one\n> - point${at} two\n>\n`
  ).join('');
const AFTER = `\nAfter it ${words(12, 50)}.\n\nAnd more ${words(8, 70)} end.\n`;
const LANDING = {
  'a table': `Intro.\n\n${tableOf(14)}${AFTER}`,
  'nested lists': `${listOf(5)}${AFTER}`,
  'loose items': `${listOf(3).replaceAll('\n- ', '\n\n- ')}\n  A second paragraph ${words(5, 30)}.\n${AFTER}`,
  'a quote': `${quoteOf(4)}${AFTER}`,
  'a list then a quote then a table': `${listOf(2)}\n${quoteOf(2)}\n${tableOf(6)}${AFTER}`,
  'a list then code': `${listOf(8)}\n\`\`\`js\nconst a = 1;\nlet b;\n\`\`\`\n${AFTER}`,
  paragraphs: `${words(40, 0)}\nsecond line ${words(30, 40)}\n${AFTER}`,
  'a table past what the page parses': `${tableOf(130)}${AFTER}`,
  'a list past what the page parses': `${listOf(60)}${AFTER}`,
};

/** By its place in the reply, each letter `nodes` (offsets counting from `base`) show: the formats around it, or that
 *  it shows as written. */
function lettersPlaced(nodes, base, into = new Map(), within = '') {
  for (const node of nodes) {
    if (node.type === 'text') {
      if (node.offset === undefined) continue;
      const value = String(node.value ?? '');
      const jumps = node.jumps ?? [];
      let at = base + node.offset;
      for (let index = 0, jump = 0; index < value.length; index += 1, at += 1) {
        if (jumps[jump] === index) {
          at = base + jumps[jump + 1];
          jump += 2;
        }
        if (/[\p{L}\p{N}]/u.test(value[index])) into.set(at, within);
      }
      continue;
    }
    let path = within;
    if (node.properties?.className?.includes('markdown-source')) path = 'as written';
    else if (node.tagName !== 'p' && node.tagName !== 'span') path += ` ${node.tagName}@${base + (node.offset ?? 0)}`;
    lettersPlaced(node.children ?? [], base, into, path);
  }
  return into;
}

function pagePlaced(page, into = new Map()) {
  for (const item of page.items) {
    if (isMarkdownPage(item)) pagePlaced(item, into);
    else if (item.node) lettersPlaced([item.node], item.base, into);
    else for (let at = 0; at < item.text.length; at += 1) into.set(item.from + at, 'as written');
  }
  return into;
}

/** Streams `source`, `size` characters a delivery, the worker answering `late` deliveries behind (the newest first when
 *  `newest`), the page's own parses past their budget when `slow`. Each parse landed shows as a fresh parse of the text
 *  it was asked for: what differs, its last line apart (text goes on in it), is added to `off`. */
async function landings(source, { size, late, slow, newest, clock, off }) {
  const live = heldLiveDocument(() => {
    if (slow) clock.now += SYNC_MARKDOWN_PARSE_BUDGET_MS + 1;
  });
  const asked = new Map();
  let landed = 0;
  let delivery = 0;
  for (let end = size; end < source.length + size; end += size, delivery += 1) {
    const text = source.slice(0, end);
    live.doc.update(text);
    live.doc.flush();
    for (const entry of live.pending) if (!asked.has(entry)) asked.set(entry, { delivery, length: text.length });
    const due = [...asked].filter(([entry, at]) => delivery - at.delivery >= late && live.pending.includes(entry));
    for (const [entry, at] of newest ? due.reverse() : due) {
      await live.answer(entry);
      const read = source.slice(0, at.length);
      const start = entry.text.split('\n', 1)[0];
      const from = read.lastIndexOf(start);
      // Healing cut into its only line, or its block completed since: the parse of the whole block is out.
      if (from < 0) continue;
      if (live.pending.some((other) => other.kind === 'block' && other.text.startsWith(start))) continue;
      landed += 1;
      const whole = lettersPlaced(parseMarkdownToHast(entry.text).children, from);
      const shown = pagePlaced(live.doc.current());
      const lastLine = read.lastIndexOf('\n') + 1;
      const until = Math.min(lastLine, from + entry.text.length);
      for (const [place, formats] of whole) {
        if (place < from || place >= until || shown.get(place) === formats) continue;
        off.push(
          `asked at ${at.length}, landed at ${text.length}: …${source.slice(Math.max(0, place - 24), place + 1)} shows${shown.get(place) ?? ' nothing'}, not${formats}`
        );
        break;
      }
    }
  }
  live.doc.retire();
  return landed;
}

for (const [kind, source] of Object.entries(LANDING)) {
  test(`${kind} and what follows: each parse that lands while text goes on shows as a fresh parse of its text`, async (t) => {
    await preloadSyncMarkdownParser();
    const clock = { now: 0 };
    t.mock.method(performance, 'now', () => clock.now);
    const off = [];
    let landed = 0;
    const long = source.length > 4096;
    for (const slow of long ? [false] : [true, false]) {
      for (const late of [1, 3]) {
        for (const newest of long ? [false] : [false, true]) {
          for (const size of long ? [61] : [7, 23]) {
            landed += await landings(source, { size, late, slow, newest, clock, off });
          }
        }
      }
    }
    t.diagnostic(`${landed} parses landed`);
    assert.ok(landed > 0, 'parses land while text goes on');
    assert.deepEqual(off.slice(0, 4), [], `${off.length} landings`);
  });
}

/** Long blocks whose text a reader sees as items, rows or links. Shown as written, the markers, blank lines and link
 *  destinations draw the reply taller than it is, and it shrinks as the parse lands. */
const LINES = {
  'loose items': Array.from({ length: 40 }, (_, at) => `${at + 1}. **Item ${at}** ${words(9, at)}`).join('\n\n'),
  'tight items': listOf(40),
  'table rows': tableOf(70),
  'quoted items': Array.from({ length: 70 }, (_, at) => `> - point${at} ${words(6, at)}`).join('\n'),
  'items under two-digit numbers': Array.from(
    { length: 30 },
    (_, at) => `${at + 10}. step${at}\n    - why${at} ${words(4, at)}\n    - so${at} ${words(4, at)}`
  ).join('\n'),
  'items three deep': Array.from(
    { length: 12 },
    (_, at) =>
      `- one${at}\n    1. two${at} ${words(3, at)}\n        - three${at} ${words(5, at)}\n        - more${at} ${words(5, at)}`
  ).join('\n'),
  'items under one two-digit number': `10. steps\n${Array.from({ length: 130 }, (_, at) => `    - point${at} ${words(5, at)}`).join('\n')}`,
  'items, then more': `${listOf(45)}${AFTER}`,
  'linked prose': Array.from({ length: 70 }, (_, at) => `${words(5, at)} and [link${at}](https://example.org/${at}).`).join(' '),
};
for (const [kind, source] of Object.entries(LINES)) {
  test(`${kind}: no line shows as written while the page parses slowly and the worker lags`, async (t) => {
    await preloadSyncMarkdownParser();
    let now = 0;
    t.mock.method(performance, 'now', () => now);
    const written = [];
    for (const size of source.includes('\n') ? [60, 400] : [60, 200]) {
      let parses = 0;
      // A phone's page: every parse costs what its length does, one in a while stalls.
      const live = heldLiveDocument(() => {
        now += (8 * live.parsedNow.at(-1)) / 1024 + (++parses % 25 === 0 ? SYNC_MARKDOWN_PARSE_BUDGET_MS + 1 : 0);
      });
      const asked = new Map();
      for (let end = size; end < source.length + size; end += size) {
        live.doc.update(source.slice(0, end));
        live.doc.flush();
        for (const entry of live.pending) if (!asked.has(entry)) asked.set(entry, end);
        // The line being written may go on as written; one that is all of the block may not.
        const lines = source.includes('\n') ? source.slice(0, end).lastIndexOf('\n') : end;
        for (const [place, shown] of pagePlaced(live.doc.current())) {
          if (shown !== 'as written' || place > lines) continue;
          written.push(`${size} a delivery, at ${end}: …${source.slice(Math.max(0, place - 24), place + 1)}`);
          break;
        }
        for (const [entry, at] of asked) if (end - at >= 3 * size && live.pending.includes(entry)) await live.answer(entry);
      }
      live.doc.retire();
    }
    assert.deepEqual(written.slice(0, 3), [], `${written.length} deliveries`);
  });
}

test('links and emphasis open where uneven deliveries end: the prose after them never shows as written', async (t) => {
  await preloadSyncMarkdownParser();
  let now = 0;
  t.mock.method(performance, 'now', () => now);
  const line = (at) => `Line ${at} has *some* plain words, \`code${at}\`, **much ${words(3, at)}** and a [link](https://example.org/${at}).`;
  const source = Array.from({ length: 60 }, (_, at) => line(at)).join(' ');
  let seed = 7;
  const upTo = (most) => {
    seed = (seed * 16807) % 2147483647;
    return seed % most;
  };
  const written = [];
  for (let round = 0; round < 12; round += 1) {
    const live = heldLiveDocument(() => {
      now += (8 * live.parsedNow.at(-1)) / 1024;
    });
    const due = new Map();
    for (let end = 0, turn = 0; end < source.length; turn += 1) {
      for (const [entry, at] of due) if (at <= turn && live.pending.includes(entry)) await live.answer(entry);
      const from = end;
      end += 20 + upTo(900);
      live.doc.update(source.slice(0, end));
      live.doc.flush();
      for (const entry of live.pending) if (!due.has(entry)) due.set(entry, turn + 1 + upTo(5));
      const raw = [...pagePlaced(live.doc.current())].filter(([, shown]) => shown === 'as written');
      if (raw.length > 0) written.push(`${from} to ${end}: ${raw.length} characters from ${raw[0][0]}`);
    }
    live.doc.retire();
  }
  assert.deepEqual(written.slice(0, 3), [], `${written.length} deliveries`);
});

test('emphasis healed shut that turns out to be none goes, its opener showing, before the worker’s parse lands', async (t) => {
  await preloadSyncMarkdownParser();
  let now = 0;
  t.mock.method(performance, 'now', () => now);
  const lead = `Opening ${words(500, 0)}. `;
  const cases = [
    ['_foo', ' _bar baz', ' and on'],
    ['**foo', '* bar baz', ' and on'],
    ['*one **two', ' three* four', ' five'],
    ['~~old', ' words ~ new', ' and on'],
  ];
  for (const pieces of cases) {
    const live = heldLiveDocument(() => (now += 2));
    live.doc.update(lead);
    live.doc.flush();
    await live.answer(live.pending[0]);
    let text = lead;
    for (const piece of pieces) {
      text += piece;
      live.doc.update(text);
      const shown = pagePlaced(live.doc.current());
      const whole = lettersPlaced(parseMarkdownToHast(healStreamingMarkdownTail(text)).children, 0);
      const off = [...whole].filter(([place, formats]) => shown.get(place) !== formats);
      const at = JSON.stringify(text.slice(lead.length));
      assert.deepEqual(off.slice(0, 3), [], `${at}: shown ${JSON.stringify(off.slice(0, 3).map(([place]) => shown.get(place)))}`);
    }
    live.doc.retire();
  }
});

test('replies streaming together parse within one frame’s time, each going on, none showing a line as written', async (t) => {
  await preloadSyncMarkdownParser();
  let now = 0;
  t.mock.method(performance, 'now', () => now);
  // A phone's page: 8 ms a KiB. Its worker answers three frames later.
  const kinds = {
    quoted: LINES['quoted items'],
    outer: listOf(70),
    numbered: LINES['items under two-digit numbers'],
  };
  for (const names of [['quoted'], ['outer'], Object.keys(kinds)]) {
    const shared = drawnBudget();
    const lives = names.map((name) => {
      const live = heldLiveDocument(() => (now += (8 * live.parsedNow.at(-1)) / 1024), undefined, shared);
      return { live, source: kinds[name], asked: new Map(), waited: 0 };
    });
    const longest = Math.max(...names.map((name) => kinds[name].length));
    const slow = [];
    let worst = 0;
    let most = 0;
    for (let end = 60, frame = 0; end < longest + 60; end += 60, frame += 1) {
      shared.frame();
      const before = now;
      for (const one of lives) {
        const { live, source, asked } = one;
        live.doc.update(source.slice(0, end));
        live.doc.flush();
        for (const entry of live.pending) if (!asked.has(entry)) asked.set(entry, frame);
        const delivered = Math.min(end, source.length);
        const places = [...pagePlaced(live.doc.current())];
        const line = source.slice(0, delivered).lastIndexOf('\n');
        const raw = places.find(([place, shown]) => shown === 'as written' && place <= line);
        assert.equal(raw, undefined, `${names}: as written at ${end}`);
        const shownTo = Math.max(0, ...places.map(([place]) => place));
        one.waited = delivered - shownTo > 200 ? one.waited + 1 : 0;
        most = Math.max(most, delivered - shownTo);
        assert.ok(one.waited < 6, `${names}: ${delivered - shownTo} characters still to show at ${end}`);
      }
      worst = Math.max(worst, now - before);
      if (now - before > 12) slow.push(`${Math.round(now - before)} ms at ${end}`);
      for (const { live, asked } of lives)
        for (const [entry, at] of asked) if (frame - at >= 3 && live.pending.includes(entry)) await live.answer(entry);
    }
    t.diagnostic(`${names}: ${worst.toFixed(1)} ms in a frame, ${most} characters behind at most`);
    assert.deepEqual(slow.slice(0, 5), [], `${names}: ${slow.length} frames`);
    for (const { live } of lives) live.doc.retire();
  }
});

test('lists that follow each other indented stand live as the whole reply’s parse shows them', async () => {
  await preloadSyncMarkdownParser();
  // From the tenth item on, three spaces are too few for a nested list: each starts a list of its own.
  const source = Array.from({ length: 12 }, (_, at) => `${at + 1}. step${at}\n   - why${at}\n   - so${at}`).join('\n\n');
  const live = heldLiveDocument();
  // A line's marker shows with what follows it (stream-reveal-hold).
  for (const { index } of source.matchAll(/\n|$/g)) live.doc.update(source.slice(0, index));
  const shown = pagePlaced(live.doc.current());
  live.doc.retire();
  const whole = lettersPlaced(parseMarkdownToHast(source).children, 0);
  const off = [...whole].filter(([place, formats]) => shown.get(place) !== formats);
  assert.deepEqual(
    off.slice(0, 3).map(([place, formats]) => `${source.slice(place - 12, place + 1)}:${shown.get(place)}, not${formats}`),
    []
  );
});
