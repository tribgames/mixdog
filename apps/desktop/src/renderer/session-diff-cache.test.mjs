import assert from 'node:assert/strict';
import test from 'node:test';
import {
  fetchSessionDiff,
  fetchSessionDiffFilePatch,
  peekSessionDiff,
  releaseSessionDiff,
  sameSessionDiff,
} from './session-diff-cache.ts';

const PATCH = [
  'diff --git a/src/owned.ts b/src/owned.ts',
  '--- a/src/owned.ts',
  '+++ b/src/owned.ts',
  '@@ -1 +1 @@',
  '-old',
  '+new',
  '',
].join('\n');

const RESULT = {
  supported: true,
  files: [{ path: 'src/owned.ts', status: 'M', additions: 1, deletions: 1 }],
  patch: PATCH,
};

test('N change signals during one in-flight read cause exactly one follow-up read', async () => {
  const gates = [];
  let calls = 0;
  globalThis.window = {
    mixdogDesktop: {
      invokeCapability: () => {
        calls += 1;
        const gate = deferred();
        gates.push(gate);
        return gate.promise;
      },
    },
  };
  const first = fetchSessionDiff('cache-burst', { force: true });
  const signals = Array.from({ length: 10 }, () => fetchSessionDiff('cache-burst', { force: true }));
  assert.equal(calls, 1);
  gates[0].resolve({ value: { ...RESULT, patch: 'stale' } });
  await Promise.resolve();
  await new Promise((resolve) => setTimeout(resolve, 0));
  assert.equal(calls, 2);
  assert.equal(peekSessionDiff('cache-burst'), null, 'the superseded result is not retained');
  gates[1].resolve({ value: { ...RESULT, patch: 'fresh' } });
  const results = await Promise.all([first, ...signals]);
  assert.equal(calls, 2);
  assert.ok(results.every((result) => result.patch === 'fresh'));
  assert.equal(peekSessionDiff('cache-burst').patch, 'fresh');
});

test('matching patch length and digest cannot substitute an older file or parsed rows', async (t) => {
  // Force a collision in the digest without depending on a particular hash seed.
  t.mock.method(Math, 'imul', () => 0);
  const old = { ...RESULT };
  const newer = { ...RESULT, patch: PATCH.replace('+new', '+now') };
  let reply = old;
  globalThis.window = { mixdogDesktop: { invokeCapability: async () => ({ value: reply }) } };
  await fetchSessionDiff('collision');
  reply = newer;
  await fetchSessionDiff('collision', { force: true });
  assert.equal(sameSessionDiff(old, newer), false);
  assert.equal(await fetchSessionDiffFilePatch('collision', 'src/owned.ts'), newer.patch);
});

function deferred() {
  let resolve, reject;
  const promise = new Promise((yes, no) => {
    resolve = yes;
    reject = no;
  });
  return { promise, resolve, reject };
}

test('an older completion or failure never replaces or releases a newer request', async () => {
  for (const failOld of [false, true]) {
    const old = deferred(),
      fresh = deferred();
    let calls = 0;
    globalThis.window = { mixdogDesktop: { invokeCapability: () => (++calls === 1 ? old : fresh).promise } };
    const before = fetchSessionDiff('race');
    const observed = before.catch(() => null);
    releaseSessionDiff('race');
    const after = fetchSessionDiff('race');
    if (failOld) old.reject(new Error('old failure'));
    else old.resolve({ value: { ...RESULT, patch: 'old' } });
    await observed;
    assert.equal(fetchSessionDiff('race'), after);
    fresh.resolve({ value: { ...RESULT, patch: 'new' } });
    await after;
    assert.equal(peekSessionDiff('race').patch, 'new');
  }
});
