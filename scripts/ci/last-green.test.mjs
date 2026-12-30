import assert from 'node:assert/strict';
import test from 'node:test';

import { RECONCILE_STEP } from './gate-proof.mjs';
import { GREEN_STEP, lastGreen } from './last-green.mjs';

const step = (name, conclusion = 'success') => ({ name, conclusion });
const full = [
  { name: 'changes', conclusion: 'success', steps: [step(GREEN_STEP)] },
  { name: 'complete', conclusion: 'success', steps: [step(RECONCILE_STEP)] },
];
const partial = [
  { name: 'changes', conclusion: 'success', steps: [step(GREEN_STEP)] },
  { name: 'complete', conclusion: 'success', steps: [step(RECONCILE_STEP, 'skipped')] },
];
// A run that selected from the push before it, and a generated release commit's, which selects nothing.
const unproved = [
  { name: 'changes', conclusion: 'success', steps: [step(GREEN_STEP, 'skipped')] },
  { name: 'complete', conclusion: 'success', steps: [] },
];

/** The base for runs written oldest first as [commit, conclusion, jobs, event]. */
function base(history, options = {}) {
  const jobs = new Map();
  const runs = history
    .map(([sha, conclusion, list, event = 'push'], id) => {
      jobs.set(id, list);
      return { id, head_sha: sha, status: conclusion ? 'completed' : 'in_progress', conclusion, event };
    })
    .reverse();
  const follows = async (_, to) => to === 'head';
  return lastGreen({ head: 'head', runs, jobs: async (id) => jobs.get(id), release: '', follows, ...options });
}

test('a red, skipped-behind or cancelled run is never the start: the last green commit before it is', async () => {
  for (const [name, history, wanted] of [
    // 50754960335, 52013643351, 52689265413: each red, the push after it starts before the red one
    [
      'red full gate',
      [
        ['a', 'success', full],
        ['b', 'failure', full],
      ],
      'a',
    ],
    [
      'red desktop lane, then a red push',
      [
        ['a', 'success', partial],
        ['b', 'failure', partial],
        ['c', 'failure', partial],
      ],
      'a',
    ],
    [
      'cancelled by a newer push',
      [
        ['a', 'success', partial],
        ['b', 'cancelled', partial],
      ],
      'a',
    ],
    [
      'still running',
      [
        ['a', 'success', partial],
        ['b', null, partial],
      ],
      'a',
    ],
    [
      'green again',
      [
        ['a', 'success', full],
        ['b', 'failure', full],
        ['c', 'success', partial],
      ],
      'c',
    ],
    // 50758600610, 52027721393, 52719540299: green by the change of their own push alone
    [
      'green under the old rule',
      [
        ['a', 'success', full],
        ['b', 'failure', full],
        ['c', 'success', unproved],
      ],
      'a',
    ],
  ])
    assert.equal(await base(history), wanted, name);
});

test('a manual full gate proves its commit, a manual run of the lanes does not, and without a proof there is no start', async () => {
  assert.equal(await base([['a', 'success', full, 'workflow_dispatch']]), 'a');
  assert.equal(await base([['a', 'success', partial, 'workflow_dispatch']]), '');
  assert.equal(await base([['a', 'failure', full]]), '');
  assert.equal(await base([]), '');
});

test('the commit of the latest release is a start when it follows the last green run', async () => {
  const history = [['a', 'success', full]];
  const after = async (from, to) => to === 'head' || (from === 'a' && to === 'r');
  assert.equal(await base(history, { release: 'r', follows: after }), 'r');
  assert.equal(await base([...history, ['b', 'success', partial]], { release: 'r', follows: after }), 'b');
  assert.equal(await base([], { release: 'r' }), 'r');
});

test('a green commit that a force push took off main is no start: the push is the full gate', async () => {
  const history = [
    ['a', 'success', full],
    ['b', 'success', partial],
  ];
  const follows = async (from) => from === 'a';
  assert.equal(await base(history, { follows }), '');
  assert.equal(await base([], { release: 'r', follows }), '');
  assert.equal(await base(history, { follows, head: 'b' }), 'b', 'a rerun for the green commit itself');
});

test('for the daily gate only a full gate or a release counts', async () => {
  const history = [
    ['a', 'success', full],
    ['b', 'success', partial],
  ];
  assert.equal(await base(history), 'b');
  assert.equal(await base(history, { full: true }), 'a');
});
