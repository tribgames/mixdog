#!/usr/bin/env node
// Compares what the app charges with the vendors' official price pages: `node scripts/price-check.mjs [--probe <built price_probe>]
// [--report <file for the issue text>] [--date <YYYY-MM-DD, or the instant, the requests are made at>]`. The app's side is answered by its own pricing code (native/core/crates/mixdog-ai/examples/
// price_probe.rs), so no rate or fee is written here. Page text is only matched against fixed forms; a form that is not known makes
// the page unread, never right. Exit 1: a price differs; 2: none differs, but a page or a model's price could not be read.
import { spawnSync } from 'node:child_process';
import { appendFileSync, readFileSync, writeFileSync } from 'node:fs';
import { fileURLToPath, pathToFileURL } from 'node:url';

const HOUR = 3_600_000;
const [INPUT, OUTPUT, CACHE_READ, CACHE_WRITE, CACHE_WRITE_1H] = [
  'inputCostPerM',
  'outputCostPerM',
  'cacheReadCostPerM',
  'cacheWriteCostPerM',
  'cacheWrite1hCostPerM',
];
const SEARCH = 'webSearchCostPerCall';
// The text rate that applies where the app has no rate apart for audio.
const AUDIO = { inputAudioCostPerM: INPUT, cacheReadAudioCostPerM: CACHE_READ };
// A price that holds at any prompt length is asked at both ends, so a long-prompt rate the vendor does not have is found.
const ANY_LENGTH = [100, 900_000];

// Tiers Mixdog has no way to ask for: one it states no rate for is listed as not checked, and one it does is compared.
const neverSent = ({ provider, tier }) => tier === 'flex' || (tier && ['gemini', 'xai'].includes(provider));

const UNCHECKABLE = [
  'Vertex AI token prices: only the regional premium is compared, on a Claude model.',
  'Muse Spark Contributor rates: Meta no longer publishes them.',
  'Cached picture input of GPT Image: the app has no rate of its own for it.',
  'DeepSeek and OpenCode Go peak hours on Chinese public holidays: the vendor names no dates.',
  'Pictures and video whose cost the provider reports itself (xAI), and prices per picture or second.',
];

// ── reading a page ─────────────────────────────────────────────────────────

class Unread extends Error {}

// Page text in a message: no markup, mention or link survives into the issue.
const quote = (text) =>
  `"${String(text)
    .replace(/[^\w $.,/()<>=-]+/g, ' ')
    .trim()
    .slice(0, 80)}"`;

function need(value, what) {
  if (!value || value.length === 0) throw new Unread(`${what} not found`);
  return value;
}

const plain = (cell) =>
  cell
    .replace(/<sup>.*?<\/sup>|<\/?[a-z][^>]*>/g, '')
    .replace(/\[([^\]]*)\]\([^)]*\)/g, '$1')
    .replace(/&lt;/g, '<')
    .replace(/&gt;/g, '>')
    .replace(/[\\`]/g, '')
    .replace(/\s+/g, ' ')
    .trim();

function usd(cell) {
  if (cell === '-' || cell === '') return null;
  const price = /^\$(\d[\d,]*(?:\.\d+)?)(?: USD)?(?: \/ (?:MTok|1M))?$/.exec(cell);
  if (!price) throw new Unread(`${quote(cell)} is not a price`);
  return Number(price[1].replaceAll(',', ''));
}

const count = (text) => Number(text.replaceAll(',', ''));
const matched = (text, form, what) => need(form.exec(text), what)[1];
const perThousand = (text) => Number((Number(text) / 1000).toPrecision(12));
const times = (rate, factor) => (rate === null ? null : Number((rate * factor).toPrecision(12)));

function modelId(text) {
  if (!/^[a-z0-9][\w.@-]*$/.test(text)) throw new Unread(`${quote(text)} is not a model id`);
  return text;
}

/** Every Markdown table: its heading, the last line of text and the last speed named before it, and rows read by column name. */
function tables(text) {
  const out = [];
  let [heading, label, speed, table] = ['', '', '', null];
  for (const line of text.split(/\r?\n/)) {
    if (!/^\s*\|/.test(line)) {
      table = null;
      if (line.startsWith('#')) heading = line.replace(/^#+\s*/, '').trim();
      if (line.trim()) label = line.replace(/^#+\s*/, '').trim();
      if (/^(Standard|Fast|Ultrafast|Batch|Flex)$/.test(label)) speed = label;
      continue;
    }
    const cells = line
      .trim()
      .replace(/^\||\|$/g, '')
      .split('|')
      .map(plain);
    if (!table) {
      table = { heading, label, speed, columns: cells, rows: [] };
      out.push(table);
    } else if (!cells.every((cell) => /^:?-+:?$/.test(cell))) table.rows.push(cells);
  }
  for (const each of out) {
    each.has = (name) => each.columns.includes(name);
    each.cell = (row, name) => {
      if (!each.has(name)) throw new Unread(`column ${quote(name)} not found`);
      return row[each.columns.indexOf(name)] ?? '';
    };
  }
  return out;
}

const at = (prompts, base) => prompts.map((prompt) => ({ ...base, prompt }));
const searchFee = (provider, model, fee) => ({ provider, model, expect: { [SEARCH]: fee }, search: true });

// ── one reader per vendor: page text in, what the vendor charges out ───────

function anthropic(text) {
  const all = tables(text);
  const id = (name) =>
    modelId(
      name
        .replace(/ \(.*$/, '')
        .toLowerCase()
        .replace(/[ .]/g, '-')
    );
  const out = [];
  const prices = need(
    all.find((table) => table.has('Base input tokens')),
    'the model price table'
  );
  for (const row of prices.rows) {
    const name = prices.cell(row, 'Model');
    if (name.includes('retired')) continue;
    const bound = /\(for prompts (up to|over) ([\d,]+) tokens\)/.exec(name);
    const prompts = bound ? [count(bound[2]) + (bound[1] === 'over' ? 1 : 0)] : ANY_LENGTH;
    const expect = {
      [INPUT]: usd(prices.cell(row, 'Base input tokens')),
      [OUTPUT]: usd(prices.cell(row, 'Output tokens')),
      [CACHE_READ]: usd(prices.cell(row, 'Cache hits and refreshes')),
      [CACHE_WRITE]: usd(prices.cell(row, '5m cache writes')),
      [CACHE_WRITE_1H]: usd(prices.cell(row, '1h cache writes')),
    };
    out.push(...at(prompts, { provider: 'anthropic', model: id(name), expect }));
  }
  const fast = need(
    all.find((table) => table.heading === 'Fast mode pricing'),
    'the fast mode table'
  );
  for (const row of fast.rows) {
    const expect = { [INPUT]: usd(fast.cell(row, 'Input')), [OUTPUT]: usd(fast.cell(row, 'Output')) };
    out.push(...at(ANY_LENGTH, { provider: 'anthropic', model: id(fast.cell(row, 'Model')), tier: 'fast', expect }));
  }
  const fee = matched(text, /web search costs \*\*\$([\d.]+) USD per 1,000 searches\*\*/, 'the web search fee');
  out.push(searchFee('anthropic', out[0].model, perThousand(fee)));
  const premium = matched(
    text,
    /Regional and multi-region endpoints include a (\d+) percent premium/,
    'the regional premium'
  );
  const opus = need(
    out.find((each) => each.model.startsWith('claude-opus-')),
    'a Claude Opus price'
  );
  const regional = {
    [INPUT]: times(opus.expect[INPUT], 1 + premium / 100),
    [OUTPUT]: times(opus.expect[OUTPUT], 1 + premium / 100),
  };
  out.push({ provider: 'vertex-ai', model: `${opus.model}@regional`, prompt: 100, expect: regional });
  return out;
}

function openai(text) {
  const long = count(matched(text, /requests with up to ([\d,]+) input tokens/, 'the long-prompt threshold'));
  const tiers = { Standard: undefined, Fast: 'priority', Ultrafast: 'ultrafast', Flex: 'flex', Batch: null };
  const [out, seen] = [[], new Set()];
  for (const table of tables(text)) {
    const tier = tiers[table.speed];
    if (tier === null) continue;
    const pictures = table.has('Modality') && table.rows.some((row) => row[0].startsWith('gpt-image-'));
    if (pictures) {
      seen.add('pictures');
      for (const row of table.rows) {
        const base = { provider: 'openai', model: modelId(table.cell(row, 'Model')) };
        const [input, output] = [usd(table.cell(row, 'Input')), usd(table.cell(row, 'Output'))];
        const image = table.cell(row, 'Modality') === 'Image';
        const expect = image
          ? { inputImageCostPerM: input, outputImageCostPerM: output }
          : { [INPUT]: input, [CACHE_READ]: usd(table.cell(row, 'Cached input')) };
        out.push({ ...base, prompt: 100, expect, media: { inputImageTokens: 1, outputImageTokens: 1 } });
      }
      continue;
    }
    const split = table.has('Short context input');
    if (!split && (!table.has('Cached input') || table.has('Modality') || table.has('Training'))) continue;
    seen.add(table.speed);
    for (const row of table.rows) {
      if (table.has('Category') && /^(Embedding|Moderation)$/.test(table.cell(row, 'Category'))) continue;
      const name = table.cell(row, 'Model');
      const base = { provider: 'openai', model: modelId(name.replace(/ \(.*$/, '')), tier };
      const rates = (prefix, write) => ({
        [INPUT]: usd(table.cell(row, prefix ? `${prefix} input` : 'Input')),
        [OUTPUT]: usd(table.cell(row, prefix ? `${prefix} output` : 'Output')),
        [CACHE_READ]: usd(table.cell(row, prefix ? `${prefix} cached input` : 'Cached input')),
        [CACHE_WRITE]: table.has(write) ? usd(table.cell(row, write)) : null,
      });
      if (split) {
        out.push({ ...base, prompt: long, expect: rates('Short context', 'Short context 30m write') });
        out.push({ ...base, prompt: long + 1, expect: rates('Long context', 'Long context 30m write') });
      } else if (name.endsWith('(long context)'))
        out.push({ ...base, prompt: long + 1, expect: rates('', '30m write') });
      else
        out.push(
          ...at(name.endsWith('(short context)') ? [long] : ANY_LENGTH, { ...base, expect: rates('', '30m write') })
        );
    }
  }
  for (const each of ['Standard', 'Fast', 'Ultrafast', 'Flex', 'pictures'])
    if (!seen.has(each)) throw new Unread(`the ${each} prices not found`);
  const fee = matched(
    text,
    /\| Web search \| Web search \(incl\. images\) \| \$([\d.]+) \/ 1k calls/,
    'the web search fee'
  );
  out.push(searchFee('openai', out[0].model, perThousand(fee)));
  return out;
}

function xai(text) {
  const all = tables(text);
  const out = [];
  const factor = Number(
    matched(text, /Priority requests are billed at a \*\*([\d.]+)x\*\* premium/, 'the priority premium')
  );
  const prices = need(
    all.find((table) => table.has('Context') && table.has('Output / 1M tokens')),
    'the model price table'
  );
  for (const row of prices.rows) {
    const [, name, sign, bound] = /^(\S+)(?: \((<|≥) (\d+)k prompt tokens\))?$/.exec(prices.cell(row, 'Model')) ?? [];
    need(name, 'a model name');
    const prompts = bound ? [bound * 1000 + (sign === '<' ? -1 : 1)] : ANY_LENGTH;
    const expect = {
      [INPUT]: usd(prices.cell(row, 'Input / 1M tokens')),
      [OUTPUT]: usd(prices.cell(row, 'Output / 1M tokens')),
      [CACHE_READ]: usd(prices.cell(row, 'Cached input / 1M tokens')),
    };
    const premium = Object.fromEntries(Object.entries(expect).map(([key, rate]) => [key, times(rate, factor)]));
    out.push(...at(prompts, { provider: 'xai', model: modelId(name), expect }));
    out.push(...at(prompts, { provider: 'xai', model: modelId(name), tier: 'priority', expect: premium }));
  }
  const fast = need(
    all.find((table) => /^Grok [\d.]+ Fast pricing/.test(table.heading)),
    'the Grok Fast table'
  );
  const model = `${fast.heading.split(' ').slice(0, 2).join('-').toLowerCase()}-build-fast`;
  for (const row of fast.rows) {
    const [, sign, bound] = need(
      /^(<|≥) (\d+)k$/.exec(fast.cell(row, 'Prompt tokens')),
      'the prompt bound of Grok Fast'
    );
    const expect = {
      [INPUT]: usd(fast.cell(row, 'Input')),
      [OUTPUT]: usd(fast.cell(row, 'Output')),
      [CACHE_READ]: usd(fast.cell(row, 'Cached input')),
    };
    out.push({ provider: 'grok-oauth', model, prompt: bound * 1000 + (sign === '<' ? -1 : 1), expect });
  }
  const tools = need(
    all.find((table) => table.has('Cost / 1k Calls')),
    'the tool price table'
  );
  const search = need(
    tools.rows.find((row) => row[0] === 'Web Search'),
    'the web search fee'
  );
  out.push(searchFee('xai', out[0].model, perThousand(usd(tools.cell(search, 'Cost / 1k Calls')))));
  return out;
}

const DATE = '([A-Z][a-z]+ \\d{1,2}, \\d{4})';
const dayOf = (text) => new Date(`${text} UTC`).toISOString().slice(0, 10);

/** The amounts of one price cell that hold on `today`: `{ text, audio, images, longText, above }`. */
export function googlePrices(cell, today) {
  const out = {};
  const prices = cell
    .replace('Implicit caching only (explicit caching is not supported)', '')
    .split(/,? ?equivalent to/i)[0];
  for (const [, amount, note] of prices.matchAll(/\$([\d.]*\d)([^$]*)/g)) {
    if (/^ \/ 1,000,000 tokens per hour \(storage price\)/.test(note)) continue;
    const until = new RegExp(`through ${DATE}`).exec(note)?.[1];
    const from = new RegExp(`starting ${DATE}`).exec(note)?.[1];
    if ((until && today > dayOf(until)) || (from && today < dayOf(from))) continue;
    const bound = /prompts (<=|>) (\d+)k/.exec(note);
    const kinds = /\(([a-z/, ]+)\)/.exec(note)?.[1].split(/\s*[/,]\s*|\s+and\s+/) ?? ['text'];
    const rest = note
      .replace(new RegExp(`(through|starting) ${DATE}|prompts (<=|>) \\d+k( tokens)?|\\([a-z/, ]+\\)`, 'g'), '')
      .replace(/[\s.,*]/g, '');
    const strange = kinds.find((kind) => !['text', 'image', 'images', 'video', 'audio', 'thinking'].includes(kind));
    if (rest || strange) throw new Unread(`${quote(cell)} is not a known form of price`);
    for (const kind of kinds) {
      const key = bound?.[1] === '>' ? `long ${kind}` : kind;
      if (key in out) throw new Unread(`${quote(cell)} states two prices at once`);
      out[key] = Number(amount);
    }
    if (bound) out.above = bound[2] * 1000;
  }
  return out;
}

const rowsOf = (html) =>
  [...html.matchAll(/<tr>([\s\S]*?)<\/tr>/g)].map((row) =>
    [...row[1].matchAll(/<t[hd][^>]*>([\s\S]*?)<\/t[hd]>/g)].map((cell) => plain(cell[1]))
  );

/** The price per song of each of `ids`, whose row is named like the model. */
function songs(section, ids) {
  return ids.map((model) => {
    const row = rowsOf(section).find(
      ([name]) =>
        name
          ?.replace(/ \([^)]*\)$/, '')
          .toLowerCase()
          .replaceAll(' ', '-') === model
    );
    const price = Number(matched(row?.at(-1) ?? '', /^\$(\d+(?:\.\d+)?) per song\*?$/, 'a price per song'));
    return { provider: 'gemini', model, prompt: 100, expect: { outputCostPerImage: price }, media: { images: 1 } };
  });
}

/** The output prices where the table names the price of a picture alone: those of its tokens stand in the section's words, the
 *  picture's for Standard only. */
function besidePictures(section, tier) {
  const words = section.replace(/\s+/g, ' ');
  const [, standard, flex, priority] = need(
    /Text output is priced at \$([\d.]+) per 1M tokens \(\$([\d.]+) per 1M tokens for Batch and Flex, and \$([\d.]+) per 1M tokens for Priority\)/.exec(
      words
    ),
    'the price of text beside pictures'
  );
  const picture = matched(words, /Image output is priced at \$([\d.]+) per 1,000,000 tokens/, 'the price of pictures');
  const text = Number({ flex, priority }[tier] ?? standard);
  return { text, images: times(picture, text / standard) };
}

function google(text, today) {
  const tiers = { Standard: undefined, Flex: 'flex', Priority: 'priority', Batch: null };
  const [out, unread] = [[], []];
  const writes = new RegExp(`(?:Starting ${DATE}, )?cache writes on all Gemini 4 models cost ([\\d.]+)x`, 'i').exec(
    text
  );
  const writeTimes = writes && (!writes[1] || today >= dayOf(writes[1])) ? Number(writes[2]) : null;
  const sections = text.replaceAll('\r', '').split(/^## /m);
  for (const section of sections) {
    const ids = [...(/^\*\[`[\s\S]*?\*$/m.exec(section)?.[0] ?? '').matchAll(/\[`([^`]+)`\]/g)].map((match) =>
      modelId(match[1])
    );
    if (ids.length === 0) continue;
    try {
      if (ids.every((id) => id.startsWith('lyria-'))) {
        out.push(...songs(section, ids));
        continue;
      }
      const [found, modes] = [[], section.split(/^(Standard|Batch|Flex|Priority)$/m)];
      if (modes.length === 1) throw new Unread('no Standard price');
      for (let index = 1; index < modes.length; index += 2) {
        const tier = tiers[modes[index]];
        if (tier === null) continue;
        const rows = rowsOf(modes[index + 1]);
        const price = (label) => {
          const cell = rows.find((cells) => cells[0]?.startsWith(label))?.at(-1);
          if (/^\$[\d.]+ per image\*$/.test(cell)) return besidePictures(section, tier);
          return cell && googlePrices(cell, today);
        };
        // The mark of the Gemini 4 models, Helium among them.
        const implicitOnly = rows.some((cells) => cells.at(-1)?.includes('Implicit caching only'));
        const [input, output, cached] = [
          price('Input price'),
          price('Output price'),
          price('Context caching price') ?? {},
        ];
        // A speech model writes audio alone.
        if (output) output.text ??= output.audio;
        if (input?.text === undefined || output?.text === undefined) throw new Unread('no price for text');
        const rates = (length) => ({
          [INPUT]: input[`${length}text`] ?? null,
          [OUTPUT]: output[`${length}text`] ?? null,
          [CACHE_READ]: cached[`${length}text`] ?? null,
          [CACHE_WRITE]: implicitOnly && writeTimes ? times(input[`${length}text`] ?? null, writeTimes) : null,
          inputAudioCostPerM: input[`${length}audio`] ?? null,
          cacheReadAudioCostPerM: cached[`${length}audio`] ?? null,
        });
        // Antigravity names a model without the `-preview` of its API id.
        for (const model of new Set(ids.flatMap((id) => [id, id.replace(/-preview$/, '')]))) {
          const base = { provider: 'gemini', model, tier };
          found.push(...at(input.above ? [input.above] : ANY_LENGTH, { ...base, expect: rates('') }));
          if (input.above) found.push({ ...base, prompt: input.above + 1, expect: rates('long ') });
          if (output.images)
            found.push({
              ...base,
              prompt: 100,
              expect: { outputImageCostPerM: output.images },
              media: { outputImageTokens: 1 },
            });
        }
      }
      out.push(...found);
    } catch (error) {
      if (!(error instanceof Unread)) throw error;
      unread.push(...ids.map((model) => ({ provider: 'gemini', model, why: error.message })));
    }
  }
  need(out, 'a model price');
  const tools = need(
    sections.find((section) => section.startsWith('Pricing for tools')),
    'the tool prices'
  );
  const fee = matched(
    tools,
    /Gemini 3 and newer models:[^$]*?then \$([\d.]+) per 1,000 requests/,
    'the Google Search fee'
  );
  out.push(searchFee('gemini', out[0].model, perThousand(fee)));
  return Object.assign(out, { unread });
}

function meta(text) {
  const out = [];
  for (const table of tables(text)) {
    const [, short, long] = table.columns;
    if (table.columns[0] !== 'Usage' || !short?.includes('per 1M tokens')) continue;
    const models = need(
      [...table.label.matchAll(/`(muse-[\w.-]+)`/g)].map((match) => modelId(match[1])),
      'the models of a price table'
    );
    const bound = long && count(matched(long, /^Over (\d+)K input tokens/, 'the long-prompt threshold')) * 1000;
    const rate = (label, column) =>
      usd(
        need(
          table.rows.find((row) => row[0] === label),
          `the ${label} price`
        )[column]
      );
    const rates = (column) => ({
      [INPUT]: rate('Input', column),
      [OUTPUT]: rate('Output', column),
      [CACHE_READ]: rate('Cached input', column),
    });
    for (const model of models) {
      const base = { provider: 'muse-code-oauth', model };
      out.push(...at(bound ? [bound] : ANY_LENGTH, { ...base, expect: rates(1) }));
      if (bound) out.push({ ...base, prompt: bound + 1, expect: rates(2) });
    }
  }
  // Its web search fee is left out: Mixdog runs no web search on Meta's models.
  return need(out, 'a model price');
}

const DAYS = ['mon', 'tue', 'wed', 'thu', 'fri', 'sat', 'sun'];
/** Hours of a week from Monday 00:00 UTC on `days` in any of `ranges` (`[from, to)`). */
const weekHours = (days, ranges) =>
  Array.from({ length: 168 }, (_, hour) => hour).filter(
    (hour) =>
      days.includes(DAYS[Math.floor(hour / 24)]) && ranges.some(([from, to]) => hour % 24 >= from && hour % 24 < to)
  );

/** A model with peak hours: its rates in one peak and one other hour, and the hours themselves. */
function peaked(base, peak, off, hours) {
  const other = need(
    [...Array(168).keys()].filter((hour) => !hours.includes(hour)),
    'an off-peak hour'
  )[0];
  return [
    ...at(ANY_LENGTH, { ...base, note: 'peak', hour: need(hours, 'the peak hours')[0], expect: peak }),
    ...at(ANY_LENGTH, { ...base, note: 'off-peak', hour: other, expect: off }),
    { ...base, week: hours },
  ];
}

function deepseek(text) {
  const rows = [...text.matchAll(/<tr>(.*?)<\/tr>/gs)].map((row) =>
    [...row[1].matchAll(/<td[^>]*>(.*?)<\/td>/gs)].map((cell) => plain(cell[1]))
  );
  const models = need(
    rows.find((row) => row[0] === 'MODEL'),
    'the model row'
  )
    .slice(1)
    .map(modelId);
  const labels = {
    '1M INPUT TOKENS(CACHE HIT)': CACHE_READ,
    '1M INPUT TOKENS(CACHE MISS)': INPUT,
    '1M OUTPUT TOKENS': OUTPUT,
  };
  const prices = { PEAK: models.map(() => ({})), 'OFF-PEAK': models.map(() => ({})) };
  let field;
  for (const row of rows) {
    field = labels[row.find((cell) => cell in labels)] ?? field;
    const when = row.find((cell) => cell in prices);
    if (!when) continue;
    models.forEach((_, index) => {
      prices[when][index][need(field, 'a price label')] = usd(row.at(index - models.length));
    });
  }
  const form = /Peak hours are (\d\d):00 - (\d\d):00 and (\d\d):00 - (\d\d):00 UTC, Monday through Friday/;
  const [, ...bounds] = need(form.exec(text), 'the peak hours').map(Number);
  const hours = weekHours(DAYS.slice(0, 5), [bounds.slice(0, 2), bounds.slice(2, 4)]);
  for (const set of Object.values(prices).flat())
    if (Object.keys(set).length !== 3) throw new Unread('a price row not found');
  const legacy = matched(
    text,
    /The legacy names (.*?) are still accepted.*?billed at the Flash price/s,
    'the legacy names'
  );
  const flash = models.findIndex((model) => model.endsWith('-flash'));
  const named = models.map((model, index) => [model, index]);
  if (flash >= 0)
    named.push(...[...legacy.matchAll(/<code>(.*?)<\/code>/g)].map((match) => [modelId(match[1]), flash]));
  return named.flatMap(([model, index]) =>
    peaked({ provider: 'deepseek', model }, prices.PEAK[index], prices['OFF-PEAK'][index], hours)
  );
}

function opencodeGo(text) {
  return need(JSON.parse(text).data, 'the model list').flatMap((row) => {
    const base = { provider: 'opencode-go', model: modelId(row.id) };
    const { input, output } = row.cost?.text ?? {};
    if (typeof input?.price !== 'number' || typeof output?.price !== 'number')
      throw new Unread(`the price of ${base.model} not found`);
    const write = (cache) =>
      (typeof cache?.write === 'object' ? (cache.write['5m'] ?? cache.write['30m']) : cache?.write) ?? null;
    const rates = (from, to) => ({
      [INPUT]: from.price,
      [OUTPUT]: to.price,
      [CACHE_READ]: from.cache?.read ?? null,
      [CACHE_WRITE]: write(from.cache),
    });
    const flat = rates(input, output);
    if (row.cost.multipliers) {
      const [{ when, factor }, ...more] = row.cost.multipliers;
      const ranges = when?.any?.map(({ all }) =>
        [all?.[0]?.utc_hours?.gte, all?.[1]?.utc_hours?.lt].map((time) =>
          Number(/^(\d\d):00$/.exec(time)?.[1] ?? Number.NaN)
        )
      );
      if (more.length || !(factor > 0) || !when?.utc_days?.in || !ranges?.flat().every(Number.isFinite))
        throw new Unread(`the peak hours of ${base.model} have another form`);
      const peak = Object.fromEntries(Object.entries(flat).map(([key, rate]) => [key, times(rate, factor)]));
      return peaked(base, peak, flat, weekHours(when.utc_days.in, ranges));
    }
    const [longIn, longOut] = [input.overrides?.[0], output.overrides?.[0]];
    if (!longIn && !longOut) return at(ANY_LENGTH, { ...base, expect: flat });
    if (input.overrides?.length > 1 || output.overrides?.length > 1)
      throw new Unread(`${base.model} has more than one long-prompt price`);
    const above = need(longIn?.when?.context?.gt ?? longOut?.when?.context?.gt, 'the long-prompt threshold of a model');
    return [
      { ...base, prompt: above, expect: flat },
      { ...base, prompt: above + 1, expect: rates(longIn ?? input, longOut ?? output) },
    ];
  });
}

function cursor(text) {
  const out = [];
  for (const line of text.split(/\r?\n/).filter((each) => /^\* .*: input /.test(each))) {
    const row =
      /^\* (.+?)( \((?:Fast|fast mode)\))? \([\w. ]+\): input (\S+), cache write (\S+), cache read (\S+), output (\S+)$/.exec(
        line
      );
    if (!row) throw new Unread(`${quote(line)} is not a known form of price`);
    const [, name, fast, ...cells] = row;
    const [input, write, read, output] = cells.map((cell) => (cell === 'free' ? 0 : usd(cell.replace(/\/M$/, ''))));
    const slug = name
      .toLowerCase()
      .replace(/^claude ([\d.]+) (\w+)/, 'claude $2 $1')
      .replaceAll(' ', '-');
    const model = modelId(slug.startsWith('claude-') ? slug.replaceAll('.', '-') : slug);
    const expect = { [INPUT]: input, [OUTPUT]: output, [CACHE_READ]: read, [CACHE_WRITE]: write };
    out.push(...at(ANY_LENGTH, { provider: 'cursor-oauth', model, tier: fast && 'fast', expect }));
  }
  return need(out, 'a model price');
}

export const SOURCES = [
  { vendor: 'Anthropic', url: 'https://platform.claude.com/docs/en/about-claude/pricing.md', read: anthropic },
  { vendor: 'OpenAI', url: 'https://developers.openai.com/api/docs/pricing.md', read: openai },
  { vendor: 'Google Gemini', url: 'https://ai.google.dev/gemini-api/docs/pricing.md.txt', read: google },
  { vendor: 'xAI', url: 'https://docs.x.ai/developers/pricing.md', read: xai },
  { vendor: 'Meta', url: 'https://dev.meta.ai/docs/pricing-rate-limits.md', read: meta },
  { vendor: 'DeepSeek', url: 'https://api-docs.deepseek.com/quick_start/pricing', read: deepseek },
  { vendor: 'OpenCode Go', url: 'https://opencode.ai/zen/go/v1/models', read: opencodeGo },
  { vendor: 'Cursor', url: 'https://cursor.com/docs/models-and-pricing.md', read: cursor },
];

/** What each page says, and the pages that could not be read; `load(url)` gives a page's text. */
export async function official(load, today) {
  const [stated, unreadPages, unreadModels] = [[], [], []];
  await Promise.all(
    SOURCES.map(async ({ vendor, url, read }) => {
      try {
        const found = read(await load(url), today);
        unreadModels.push(...(found.unread ?? []));
        stated.push(...found.map((each) => ({ ...each, source: url })));
      } catch (error) {
        unreadPages.push({ vendor, url, why: error instanceof Unread ? error.message : quote(error.message) });
      }
    })
  );
  return { stated, unreadPages, unreadModels };
}

// ── the app's side and the comparison ──────────────────────────────────────

/** The requests (`UsageArgs`) that make the app state the rates of `each`. */
export function requestsOf(each, monday, noon) {
  const { provider, model, tier } = each;
  const base = { provider, model, kind: 'api', requestServiceTier: tier, ts: noon };
  if (each.week)
    return Array.from({ length: 168 }, (_, hour) => ({
      ...base,
      uncachedInputTokens: 1,
      ts: monday + (hour + 0.5) * HOUR,
    }));
  if (each.search) return [{ ...base, uncachedInputTokens: 1, reported: { webSearches: 1 } }];
  if (each.media) return [{ ...base, uncachedInputTokens: each.prompt, outputTokens: 1, media: each.media }];
  const audio = Object.keys(AUDIO).some((key) => each.expect[key] != null);
  // One token each of cache read, 5-minute and 1-hour cache write; the prompt is all of them.
  return [
    {
      ...base,
      uncachedInputTokens: each.prompt - 3,
      cacheReadTokens: 1,
      cacheWriteTokens: 2,
      cacheWrite1hTokens: 1,
      outputTokens: 1,
      reported: audio ? { audioInputTokens: 1, audioCacheReadTokens: 1 } : {},
      ts: each.hour === undefined ? noon : monday + (each.hour + 0.5) * HOUR,
    },
  ];
}

const same = (ours, theirs) =>
  ours !== null && (ours === theirs || Math.abs(ours - theirs) <= 1e-9 * Math.max(1, Math.abs(theirs)));

function hoursText(hours) {
  const days = DAYS.map((day, index) => [
    day,
    hours
      .filter((hour) => Math.floor(hour / 24) === index)
      .map((hour) => hour % 24)
      .join(' '),
  ]);
  return (
    days
      .filter(([, text]) => text)
      .map(([day, text]) => `${day} ${text}`)
      .join('; ') || 'none'
  );
}

/** Every value that differs, once; `rates` answers `requestsOf` of every statement in order. A model the app cannot price is `unpriced`. */
export function compare(stated, rates) {
  const [differences, unpriced, checked] = [new Map(), new Set(), new Map()];
  let next = 0;
  for (const each of stated) {
    const answers = rates.slice(next, next + (each.week ? 168 : 1));
    next += answers.length;
    const id = `${each.provider}/${each.model}`;
    if (answers[0].unpricedReason === 'model-not-found') {
      unpriced.add(id);
      continue;
    }
    if (neverSent(each) && answers[0][INPUT] == null && answers[0][OUTPUT] == null) {
      unpriced.add(`${id} (${each.tier})`);
      continue;
    }
    checked.set(id, each.source);
    const terms = [each.tier, each.note, !ANY_LENGTH.includes(each.prompt) && each.prompt && `prompt of ${each.prompt}`]
      .filter(Boolean)
      .join(', ');
    const differs = (field, ours, theirs) => {
      const row = { model: id, terms, field, ours, official: theirs, source: each.source };
      differences.set(JSON.stringify(row), row);
    };
    if (each.week) {
      const base = Math.min(...answers.map((answer) => answer[INPUT]));
      const ours = hoursText(answers.flatMap((answer, hour) => (answer[INPUT] > base ? [hour] : [])));
      if (ours !== hoursText(each.week)) differs('peak hours (UTC)', ours, hoursText(each.week));
      continue;
    }
    for (const [field, theirs] of Object.entries(each.expect)) {
      if (theirs === null) continue;
      const ours = answers[0][field in AUDIO && !(field in answers[0]) ? AUDIO[field] : field] ?? null;
      if (!same(ours, theirs)) differs(field, ours, theirs);
    }
  }
  return { differences: [...differences.values()], unpriced: [...unpriced], checked };
}

/** Splits off the differences noted in price-check-known.json whose end date has not passed and whose two values still hold. */
export function setAside(differences, known, today) {
  const note = (row) =>
    known.find(
      (each) =>
        each.reason &&
        today <= each.until &&
        ['model', 'terms', 'field', 'ours', 'official'].every((key) => each[key] === row[key])
    );
  return {
    open: differences.filter((row) => !note(row)),
    noted: differences.filter(note).map((row) => ({ ...row, ...note(row) })),
  };
}

function ask(question, probe) {
  const core = fileURLToPath(new URL('../native/core/', import.meta.url));
  const [command, args] = probe
    ? [probe, []]
    : ['cargo', ['run', '--quiet', '--locked', '-p', 'mixdog-ai', '--example', 'price_probe']];
  const run = spawnSync(command, args, {
    cwd: core,
    env: { ...process.env, __CARGO_TEMPORARY_BUILD_DIR_NEW_LAYOUT_OPT_OUT: '1' },
    input: JSON.stringify(question),
    encoding: 'utf8',
    maxBuffer: 1 << 28,
    stdio: ['pipe', 'pipe', 'inherit'],
  });
  if (run.status !== 0)
    throw new Error(`the app's prices could not be read: ${run.error?.message ?? `exit ${run.status}`}`);
  return JSON.parse(run.stdout);
}

async function load(url) {
  for (let attempt = 1; ; attempt++) {
    try {
      const response = await fetch(url, {
        headers: { 'User-Agent': 'mixdog-price-check' },
        signal: AbortSignal.timeout(30_000),
      });
      if (!response.ok) throw new Error(`HTTP ${response.status}`);
      return await response.text();
    } catch (error) {
      if (attempt === 3) throw error;
      await new Promise((resolve) => setTimeout(resolve, attempt * 2_000));
    }
  }
}

function markdown(rows) {
  const value = (each) => (each === null ? 'none' : typeof each === 'number' ? `$${each}` : each);
  return [
    '| Model | Terms | Field | Mixdog | Official | Source |',
    '| --- | --- | --- | --- | --- | --- |',
    ...rows.map(
      (row) =>
        `| \`${row.model}\` | ${row.terms} | ${row.field} | ${value(row.ours)} | ${value(row.official)} | ${row.source} |`
    ),
  ];
}

export function reportOf({ open, noted, unreadPages, unreadModels, leftOut, unpriced, unlisted, checked, today }) {
  const list = (title, lines) => (lines.length ? ['', `## ${title}`, '', ...lines] : []);
  return [
    `# Price check of ${today}`,
    '',
    `${checked.size} models compared, ${open.length} values differ, ${unreadModels.length} models could not be read. Rates per million tokens, fees per call, in US dollars.`,
    ...list('Differences', open.length ? markdown(open) : []),
    ...list(
      'Known differences',
      noted.flatMap((row) => [
        ...(row === noted[0] ? markdown(noted) : []),
        `\n\`${row.model}\` ${row.field}: ${row.reason} (until ${row.until})`,
      ])
    ),
    ...list(
      'NOT CHECKED: pages that could not be read',
      unreadPages.map((page) => `- ${page.vendor}: ${page.why} (${page.url})`)
    ),
    ...list(
      'NOT CHECKED: models whose official price could not be read',
      unreadModels.map((each) => `- \`${each.model}\`: ${each.why}`)
    ),
    ...list(
      'Not checked: known, with the reason',
      leftOut.map(
        (note) => `- ${note.unread.map((id) => `\`${id}\``).join(', ')}: ${note.reason} (until ${note.until})`
      )
    ),
    ...list(
      'Not checked: on the official page, without a price in Mixdog',
      unpriced.length ? [unpriced.map((id) => `\`${id}\``).join(', ')] : []
    ),
    ...list(
      'Not checked: in the catalogue, without a price read from the official page',
      unlisted.length ? [unlisted.map((id) => `\`${id}\``).join(', ')] : []
    ),
    ...list(
      'Not checked: no official source',
      UNCHECKABLE.map((line) => `- ${line}`)
    ),
    '',
  ].join('\n');
}

async function main(args) {
  const option = (name) => (args.includes(name) ? args[args.indexOf(name) + 1] : undefined);
  const date = option('--date');
  const now = date ? new Date(date.includes('T') ? date : `${date}T12:00:00Z`) : new Date();
  // Google's days, the only ones a page dates its prices by, are those of the US Pacific time zone.
  const today = new Intl.DateTimeFormat('en-CA', { timeZone: 'America/Los_Angeles' }).format(now);
  const monday = Date.UTC(now.getUTCFullYear(), now.getUTCMonth(), now.getUTCDate() - ((now.getUTCDay() + 6) % 7));
  const known = JSON.parse(readFileSync(new URL('./price-check-known.json', import.meta.url), 'utf8'));
  const { stated, unreadPages, unreadModels: strange } = await official(load, today);
  const providers = ['anthropic', 'openai', 'gemini', 'xai', 'muse-code-oauth', 'deepseek', 'opencode-go-oauth'];
  const answer = ask(
    { requests: stated.flatMap((each) => requestsOf(each, monday, now.getTime())), providers },
    option('--probe')
  );
  const { differences, unpriced, checked } = compare(stated, answer.rates);
  const { open, noted } = setAside(differences, known, today);
  const seen = (provider, id) => checked.has(`${provider.replace(/^opencode-go-oauth$/, 'opencode-go')}/${id}`);
  const unlisted = providers.flatMap((provider) =>
    (answer.models[provider] ?? [])
      .filter((id) => /^[\w.@/-]+$/.test(id) && !seen(provider, id))
      .map((id) => `${provider}/${id}`)
  );
  const leftOut = known.filter((note) => note.unread && today <= note.until);
  const unreadModels = strange.filter(
    (each) => !leftOut.some((note) => note.unread.includes(`${each.provider}/${each.model}`))
  );
  const report = reportOf({ open, noted, unreadPages, unreadModels, leftOut, unpriced, unlisted, checked, today });
  console.log(report);
  if (process.env.GITHUB_STEP_SUMMARY) appendFileSync(process.env.GITHUB_STEP_SUMMARY, report);
  if (open.length && option('--report')) writeFileSync(option('--report'), report);
  return open.length ? 1 : unreadPages.length + unreadModels.length ? 2 : 0;
}

if (process.argv[1] && pathToFileURL(process.argv[1]).href === import.meta.url) {
  process.exitCode = await main(process.argv.slice(2));
}
