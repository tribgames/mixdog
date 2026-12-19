import assert from 'node:assert/strict';
import test from 'node:test';

const { TranscriptFlowModel } = await import('./transcript-flow-virtualizer.ts');
const { noteCarried } = await import('./list-carry.ts');

const reply = (n, turn, version = 0) => ({
  _tag: 'AssistantPart',
  key: `r${n}`,
  turnKey: `t${turn}`,
  version,
  item: { id: `r${n}`, kind: 'assistant', text: `reply ${n}.${version}` },
});

const follow = (model) =>
  model.computeWindow({
    scrollTop: Math.max(0, model.totalRowsHeight() - 900),
    scrollInset: 0,
    viewportHeight: 900,
    bottomInset: 0,
    following: true,
    selectionPinned: [],
    activeIndexes: [model.count - 1],
  });

test('a streaming tick on 2,000 rows estimates as many rows as changed, not every row', () => {
  let calls = 0;
  const estimateRow = (index) => {
    calls += 1;
    return 40 + (index % 7);
  };
  let rows = Array.from({ length: 2_000 }, (_, n) => reply(n, n >> 2));
  const model = new TranscriptFlowModel();
  model.setRows(rows, estimateRow);
  follow(model);
  const tick = (next, size) => {
    noteCarried(next, rows, next.length - 1);
    rows = next;
    calls = 0;
    model.setRows(rows, estimateRow);
    model.totalExtent(0);
    const win = follow(model);
    model.topSpacerHeight(win.start);
    model.bottomSpacerHeight(win.end, 0);
    model.setMeasuredSize(rows.at(-1).key, size);
    model.totalExtent(0);
    follow(model);
    return calls;
  };
  for (let step = 1; step <= 5; step += 1) {
    const last = rows.at(-1);
    const grown = tick([...rows.slice(0, -1), reply(Number(last.key.slice(1)), 499, step)], 80 + step);
    assert.ok(grown <= 1, `the live row growing estimates ${grown} rows`);
  }
  const appended = tick([...rows, reply(2_000, 500)], 64);
  assert.ok(appended <= 1, `a row appended estimates ${appended} rows`);
  calls = 0;
  model.setMeasuredSize(rows[10].key, 120);
  follow(model);
  assert.equal(calls, 0, 'a row measured above estimates no row again');
});

function random(seed) {
  let state = seed >>> 0;
  return () => {
    state = (Math.imul(state, 1664525) + 1013904223) >>> 0;
    return state / 2 ** 32;
  };
}

/** Estimates that read the row before (a step above it) and the rows after (a turn's last reply carries more), at a
 *  width: what the list's own estimates read. */
function estimator(state) {
  const lastOfTurn = (rows, index) => rows[index + 1]?.turnKey !== rows[index].turnKey;
  const estimateRow = (index) => {
    const rows = state.rows;
    const row = rows[index];
    const own = 30 + ((Number(row.key.slice(1)) * 7 + row.version * 13) % 50);
    const step = index > 0 && rows[index - 1].turnKey === row.turnKey ? 6 : 0;
    return own + step + (lastOfTurn(rows, index) ? 11 : 0) + Math.round(state.width / 100);
  };
  return Object.assign(estimateRow, {
    epoch: () => state.width,
    changedBefore: (rows, prior, kept) => {
      for (let index = 0; index < kept; index += 1) {
        if (lastOfTurn(rows, index) !== lastOfTurn(prior, index)) return index;
      }
      return kept;
    },
  });
}

test('offsets carried through rows, measurements and widths are the ones a new model takes', () => {
  for (const seed of [1, 7, 42, 645]) {
    const next = random(seed);
    const state = { rows: [], width: 800 };
    const estimateRow = estimator(state);
    let serial = 0;
    let turn = 0;
    const fresh = (count) =>
      Array.from({ length: count }, () => {
        if (next() < 0.3) turn += 1;
        serial += 1;
        return reply(serial, turn);
      });
    state.rows = fresh(300);
    const model = new TranscriptFlowModel();
    model.setRows(state.rows, estimateRow);
    for (let step = 0; step < 400; step += 1) {
      const roll = next();
      if (roll < 0.4) {
        const prior = state.rows;
        const kept = Math.floor(next() * (prior.length + 1));
        const tail = prior.slice(kept).flatMap((row) => {
          const fate = next();
          if (fate < 0.15) return [];
          return [fate < 0.5 ? { ...row, version: row.version + 1 } : row];
        });
        const rows = [...prior.slice(0, kept), ...tail, ...fresh(Math.floor(next() * 4))];
        if (next() < 0.5) noteCarried(rows, prior, kept);
        state.rows = rows;
        model.setRows(rows, estimateRow);
      } else if (roll < 0.8) {
        if (state.rows.length === 0) continue;
        const row = state.rows[Math.floor(next() * state.rows.length)];
        model.setMeasuredSize(row.key, 20 + Math.floor(next() * 200));
      } else if (roll < 0.9) {
        state.width = 600 + Math.floor(next() * 600);
        if (next() < 0.5) {
          const keep = new Set(state.rows.filter(() => next() < 0.2).map((row) => row.key));
          model.clearMeasuredExcept(keep);
        }
      } else {
        model.clearMeasuredExcept();
      }
      if (next() < 0.5) follow(model);
      const expected = new TranscriptFlowModel();
      expected.setRows(state.rows, estimator({ ...state }));
      for (const row of state.rows) {
        const size = model.measuredSize(row.key);
        if (size !== undefined) expected.setMeasuredSize(row.key, size);
      }
      assert.deepEqual(model.getMeasurements(), expected.getMeasurements(), `seed ${seed}, step ${step}`);
      assert.equal(model.totalRowsHeight(), expected.totalRowsHeight(), `seed ${seed}, step ${step}: total`);
    }
  }
});
