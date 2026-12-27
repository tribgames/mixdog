import assert from 'node:assert/strict';
import test from 'node:test';

import { sessionSideDockEntryForSession, withSessionDiff } from './session-side-surface-policy.ts';

const sessionDiff = (sessionId, rel = 'src/a.ts') => ({
  kind: 'diff',
  project: 'C:/p',
  rel,
  source: 'session',
  hash: sessionId,
});

test("a session's diff shows for its own session only; other sessions keep the pane as it was", () => {
  const folded = { open: false, view: 'session-diff', surface: '', diff: null };
  let diffs = new Map();
  diffs = withSessionDiff(diffs, 'alpha', sessionDiff('alpha'));
  // Own session: the diff column is up, in front of the remembered panel.
  const alpha = sessionSideDockEntryForSession(folded, 'alpha', null, diffs.get('alpha'));
  assert.equal(alpha.open, true);
  assert.equal(alpha.surface, 'diff');
  assert.equal(alpha.diff.rel, 'src/a.ts');
  // Another session in the same pane: closed stays closed (the pane entry
  // never absorbed the diff).
  const beta = sessionSideDockEntryForSession(folded, 'beta', null, diffs.get('beta') ?? null);
  assert.strictEqual(beta, folded);
  // Back on the owning session, the same diff returns.
  assert.deepEqual(sessionSideDockEntryForSession(folded, 'alpha', null, diffs.get('alpha')), alpha);
  // Closing drops the session's entry; replacing keeps ONE per session.
  diffs = withSessionDiff(diffs, 'alpha', sessionDiff('alpha', 'src/b.ts'));
  assert.equal(diffs.get('alpha').rel, 'src/b.ts');
  diffs = withSessionDiff(diffs, 'alpha', null);
  assert.equal(diffs.size, 0);
});

const panel = {
  open: true,
  view: 'source-control',
  surface: '',
  diff: null,
};

test('Terminal selection follows its session without leaking through the pane', () => {
  const alpha = sessionSideDockEntryForSession(panel, 'alpha', 'terminal');
  assert.equal(alpha.open, true);
  assert.equal(alpha.surface, 'terminal');
  const beta = sessionSideDockEntryForSession(alpha, 'beta', null);
  assert.equal(beta.open, false);
  assert.equal(beta.surface, '');
  assert.strictEqual(sessionSideDockEntryForSession(alpha, 'alpha', 'terminal'), alpha);
});
