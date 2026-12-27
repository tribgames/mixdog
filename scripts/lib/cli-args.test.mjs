import assert from 'node:assert/strict';
import test from 'node:test';
import { argValue, hasFlag, intArg } from './cli-args.mjs';

test('argValue reads both the separated and the joined option form', () => {
  const argv = ['node', 'bench.mjs', '--model', 'opus', '--round=3', '--trailing'];
  assert.equal(argValue('--model', null, argv), 'opus');
  assert.equal(argValue('--round', null, argv), '3');
  assert.equal(argValue('--missing', null, argv), null);
  assert.equal(argValue('--missing', 'fallback', argv), 'fallback');
  // An explicit `undefined` fallback takes the parameter default, so a
  // missing option always reads as null rather than undefined.
  assert.equal(argValue('--missing', undefined, argv), null);
});

test('argValue falls back when the separated form has no value left', () => {
  assert.equal(argValue('--save', 'default', ['node', 'bench.mjs', '--save']), 'default');
  // An empty joined value is a value, not a missing option.
  assert.equal(argValue('--save', 'default', ['node', 'bench.mjs', '--save=']), '');
  // The next argument is taken verbatim, even when it looks like a flag.
  assert.equal(argValue('--save', null, ['node', 'bench.mjs', '--save', '--json']), '--json');
});

test('hasFlag reports presence only', () => {
  const argv = ['node', 'bench.mjs', '--json', '--limit=5'];
  assert.equal(hasFlag('--json', argv), true);
  assert.equal(hasFlag('--limit', argv), false);
  assert.equal(hasFlag('--quiet', argv), false);
});

test('intArg accepts positive integers and keeps the fallback otherwise', () => {
  assert.equal(intArg('--limit', 30, ['node', 'diag.mjs', '--limit', '5']), 5);
  assert.equal(intArg('--limit', 30, ['node', 'diag.mjs', '--limit=12']), 12);
  assert.equal(intArg('--limit', 30, ['node', 'diag.mjs']), 30);
  assert.equal(intArg('--limit', 30, ['node', 'diag.mjs', '--limit', 'abc']), 30);
  assert.equal(intArg('--limit', 30, ['node', 'diag.mjs', '--limit', '0']), 30);
  assert.equal(intArg('--limit', 30, ['node', 'diag.mjs', '--limit', '-4']), 30);
  // parseInt stops at the first non-digit, as the CLIs have always accepted.
  assert.equal(intArg('--limit', 30, ['node', 'diag.mjs', '--limit', '7x']), 7);
});
