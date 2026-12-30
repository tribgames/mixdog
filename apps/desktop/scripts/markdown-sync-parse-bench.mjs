// Main-thread parse cost of representative markdown (prose, lists, a table and
// a highlighted code block) by size in UTF-16 code units. It justifies
// SYNC_MARKDOWN_PARSE_MAX_UTF16_UNITS: the largest reply that parses on the
// main thread must fit well inside one 16.7ms frame.
// Run: node --import tsx scripts/markdown-sync-parse-bench.mjs
import { parseMarkdownToHast } from '../src/renderer/markdown-ast.ts';

const block = (n) =>
  [
    `## Step ${n}: update the renderer`,
    '',
    `The settled reply keeps its **final structure** on first paint, see \`parseSettledMarkdownAstNow\` and [the docs](https://example.com/${n}). Prose like this wraps over a couple of lines so the paragraph parser has real inline work to do.`,
    '',
    `- first item ${n} with \`inline code\``,
    '- second item with a [link](https://example.com)',
    '  - nested item with **bold** and _emphasis_',
    `- third item ${n}`,
    '',
    '| file | change | status |',
    '| --- | --- | --- |',
    `| src/renderer/a${n}.ts | rewrite the allowance | done |`,
    `| src/renderer/b${n}.tsx | gate the sync parse | pending |`,
    '',
    '```ts',
    `export function step${n}(input: string): number {`,
    '  const parts = input.split(",").map((part) => part.trim());',
    '  let total = 0;',
    '  for (const part of parts) total += Number(part) || 0;',
    '  return total;',
    '}',
    '```',
    '',
  ].join('\n');

function sample(units, salt) {
  let text = '';
  for (let n = salt; text.length < units; n += 1) text += block(n);
  return text.slice(0, units);
}

const sizes = [1024, 2048, 4096, 6144, 8192, 12288, 16384, 32768];
const runs = 40;
const quantile = (sorted, q) => sorted[Math.min(sorted.length - 1, Math.floor(sorted.length * q))];
// Warm the parser (module load, highlight grammars) the way the app has by the
// time a transcript renders; the first measured row of each size is a new text.
for (let i = 0; i < 20; i += 1) parseMarkdownToHast(sample(4096, i));
const rows = [];
for (const units of sizes) {
  const times = [];
  for (let i = 0; i < runs; i += 1) {
    const text = sample(units, 1000 + i);
    const startedAt = performance.now();
    parseMarkdownToHast(text);
    times.push(performance.now() - startedAt);
  }
  const sorted = [...times].sort((a, b) => a - b);
  rows.push({
    utf16Units: units,
    medianMs: Number(quantile(sorted, 0.5).toFixed(2)),
    p95Ms: Number(quantile(sorted, 0.95).toFixed(2)),
    maxMs: Number(sorted.at(-1).toFixed(2)),
    msPerKUnitMedian: Number((quantile(sorted, 0.5) / (units / 1024)).toFixed(2)),
  });
}
console.table(rows);

// Main-thread cost of one delivery to a live reply (LiveMarkdownDocument.update and the pages it publishes), its
// parses off the main thread never answering: what keeping shown text on screen costs per update. Each delivery is
// made one string before it is timed: joining the pieces a test text is built of is not the update's work.
const { LiveMarkdownDocument } = await import('../src/renderer/markdown-document.ts');
const { preloadSyncMarkdownParser, syncMarkdownParser } = await import('../src/renderer/markdown-worker-client.ts');
const { countCharacterWork } = await import('../src/renderer/test-support/character-work.mjs');
await preloadSyncMarkdownParser();
const never = () => new Promise(() => {});
const deliveryTimes = (deliveries) => {
  const doc = new LiveMarkdownDocument(() => {}, { block: never, open: never, sync: syncMarkdownParser });
  const times = [];
  for (const text of deliveries) {
    text.charCodeAt(0);
    const startedAt = performance.now();
    doc.update(text);
    times.push(performance.now() - startedAt);
    doc.flush();
  }
  doc.retire();
  return times.slice(1);
};
const paragraph = (units) =>
  `Opening ${'word with **bold** and [a link](https://e.co) '.repeat(units / 46)}`.slice(0, units);
const growing = (start, step, count, piece) =>
  Array.from({ length: count }, (_, index) => `${start}${piece(index).slice(0, step * index)}`);
const codeLines = Array.from(
  { length: 12_000 },
  (_, index) => `  const value${index} = compute(${index}, "argument");\n`
).join('');
// A code block parsed while short, then grown to `at` before its next parse, then 300 deliveries of a few words each.
function* fenceDeliveries(at) {
  yield `Intro.\n\n\`\`\`ts\n${codeLines.slice(0, 2_000)}`;
  for (let index = 0; index <= 300; index += 1) yield `Intro.\n\n\`\`\`ts\n${codeLines.slice(0, at + 17 * index)}`;
}
const scenarios = {
  // A long paragraph, then deliveries each completing a burst of short paragraphs.
  'paragraph then bursts of short paragraphs': (() => {
    let text = paragraph(3_900);
    return Array.from({ length: 60 }, (_, index) => {
      text += Array.from({ length: 20 }, (__, at) => `\n\nShort paragraph ${index}.${at} with *em*.`).join('');
      return text;
    });
  })(),
  // An open paragraph past the main-thread bound, growing a few words at a time.
  'open paragraph past the bound': growing(paragraph(20_000), 12, 200, () => ' and more words'.repeat(200)),
  // An open block past the 64 KiB live-parse cutoff, shown as written.
  'raw open block past the cutoff': growing(paragraph(70_000), 12, 200, () => ' and more words'.repeat(200)),
  // An open code block its parse lags behind, then one past the cutoff, growing a line at a time.
  ...Object.fromEntries(
    [20_000, 80_000, 320_000].map((at) => [`open code block at ${at / 1000}k`, fenceDeliveries(at)])
  ),
};
const updates = Object.entries(scenarios).map(([scenario, deliveries]) => {
  const sorted = deliveryTimes(deliveries).sort((a, b) => a - b);
  return {
    scenario,
    updates: sorted.length,
    medianMs: Number(quantile(sorted, 0.5).toFixed(3)),
    p95Ms: Number(quantile(sorted, 0.95).toFixed(3)),
    maxMs: Number(sorted.at(-1).toFixed(3)),
  };
});
console.table(updates);

// The times above are for reading. What decides is the work an update does for a growing code block past the cutoff,
// counted in characters, items and keys the built-ins read (test-support/character-work.mjs): it goes with the text the
// update adds, so one four times longer reads about as much. The seed's parse must show a code block, else the reader of
// a growing block is not what runs.
const parsedCode = (item) =>
  'items' in item ? item.items.some(parsedCode) : Boolean(item.node && JSON.stringify(item.node).includes('"pre"'));
const deliveryWork = (deliveries) => {
  const doc = new LiveMarkdownDocument(() => {}, { block: never, open: never, sync: syncMarkdownParser });
  let updates = -1;
  let work = null;
  for (const text of deliveries) {
    const page = doc.update(text);
    doc.flush();
    updates += 1;
    if (updates === 0 && !parsedCode(page)) {
      console.error('FAIL: the seed of a growing code block shows no parsed code block');
      process.exitCode = 1;
    }
    // From the first update on whose text the block grew past its parse.
    if (updates === 1) work = countCharacterWork();
  }
  doc.retire();
  return work.stop() / (updates - 1);
};
const shorter = deliveryWork(fenceDeliveries(80_000));
const longer = deliveryWork(fenceDeliveries(320_000));
console.log(`open code block, work per update: ${Math.round(shorter)} at 80k, ${Math.round(longer)} at 320k`);
if (longer > 1.25 * shorter) {
  console.error('FAIL: per-update work for a growing code block grows with its length');
  process.exitCode = 1;
}
