import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { deriveToolCardModel, splitLineDeltaTokens } from '../../src/rows/tool-card-model.mjs';
import { GOLDEN_CASES, GIT_GOLDEN_CASES } from './tool-card-model.golden-cases.mjs';

// Golden models were captured from deriveToolCardModel itself; regenerate the
// JSON only when a case or an intended rendering change lands.
const golden = JSON.parse(
  readFileSync(fileURLToPath(new URL('./tool-card-model.golden.json', import.meta.url)), 'utf8')
);

for (const { result, summary, status } of GIT_GOLDEN_CASES) {
  test(`git card text golden: ${summary} (${status})`, () => {
    const model = deriveToolCardModel({ name: 'git', args: { command: 'git status' }, result, nowMs: 20000 });
    assert.equal(model.resultSummary, summary);
    assert.equal(model.terminalStatus, status);
    assert.equal(model.displayedResultBodyText, result.trimEnd());
    assert.match(model.detailLine, new RegExp(summary.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')));
  });
}

for (const { id, input, options } of GOLDEN_CASES) {
  test(`deriveToolCardModel golden: ${id}`, () => {
    assert.ok(golden[id], `missing golden entry for ${id}`);
    assert.deepEqual(JSON.parse(JSON.stringify(deriveToolCardModel(input, options))), golden[id]);
  });
}

test('a finished card whose result yields no summary shows the result’s first line', () => {
  const card = (name, args, result) => deriveToolCardModel({ name, args, result, nowMs: 20000 });
  const fetched = card('web_fetch', { url: 'https://example.com/a' }, 'Example Domain\nThis domain is for use.');
  assert.equal(fetched.resultSummary, null);
  assert.equal(fetched.detailLine, 'Example Domain');
  const graphed = card('code_graph', { mode: 'outline' }, 'fn main (L1-3)\nfn other (L5-9)');
  assert.equal(graphed.resultSummary, null);
  assert.equal(graphed.detailLine, 'fn main (L1-3)');
});

test('a worktree card fails on a coded refusal and stays completed on a question for the user', () => {
  const card = (args, result) => deriveToolCardModel({ name: 'worktree', args, result, nowMs: 20000 });
  const refused = card(
    { action: 'remove', branch: 'b' },
    '{"ok":false,"code":"WORKTREE_UNMERGED","error":"The worktree branch has commits that are not merged.","next":"x"}'
  );
  assert.equal(refused.terminalStatus, 'failed');
  assert.equal(refused.resultSummary, 'The worktree branch has commits that are not merged.');
  const asked = card(
    { action: 'enter', name: 'feat' },
    '{"ok":false,"code":"WORKTREE_DIRTY_CHOICE","error":"The project folder has uncommitted changes; choose whether to leave them there or carry them into the worktree."}'
  );
  assert.equal(asked.terminalStatus, 'completed');
  assert.match(asked.resultSummary, /^The project folder has uncommitted changes/);
  assert.equal(card({ action: 'list' }, '{"ok":true}').terminalStatus, 'completed');
  const old = deriveToolCardModel({
    name: 'git',
    args: { action: 'worktree', worktree_action: 'remove' },
    result: '{"ok":false,"code":"WORKTREE_UNMERGED","error":"x"}',
    nowMs: 20000,
  });
  assert.equal(old.terminalStatus, 'completed', 'as the old git worktree row read');
});

test('golden file covers exactly the case list', () => {
  assert.deepEqual(Object.keys(golden).sort(), GOLDEN_CASES.map((c) => c.id).sort());
});

test('an injected elapsed formatter writes the time a card shows; without one the card keeps its own', () => {
  const shell = (options) =>
    deriveToolCardModel(
      {
        name: 'shell',
        args: { command: 'ls' },
        result: '[elapsed: 65000 ms]\nfile-a',
        startedAt: 1000,
        completedAt: 5000,
        nowMs: 20000,
      },
      options
    ).detailLine;
  assert.equal(shell({ formatElapsed: (ms) => `<${ms}>` }), '[elapsed: 65000 ms] · <65000>');
  assert.equal(shell(), '[elapsed: 65000 ms] · 1m 5s');
  const running = deriveToolCardModel(
    { name: 'shell', args: { command: 'npm test' }, completedCount: 0, startedAt: 1000, nowMs: 66000 },
    { formatElapsed: (ms) => `<${ms}>` }
  );
  assert.equal(running.detailLine, 'Running · <65000>');
});

test('line delta tokens preserve punctuation and normalize only signed counts', () => {
  const expected = [
    { text: '[' },
    { text: '+2', delta: '+' },
    { text: ' Lines] ' },
    { text: '(' },
    { text: '-3', delta: '-' },
    { text: ' lines)' },
  ];
  assert.deepEqual(splitLineDeltaTokens('[+ 2 Lines] (-3 lines)'), expected);
  assert.deepEqual(splitLineDeltaTokens('report-3.md +2 bytes'), [{ text: 'report-3.md +2 bytes' }]);
  assert.deepEqual(splitLineDeltaTokens(null), []);
});
