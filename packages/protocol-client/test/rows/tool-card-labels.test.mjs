import { test } from 'node:test';
import assert from 'node:assert/strict';
import { deriveToolCardModel } from '../../src/rows/tool-card-model.mjs';
import { summarizeToolArgs } from '../../src/rows/tool-surface.mjs';

const C = (name, args, result, extra = {}) => deriveToolCardModel({ name, args, result, rawResult: result, ...extra });
const FAILED = { isError: true, callErrorCount: 1 };

test('failed effects do not claim success', () => {
  const load = C('load_tool', { names: ['browser'] }, 'Error: Tool not found', FAILED);
  assert.equal(load.labelText, 'Failed while loading browser');
  const patch = '*** Begin Patch\n*** Add File: a.ts\n+x\n*** End Patch';
  assert.equal(C('apply_patch', { patch }, 'Error: bad', FAILED).labelText, 'Failed while creating 1 file');
  assert.equal(C('apply_patch', { patch }, 'Created: a.ts').labelText, 'Created 1 file');
  const aggregate = deriveToolCardModel({
    aggregate: true,
    isError: true,
    count: 1,
    completedCount: 1,
    errorCount: 1,
    categories: {},
    doneCategories: {
      k: {
        category: 'Patch',
        active: 'Creating',
        done: 'Created',
        noun: 'file',
        pluralNoun: 'files',
        count: 1,
        effect: true,
      },
    },
  });
  assert.equal(aggregate.labelText, 'Failed while creating 1 file');
  assert.equal(aggregate.detailLine, 'Failed');
});

test('a description that says nothing leaves the command shown', () => {
  assert.equal(summarizeToolArgs('shell', { command: 'npm test', description: 'Run the tests' }), 'Run the tests');
  for (const description of [' \n', '', 3, null, { text: 'x' }]) {
    assert.equal(summarizeToolArgs('shell', { command: 'npm test', description }), 'npm test');
    assert.equal(summarizeToolArgs('bash', { cmd: 'npm test', description }), 'npm test');
  }
});
