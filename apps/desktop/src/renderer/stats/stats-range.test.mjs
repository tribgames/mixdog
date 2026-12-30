import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';

import { figuresOfDay, sharedFigures } from '../test-support/shared-stats-fixture.mjs';
import { readStatsFigures } from './stats-figures.ts';
import { daysIn, rangeAnswer, rangeFigures } from './stats-range.ts';

const read = (name) => JSON.parse(readFileSync(new URL(`../test-support/${name}.json`, import.meta.url), 'utf8'));
/** What the server made of made-up reports: `7`, `1` and the closed days of that week. It made `7` with the open day as
 *  its last, told as `1` tells it: the sum is checked over the same seven points, though the app chooses no open day. */
const FILES = read('shared-stats-days');
const SWEET = read('shared-stats-sweet');

const week = readStatsFigures(FILES[7], 7);
const told = (startDay, endDay) =>
  rangeAnswer(
    daysIn({ startDay, endDay }).map((day) => {
      const span = day === FILES[1].to ? 1 : day;
      return readStatsFigures(FILES[span], span);
    }),
    { startDay, endDay },
    week
  );
const plain = (value) => JSON.parse(JSON.stringify(value));
/** The rows without what moved, by what they are of. */
const rowsOf = (rows, keyOf) =>
  new Map(rows.map((row) => [keyOf(row), plain(row)]).sort(([a], [b]) => (a < b ? -1 : 1)));

test('seven days somebody chooses have the medians and the curves that the server has of them', () => {
  const chosen = told(FILES[7].from, FILES[7].to);
  const courses = ({ kept = [], taskMs = [], tokS = [] }) =>
    [kept, taskMs, tokS].map((course) => Array.from({ length: 7 }, (_, at) => course[at] ?? null));
  const modelOf = ({ model }) => model;
  const tables = ({ speed, trend, sweet, value }) => ({
    speed: [...speed].map(([agent, rows]) => [
      agent,
      rowsOf(
        rows.map(({ effort: _, ...row }) => row),
        modelOf
      ),
    ]),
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
    value: rowsOf(value, ({ provider, tier }) => `${provider} ${tier}`),
  });
  const [mine, server] = [chosen, week].map(tables);
  for (const [name, table] of Object.entries(server)) {
    assert.ok([...table].length, name);
    assert.deepEqual(mine[name], table, name);
  }
});

test('the closed days of a week have the shares that the server has of them, to their rounding', () => {
  const days = daysIn({ startDay: FILES[7].from, endDay: FILES[7].to });
  const chosen = told(days[0], days.at(-2));
  const near = (mine, server, by, what) => {
    assert.deepEqual([...mine.keys()], [...server.keys()], what);
    for (const [key, row] of server)
      for (const part of ['share', 'on', 'used'])
        if (part in row)
          assert.ok(
            Math.abs(mine.get(key)[part] - row[part]) <= by,
            `${what} ${key}: ${mine.get(key)[part]}, ${row[part]}`
          );
  };
  const compare = (what, by, tableOf, keyOf) => {
    const [mine, server] = [chosen, week].map((figures) => rowsOf(tableOf(figures), keyOf));
    assert.ok(server.size, what);
    near(mine, server, by, what);
  };
  // Those of requests weigh each day by how many it had, which its file does not say.
  for (const agent of ['all', 'lead'])
    compare(
      agent,
      2,
      ({ share }) => share.get(agent),
      ({ model }) => model
    );
  compare(
    'plans',
    0.2,
    ({ plans }) => plans,
    ({ provider }) => provider
  );
  compare(
    'tiers',
    0.2,
    ({ plans }) => plans.flatMap(({ provider, tiers }) => tiers.map((tier) => ({ ...tier, provider }))),
    ({ provider, tier }) => `${provider} ${tier}`
  );
  compare(
    'mix',
    0.2,
    ({ mix }) => mix,
    ({ members }) => members.join(' ')
  );
  for (const kind of ['extensions', 'connectors'])
    compare(
      kind,
      1,
      (figures) => figures[kind],
      ({ id }) => id
    );
  assert.ok(chosen.share.get('all').every((row) => row.move === undefined));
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
