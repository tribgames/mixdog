// Replies the live-reply tests stream, and when their parses answer.
/** Short replies, one for each construct a stream forms late or changes. */
export const STREAMED_REPLIES = {
  'fence in a list item': '1. Install:\n\n   ```bash\n   npm i\n   ```\n\n2. Next step\n\nAfter.',
  'reference defined later': 'See [guide][g].\n\nMore.\n\n[g]: https://example.com\n\nEnd.',
  'definition before its use': '[d]: https://example.com/docs\n\nSee [the docs][d] here.\n\nEnd.',
  footnotes: 'A claim[^1] here and[^2] there.\n\nMore[^1].\n\n[^2]: Second.\n\n[^1]: The source.\n\nEnd.',
  'display math with a blank line': 'Text\n\n$$\na = b\n\nc = d\n$$\n\nAfter.',
  'nested quotes': '> a\n> > b\n\n> c\n\nd',
  'a list that a full group of blocks grows': `${Array.from({ length: 31 }, (_, index) => `P${index}.`).join('\n\n')}\n\n- one\n\n- - - more`,
  'a quote a setext underline continues': '> quoted\n---flag',
  'a footnote that continues past a blank line': 'Call[^a].\n\n[^a]: first.\n\n    Second paragraph.\n\nEnd',
  'a reference split across quote lines': '> [a\n> b]\n\n[a b]: /guide\n\nEnd',
  'a reply that ends on a definition': 'See [g].\n\n[g]: /guide',
  'an autolink literal': 'Contact help@example.com.',
  'one plain line': 'Done.',
  'lists, table and code':
    '- one\n- two\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n```ts\nconst x = 1;\n```\n\nTail **done**.',
};

/** A small seeded generator: runs repeat exactly. */
export function seededRandom(seed) {
  let state = seed >>> 0;
  return () => {
    state = (state + 0x6d2b79f5) >>> 0;
    let mixed = Math.imul(state ^ (state >>> 15), state | 1);
    mixed ^= mixed + Math.imul(mixed ^ (mixed >>> 7), mixed | 61);
    return ((mixed ^ (mixed >>> 14)) >>> 0) / 4294967296;
  };
}

/** When the parses off the render answer, after each delivery: never until the stream ends, all of them oldest first,
 *  the newest first, or a random part of them in random order. */
export const ANSWERS = {
  held: () => [],
  eager: (pending) => pending.slice(),
  newest: (pending) => pending.slice().reverse(),
  shuffled: (pending, random) =>
    pending
      .filter(() => random() < 0.5)
      .map((entry) => [random(), entry])
      .sort((a, b) => a[0] - b[0])
      .map(([, entry]) => entry),
};

const LEAD_UNDER = `Opening ${'word '.repeat(812)}`;
const LEAD_OVER = `Opening ${'word '.repeat(830)}`;
const BREAK_SAMPLE = 'it works! **Yes**, see [docs](https://e.co) now.';

export function generatedReplies() {
  const list = (marker) =>
    Array.from(
      { length: 70 },
      (_, index) => `${marker(index)} item ${index}: words with **bold** and [a link](https://e.co/${index})`
    ).join('\n');
  const table = [
    '| Name | Value | Note |',
    '| --- | ---: | :-- |',
    ...Array.from({ length: 140 }, (_, index) => `| row ${index} | ${index * 7}! | note *${index}* |`),
  ].join('\n');
  const code = [
    '```js',
    ...Array.from({ length: 160 }, (_, index) => `const v${index} = ${index}; // note ${index}!`),
  ].join('\n');
  const quote = Array.from({ length: 110 }, (_, index) => `> line ${index} of the quote, with words.`).join('\n');
  const replies = [
    {
      label: 'prose punctuation',
      lead: LEAD_UNDER,
      rest: 'and it works! Really? Yes: (mostly) "quoted", 50% & more; done.\n\nAfter it.',
    },
    {
      label: 'emphasis',
      lead: LEAD_OVER,
      rest: 'with **bold words**, *italic*, _under_, ~~gone~~ and `code` too.\n\nNext *one*.',
    },
    {
      label: 'links',
      lead: LEAD_UNDER,
      rest: 'see [the docs](https://example.com/docs), <https://example.com/auto> and www.example.com now.',
    },
    {
      label: 'link titles',
      lead: LEAD_OVER,
      rest: 'see [the docs](https://example.com/docs "The docs") and [more](https://e.co/m \'More\') now.',
    },
    {
      label: 'images',
      lead: LEAD_OVER,
      rest: 'a chart:\n![plot](https://example.org/chart.png) and ![second](https://example.org/b.png "B") done.',
    },
    {
      label: 'numbers',
      lead: LEAD_UNDER,
      rest: 'Another sentence.\n42 apples and\n7 pears.\n3. then a list\n\nAfter.',
    },
    {
      label: 'list items',
      lead: list(() => '-'),
      rest: '\n- next item! with *em*\n- and another: done.\n  - nested child\n- last one\n\nAfter the list.',
    },
    {
      label: 'ordered items',
      lead: list((index) => `${index + 1}.`),
      rest: '\n71. next item! with *em*\n72. and [one](https://e.co) more\n\nAfter.',
    },
    {
      label: 'table rows',
      lead: table,
      rest: '\n| row x | 42! | **done** |\n| row y | 7 | [l](https://e.co) | extra cell |\n\nAfter the table.',
    },
    { label: 'code fence', lead: code, rest: '\nconst more = 1; // done!\nconst last = 2;\n```\n\nAfter the code.' },
    {
      label: 'indented fence',
      lead: code.replace(/^/gm, '  '),
      rest: '\n  const more = 1;\n\n  const last = 2;\n  ```\n\nAfter.',
    },
    { label: 'quote', lead: quote, rest: '\n> more! **bold** words\n> - a list in it\n\nAfter the quote.' },
    {
      label: 'pipes in prose',
      lead: LEAD_UNDER,
      rest: 'Choose A | B. Or pick C | D, not E.\n\nThen | more | pipes here.',
    },
    {
      label: 'pipes in code and escaped',
      lead: LEAD_OVER,
      rest: 'Run `ls | wc -l` to count, or a \\| b as text.\n\nAfter.',
    },
    {
      label: 'pipes past the bound',
      lead: LEAD_OVER,
      rest: 'Choose A | B. Or pick C | D, not E.\n\nThen | more | pipes here.',
    },
    {
      label: 'inline code holding a link',
      lead: `${LEAD_OVER}see \`example`,
      rest: ' [docs](https://example.org/help) *not em* end` and [a `code` link](https://e.co/x) done.',
    },
    {
      label: 'inline code under the bound',
      lead: `${LEAD_UNDER.slice(0, -60)}see \`example`,
      rest: ' [docs](https://example.org/help) **not bold** end` then more.',
    },
    {
      label: 'fence with trailing blank lines',
      lead: `${code}\n\n`,
      rest: 'const next = 2;\n\n\nconst after = 3;\n```\n\nAfter the code.',
    },
  ];
  // Seeded mixes of every construct above, cut mid-token; seed 25 closes a fence after a line ending in `~~del~~ `.
  const tokens = [
    'word',
    'more',
    'text',
    'Done!',
    'why?',
    '(paren)',
    '"quote"',
    '**bold**',
    '*em*',
    '_us_',
    '`code`',
    '[link](https://e.co)',
    '~~del~~',
    '50%',
    'a | b',
    '\n- item',
    '\n1. step',
    '\n  - sub',
    '\n> quoted',
    '\n| a | b |',
    '\n| --- | --- |',
    '\n```js\nconst x = 1;\n\n',
    '\n```\n',
    '\n# Head',
    '\n\n',
    '**open',
    '`[l](https://x.y) in`',
    '\nline',
    '\n42 ',
    '![i](https://x.y/i.png)',
  ];
  for (const seed of [3, 11, 25]) {
    const random = seededRandom(seed * 7919);
    const pieces = [];
    for (let length = 0; length < 4600; ) {
      const token = random() < 0.6 ? tokens[Math.floor(random() * 4)] : tokens[Math.floor(random() * tokens.length)];
      const piece = token === '\n\n' && random() < 0.85 ? 'and' : token;
      pieces.push(piece);
      length += piece.length + 1;
    }
    const text = pieces.join(' ');
    const split = Math.floor(text.length * 0.9);
    replies.push({ label: `mix ${seed}`, turns: 2, lead: text.slice(0, split), rest: text.slice(split) });
  }
  // A paragraph break at every position of a sample, behind a paragraph just under and just over the bound; the way
  // parses answer changes from one position to the next.
  for (let at = 0; at <= BREAK_SAMPLE.length; at += 1) {
    replies.push({
      label: `break at ${at}`,
      turns: 1,
      lead: at % 2 ? LEAD_OVER : LEAD_UNDER,
      rest: `${BREAK_SAMPLE.slice(0, at)}\n\n${BREAK_SAMPLE.slice(at)} Closing words.`,
    });
  }
  return replies;
}
