import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';

import { figuresOfDay, sharedFigures } from '../test-support/shared-stats-fixture.mjs';
import { plansOf, readStatsFigures } from './stats-figures.ts';
import { daysIn, rangeAnswer, rangeFigures } from './stats-range.ts';

const read = (name) => JSON.parse(readFileSync(new URL(`../test-support/${name}.json`, import.meta.url), 'utf8'));
/** The server's `sample/span.json`: what it made of made-up reports, `7` and the file of each of its days. One day has
 *  no file, one has no `perPct`, and a percent of a limit is worth another sum on one. */
const { 7: WEEK, ...DAYS } = read('shared-stats-span');
const SWEET = read('shared-stats-sweet');

const plain = (value) => JSON.parse(JSON.stringify(value));
/** The rows without what moved, by what they are of. */
const rowsOf = (rows, keyOf) =>
  new Map(rows.map(({ move: _, ...row }) => [keyOf(row), plain(row)]).sort(([a], [b]) => (a < b ? -1 : 1)));

test('seven days somebody chooses have the limits, kept code, times, tokens and values that the server has of them', () => {
  const week = readStatsFigures(WEEK, 7);
  const range = { startDay: WEEK.from, endDay: WEEK.to };
  const files = daysIn(range).map((day) => readStatsFigures(DAYS[day], day));
  assert.equal(files.filter((file) => !file).length, 1, 'one day has no file');
  const chosen = rangeAnswer(files, range, week);
  const courses = ({ kept = [], taskMs = [], tokS = [] }) =>
    [kept, taskMs, tokS].map((course) => Array.from({ length: 7 }, (_, at) => course[at] ?? null));
  const modelOf = ({ model }) => model;
  const byAgent = (tables, read) =>
    new Map(
      [...tables].sort(([a], [b]) => (a < b ? -1 : 1)).map(([agent, rows]) => [agent, rowsOf(rows.map(read), modelOf)])
    );
  // Not the shares of the models nor the effort beside one: the server sums requests and installs for those.
  const tables = ({ mix, plans, extensions, connectors, speed, trend, sweet }) => ({
    mix: rowsOf(mix, ({ members }) => members.join(' ')),
    plans: rowsOf(
      plans.map(({ tiers, ...row }) => ({ ...row, tiers: tiers.toSorted((a, b) => (a.tier < b.tier ? -1 : 1)) })),
      ({ provider }) => provider
    ),
    extensions: rowsOf(extensions, ({ id }) => id),
    connectors: rowsOf(connectors, ({ id }) => id),
    speed: byAgent(speed, ({ effort: _, ...row }) => row),
    trend: rowsOf(
      trend.map(({ model, efforts, ...own }) => ({
        ...{ model, own: courses(own) },
        efforts: efforts.map(({ effort, ...one }) => [effort, courses(one)]),
      })),
      modelOf
    ),
    sweet: rowsOf(
      sweet.map(({ effort: _, ...row }) => row),
      modelOf
    ),
  });
  const [mine, server] = [chosen, week].map(tables);
  for (const [name, table] of Object.entries(server)) {
    assert.ok([...table].length, name);
    assert.deepEqual(mine[name], table, name);
  }
  // The shares of one day alone are those of its file.
  for (const day of files.filter((file) => file)) {
    const shares = ({ share }) =>
      plain([...share].map(([agent, rows]) => [agent, rows.map((row) => [row.model, row.share])]));
    assert.deepEqual(shares(rangeFigures([day], { startDay: WEEK.from, endDay: WEEK.from })), shares(day));
  }
  // The server takes the worth of the days before it is rounded: the last digit may be one off.
  const values = ({ value }) => rowsOf(value, ({ provider, tier }) => `${provider} ${tier}`);
  const [own, told] = [chosen, week].map(values);
  assert.ok(told.size);
  assert.deepEqual([...own.keys()], [...told.keys()]);
  for (const [plan, { usd, worth, factor, course }] of told) {
    const row = own.get(plan);
    assert.deepEqual([row.usd, row.course], [usd, course], plan);
    assert.ok(Math.abs(row.worth - worth) <= 1, `${plan} worth ${row.worth}, ${worth}`);
    assert.ok(
      Math.abs(row.factor - factor) <= (factor < 10 ? 0.1 : 1) + 1e-9,
      `${plan} factor ${row.factor}, ${factor}`
    );
  }
});

const MODELS = {
  opus: { model: 'claude-opus-5-5', maker: 'anthropic' },
  astra: { model: 'gpt-6.3-astra', maker: 'openai' },
};
/** A day on which `model` took `limit` of a plan, for 100 kept lines at one effort and for a task. */
function limitsOn(at, perPct, rows) {
  const day = `2026-12-${String(at).padStart(2, '0')}`;
  const efforts = ({ limit }) => ['low', 'high'].map((effort) => ({ effort, kept: 80, limit }));
  return readStatsFigures(
    figuresOfDay(day, {
      perPct,
      speed: { all: rows.map((row) => ({ ...row, taskLimit: row.limit, efforts: [] })) },
      sweet: rows.map((row) => ({ ...row, efforts: efforts(row) })),
    }),
    day
  );
}
/** Of each model its limit per task and per 100 kept lines over the days. */
function limitsOf(days) {
  const range = { startDay: '2026-12-01', endDay: `2026-12-${String(days.length).padStart(2, '0')}` };
  const { speed, sweet } = rangeFigures(days, range);
  return speed.get('all').map(({ model, taskLimit }) => {
    const { efforts } = sweet.find((row) => row.model === model);
    return [taskLimit, efforts[1].limit];
  });
}

test('limits of days on which a percent was worth another sum are told at what it is worth now', () => {
  const opus = (limit) => [{ ...MODELS.opus, limit }];
  const change = (perPct) => [
    limitsOn(1, perPct && { anthropic: 2 }, opus(1.8)),
    limitsOn(2, perPct && { anthropic: 3.8 }, opus(0.95)),
    limitsOn(3, perPct && { anthropic: 3.8 }, []),
  ];
  assert.deepEqual([limitsOf(change(false)), limitsOf(change(true))], [[[1.4, 1.4]], [[0.95, 0.95]]]);
  // Now is the middle of the last seven days that tell a worth, whether the model ran on them or not.
  const later = Array.from({ length: 7 }, (_, at) => limitsOn(at + 2, { anthropic: at < 3 ? 2 : 4 }, []));
  assert.deepEqual(limitsOf([limitsOn(1, { anthropic: 2 }, opus(1)), ...later]), [[0.5, 0.5]]);
});

test('a day or a maker without a worth counts its limits as they are', () => {
  const both = [
    { ...MODELS.astra, limit: 1 },
    { ...MODELS.opus, limit: 1 },
  ];
  const of = (first, second) =>
    limitsOf([limitsOn(1, first, both), limitsOn(2, second, both), limitsOn(3, second, [])]);
  const same = [
    [1, 1],
    [1, 1],
  ];
  assert.deepEqual(of(undefined, undefined), same);
  assert.deepEqual(of(undefined, { anthropic: 4 }), same);
  assert.deepEqual(of({ anthropic: 2 }, { anthropic: 4 }), [
    [1, 1],
    [0.75, 0.75],
  ]);
  for (const bad of ['2', -2, 0, 1e9, null])
    assert.deepEqual(of({ anthropic: bad }, { anthropic: 4 }), same, String(bad));
  assert.deepEqual(of('x', [4]), same);
});

const dayFile = (at, over) => readStatsFigures(figuresOfDay(`2026-12-0${at}`, over), `2026-12-0${at}`);

test('a plan has its own share of each day, and those whose plan is not known stay beside the others', () => {
  const claude = (share, tiers, unknown) => ({ provider: 'anthropic', share, unknown, tiers });
  const gpt = (share) => ({ provider: 'openai', share, tiers: [{ tier: 'plus', share: 100, part: share }] });
  const days = [
    [claude(10, [{ tier: 'max', share: 100, part: 10 }]), gpt(90)],
    [claude(90, [{ tier: 'pro', share: 100, part: 80 }], 10), gpt(10)],
  ];
  const shown = (of) => {
    const files = of.map((rows, at) => dayFile(at + 1, { plans: { rows } }));
    const groups = plansOf(rangeFigures(files, { startDay: '2026-12-01', endDay: '2026-12-02' }));
    return groups.map(({ provider, share, plans }) => [provider, share, ...plans.map((one) => [one.tier, one.share])]);
  };
  assert.deepEqual(shown(days), [
    ['anthropic', 50, ['pro', 40], ['max', 5], ['', 5]],
    ['openai', 50, ['plus', 50]],
  ]);
  // The files of a server that does not tell them.
  const old = days.map((rows) =>
    rows.map(({ unknown: _, tiers, ...row }) => ({ ...row, tiers: tiers.map(({ part: _part, ...one }) => one) }))
  );
  assert.deepEqual(shown(old)[0], ['anthropic', 50, ['pro', 45], ['max', 5]]);
});

test('a day on which nobody had an extension counts, once its file says that it was told', () => {
  const git = [{ id: 'git', on: 90, used: 60, rank: 1 }];
  const over = (more) => {
    const files = [dayFile(1, { extensions: git }), dayFile(2, { extensions: [], ...more })];
    const [{ on, used }] = rangeFigures(files, { startDay: '2026-12-01', endDay: '2026-12-02' }).extensions;
    return [on, used];
  };
  assert.deepEqual(
    [over({ none: ['extensions'] }), over({}), over({ none: 'x' })],
    [
      [45, 30],
      [90, 60],
      [90, 60],
    ]
  );
});

test('the value of a plan over chosen days is made of what it was worth, not of the rounded factors', () => {
  const days = [208, 210].map((worth, at) => {
    const day = `2026-12-0${at + 1}`;
    const value = [{ provider: 'openai', tier: 'plus', usd: 20, worth, factor: Math.round(worth / 20) }];
    return readStatsFigures(figuresOfDay(day, { value }), day);
  });
  const [row] = rangeFigures(days, { startDay: '2026-12-01', endDay: '2026-12-02' }).value;
  assert.deepEqual([row.worth, row.factor, row.course], [209, 10, [10, 11]]);
});

test('a figure is told of the days in which three people had it, and is then the median of all that have it', () => {
  const day = (at, own, few) =>
    readStatsFigures(
      figuresOfDay(`2026-12-0${at}`, { speed: { all: own }, few: { speed: { all: few } } }),
      `2026-12-0${at}`
    );
  const row = (kept, within) => [
    { model: 'm', maker: 'x', kept, ...(within !== undefined && { within: { kept: within } }) },
  ];
  const days = [day(1, [], row(60, 0)), day(2, [], row(70, 9)), day(3, row(90, 2), []), day(4, [], row(50, 5))];
  const keptOf = (from, to) => {
    const range = { startDay: `2026-12-0${from}`, endDay: `2026-12-0${to}` };
    return rangeFigures(days.slice(from - 1, to), range).speed.get('all')?.[0].kept;
  };
  assert.deepEqual([keptOf(1, 2), keptOf(3, 3), keptOf(2, 3), keptOf(1, 4)], [undefined, undefined, 80, 65]);
});

test('the efforts of chosen days have the medians of those days, and the 30-day file alone says which is recommended', () => {
  const { days, efforts } = SWEET.span;
  const model = { model: 'm', maker: 'x' };
  // The file of a day keeps the choice of its time.
  const figures = days.map((own, at) => {
    const day = `2026-12-0${at + 1}`;
    return readStatsFigures(figuresOfDay(day, { sweet: own ? [{ ...model, sweet: 'low', efforts: own }] : [] }), day);
  });
  const range = { startDay: '2026-12-01', endDay: `2026-12-0${days.length}` };
  const month = (sweet) => readStatsFigures(sharedFigures(30, { sweet }), 30);
  for (const [advice, sweet] of [
    [month([{ ...model, sweet: 'high', efforts: [] }]), 'high'],
    [month([{ ...model, sweet: 'max', efforts: [] }]), 'max'],
    [month([{ ...model, sweet: null, efforts: [] }]), undefined],
    [month([{ ...model, efforts: [] }]), undefined],
    [month([]), undefined],
    ['few', undefined],
    ['offline', undefined],
  ]) {
    const [row] = rangeAnswer(figures, range, advice).sweet;
    assert.deepEqual([plain(row.efforts), row.sweet], [efforts, sweet]);
  }
  assert.equal(rangeAnswer(figures, range, undefined), undefined, 'it is waited for');
});
