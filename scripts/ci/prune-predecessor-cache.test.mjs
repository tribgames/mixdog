import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';

import {
  computeProtectedSinceMs,
  familyOfKey,
  prunePredecessorCaches,
  selectPredecessors,
  selectSweepPredecessors,
  sweepRefCaches,
} from './prune-predecessor-cache.mjs';

const REF = 'refs/heads/main';
const SHA_OLD = '1111111111111111111111111111111111111111';
const SHA_HEAD = '2222222222222222222222222222222222222222';
const SHA_NEWER = '3333333333333333333333333333333333333333';
const PREFIX = 'mixdogd-dev-linux-X64-dev-controls-';
const KEY_OLD = `${PREFIX}1111111`;
const KEY_NEW = `${PREFIX}2222222`;
const KEY_NEWER = `${PREFIX}3333333`;

test('familyOfKey groups successive versions per family without collapsing distinct platforms, runners, or profiles', () => {
  const h1 = 'a'.repeat(64);
  const h2 = 'b'.repeat(64);
  assert.equal(familyOfKey(`${PREFIX}${h1}`), familyOfKey(`${PREFIX}${h2}`));
  for (const flavor of ['zstd', 'gzip']) {
    const prefix = `mixdogd-dev-windows-X64-${flavor}-dev-controls-`;
    assert.equal(familyOfKey(`${prefix}${h1}`), prefix.toLowerCase());
  }
  assert.equal(familyOfKey(`mixdogd-dev-linux-X64-nonshipping-${h1}`), 'mixdogd-dev-linux-x64-nonshipping-');
  assert.equal(
    familyOfKey(`mixdogd-dev-linux-X64-nonshipping-${h1}`),
    familyOfKey(`mixdogd-dev-linux-X64-nonshipping-${h2}`)
  );
  assert.notEqual(familyOfKey(`${PREFIX}${h1}`), familyOfKey(`mixdogd-dev-linux-X64-nonshipping-${h1}`));
  assert.notEqual(
    familyOfKey(`core-release-linux-X64-shipping-${h1}`),
    familyOfKey(`core-release-windows-X64-shipping-${h1}`)
  );
  // Entries from before the compiler was in the key belong to the same family, so the first new entry supersedes them.
  for (const key of [`${h1}-${h2}`, `1.99.1-${h1}-${h2}`, `1.101.0-${h2}-${h1}`])
    assert.equal(familyOfKey(`core-release-linux-X64-shipping-${key}`), 'core-release-linux-x64-shipping-');
  assert.equal(
    familyOfKey(`desktop-browser-import-v1-x64-windows-2022-${h1}`),
    familyOfKey(`desktop-browser-import-v1-x64-windows-2022-${h2}`)
  );
  assert.equal(
    familyOfKey(`desktop-secure-desktop-v1-x64-windows-2022-${h1}-signer-085daa9ce51d2a71`),
    familyOfKey(`desktop-secure-desktop-v1-x64-windows-2022-${h2}-signer-ffffffffffffffff`)
  );
  assert.equal(
    familyOfKey(`desktop-main-native-v1-darwin-x64-mixdog-m4-gate-rust1.99.1-${h1}-${h2}`),
    familyOfKey(`desktop-main-native-v1-darwin-x64-mixdog-m4-gate-rust1.99.2-${h2}-${h1}`)
  );
  assert.notEqual(
    familyOfKey(`desktop-main-native-v1-darwin-x64-mixdog-m4-gate-rust1.99.1-${h1}-${h2}`),
    familyOfKey(`desktop-main-native-v1-darwin-arm64-mixdog-m4-gate-rust1.99.1-${h1}-${h2}`)
  );
  assert.equal(familyOfKey('trusted-signing-module-v1-2026-11'), familyOfKey('trusted-signing-module-v1-2026-12'));
  assert.equal(familyOfKey(`office-debs-v1-ARM64-${h1}`), familyOfKey(`office-debs-v1-ARM64-${h2}`));
  assert.notEqual(familyOfKey(`office-debs-v1-ARM64-${h1}`), familyOfKey(`office-debs-v1-X64-${h1}`));
  assert.equal(
    familyOfKey(`native-glibc228-arm64-graph-manylinux_2_28-${h1}`),
    familyOfKey(`native-glibc228-arm64-graph-manylinux_2_28-${h2}`)
  );
  assert.equal(familyOfKey(`graph-cargo-Linux-X64-${h1}`), 'graph-cargo-linux-x64-');
  assert.equal(familyOfKey(`graph-cargo-Linux-X64-${h1}`), familyOfKey(`graph-cargo-Linux-X64-${h2}`));
  assert.equal(familyOfKey(`graph-deps-v1-linux-x64-1.99.1-${h1}`), 'graph-deps-v1-linux-x64-');
  assert.equal(
    familyOfKey(`graph-deps-v1-linux-x64-1.99.1-${h1}`),
    familyOfKey(`graph-deps-v1-linux-x64-1.99.2-${h2}`)
  );
  assert.equal(familyOfKey(`graph-deps-v1-darwin-arm64-1.99.1-${h1}`), 'graph-deps-v1-darwin-arm64-');
  assert.notEqual(
    familyOfKey(`graph-deps-v1-linux-x64-1.99.1-${h1}`),
    familyOfKey(`graph-deps-v1-darwin-arm64-1.99.1-${h1}`)
  );
  const modules = (runner, hash) => `desktop-node-modules-v1-${runner}-darwin-x64-dependency-lock-v1-${hash}`;
  assert.equal(familyOfKey(modules('macos-15-intel', h1)), 'desktop-node-modules-v1-macos-15-intel-darwin-x64');
  assert.equal(familyOfKey(modules('macos-15-intel', h1)), familyOfKey(modules('macos-15-intel', h2)));
  assert.notEqual(familyOfKey(modules('macos-15-intel', h1)), familyOfKey(modules('mixdog-m4-gate', h1)));
});

test('selectPredecessors selects older entries in the same family and ref, ignoring newer concurrent entries and other families', () => {
  const entries = [
    { id: 1, ref: REF, key: KEY_OLD, created_at: '2026-12-04T17:00:00Z', size_in_bytes: 150_000_000 },
    { id: 2, ref: REF, key: KEY_NEW, created_at: '2026-12-04T18:00:00Z', size_in_bytes: 150_000_000 },
    { id: 3, ref: REF, key: KEY_NEWER, created_at: '2026-12-04T18:05:00Z', size_in_bytes: 150_000_000 },
    { id: 4, ref: 'refs/pull/99/merge', key: KEY_OLD, created_at: '2026-12-04T16:00:00Z', size_in_bytes: 150_000_000 },
    {
      id: 5,
      ref: REF,
      key: 'mixdogd-deps-linux-X64-abc',
      created_at: '2026-12-04T16:00:00Z',
      size_in_bytes: 700_000_000,
    },
  ];
  const { saved, predecessors, reason } = selectPredecessors(entries, { key: KEY_NEW, prefix: PREFIX, ref: REF });
  assert.equal(reason, null);
  assert.equal(saved.id, 2);
  assert.deepEqual(
    predecessors.map((entry) => entry.id),
    [1]
  );
});

test('selectPredecessors deletes nothing when the saved key is not visible yet', () => {
  const entries = [{ id: 1, ref: REF, key: KEY_OLD, created_at: '2026-12-04T17:00:00Z', size_in_bytes: 100 }];
  const { saved, predecessors, reason } = selectPredecessors(entries, { key: KEY_NEW, prefix: PREFIX, ref: REF });
  assert.equal(saved, null);
  assert.deepEqual(predecessors, []);
  assert.equal(reason, 'saved-key-not-found');
});

test('selectPredecessors refuses a key outside the family prefix', () => {
  assert.throws(
    () => selectPredecessors([], { key: 'electron-Linux-X64-abc', prefix: PREFIX, ref: REF }),
    /does not start with CACHE_PREFIX/
  );
});

test('selectSweepPredecessors keeps the newest entry per family and respects protectedSinceMs on older-SHA overlap', () => {
  const entries = [
    { id: 1, ref: REF, key: `${PREFIX}0000`, created_at: '2026-12-04T10:00:00Z', size_in_bytes: 100 },
    { id: 2, ref: REF, key: KEY_NEW, created_at: '2026-12-04T18:05:00Z', size_in_bytes: 100 },
    // Late-saving older non-cancellable run wrote after HEAD's save during an overlap window
    { id: 3, ref: REF, key: KEY_OLD, created_at: '2026-12-04T18:08:00Z', size_in_bytes: 100 },
    // Unmanaged family stays untouched
    { id: 4, ref: REF, key: 'desktop-node-modules-v1-a', created_at: '2026-12-04T09:00:00Z', size_in_bytes: 100 },
    { id: 5, ref: REF, key: 'desktop-node-modules-v1-b', created_at: '2026-12-04T10:00:00Z', size_in_bytes: 100 },
    // Different ref stays untouched
    { id: 6, ref: 'refs/pull/1/merge', key: `${PREFIX}oldpr`, created_at: '2026-12-04T09:00:00Z', size_in_bytes: 100 },
  ];
  const unprotected = selectSweepPredecessors(entries, { ref: REF });
  assert.deepEqual(
    unprotected.predecessors.map((e) => e.id).sort((a, b) => a - b),
    [1, 2]
  );

  // With overlap protection starting at 18:00, HEAD's entry (id=2 at 18:05) is NOT deleted even though id=3 is newer!
  const protectedSweep = selectSweepPredecessors(entries, {
    ref: REF,
    protectedSinceMs: Date.parse('2026-12-04T18:00:00Z'),
  });
  assert.deepEqual(
    protectedSweep.predecessors.map((e) => e.id),
    [1]
  );
});

test('the retired families leave the recorded entries of 2026-12-24 outright, so the new Windows entries push no release entry out', async () => {
  const recorded = JSON.parse(readFileSync(new URL('./recorded-cache-entries.json', import.meta.url), 'utf8'));
  const size = (entries) => entries.reduce((sum, entry) => sum + entry.size_in_bytes, 0);
  const sweep = async (options) => {
    const deleted = [];
    const result = await sweepRefCaches({
      repo: 'tribgames/mixdog',
      ref: REF,
      expectedSha: SHA_HEAD,
      token: 'tok',
      fetchImpl: async (url, init = {}) => {
        if (init.method === 'DELETE') {
          deleted.push(Number(url.split('/').at(-1)));
          return { ok: true, status: 204 };
        }
        if (url.includes('/commits/')) return { ok: true, status: 200, text: async () => options.head ?? SHA_HEAD };
        assert.match(url, /\/actions\/caches\?ref=refs%2Fheads%2Fmain&/);
        return { ok: true, status: 200, json: async () => ({ actions_caches: recorded.filter((e) => e.ref === REF) }) };
      },
      log: () => {},
      warn: assert.fail,
      ...options,
    });
    assert.deepEqual(
      result.deleted.map((entry) => entry.id),
      deleted
    );
    return recorded.filter((entry) => deleted.includes(entry.id));
  };

  // At the start of a run, whatever commit is the head by then.
  const gone = await sweep({ retiredOnly: true, head: SHA_NEWER });
  assert.deepEqual(gone.map((entry) => entry.key.split('-1.99.1-')[0].replace(/-[0-9a-f]{16,}.*/, '')).sort(), [
    'core-release-linux-X64-nolto',
    'core-release-windows-X64-nolto',
    'graph-test-cargo',
    'spawn-deps-Windows-X64',
  ]);
  const added = 950e6;
  assert.ok(size(recorded) + added > 10e9);
  assert.ok(size(recorded) - size(gone) + added < 9e9);
  // One that an older run saves afterwards goes with the next sweep.
  const swept = await sweep({});
  for (const entry of gone) assert.ok(swept.includes(entry), entry.key);
  for (const release of ['mixdogd-release-macos-ARM64-shipping-', 'core-release-linux-X64-shipping-'])
    assert.ok(!swept.some((entry) => entry.key.startsWith(release)), release);
});

test('computeProtectedSinceMs flags overlapping older-SHA runs and ignores same-SHA or completed earlier runs', () => {
  const start = '2026-12-04T18:00:00Z';
  assert.equal(
    computeProtectedSinceMs(
      [
        {
          id: 10,
          name: 'Release Gate',
          head_sha: SHA_HEAD,
          status: 'in_progress',
          run_started_at: '2026-12-04T17:55:00Z',
          updated_at: '2026-12-04T18:10:00Z',
        },
        {
          id: 11,
          name: 'Release Gate',
          head_sha: SHA_OLD,
          status: 'completed',
          run_started_at: '2026-12-04T17:00:00Z',
          updated_at: '2026-12-04T17:45:00Z',
        },
        {
          id: 12,
          name: 'Cache Prune',
          head_sha: SHA_OLD,
          status: 'in_progress',
          run_started_at: '2026-12-04T17:50:00Z',
          updated_at: '2026-12-04T18:05:00Z',
        },
      ],
      { expectedSha: SHA_HEAD, runStartedAt: start, currentRunId: 99 }
    ),
    null
  );

  assert.equal(
    computeProtectedSinceMs(
      [
        {
          id: 20,
          name: 'Deploy',
          head_sha: SHA_OLD,
          status: 'completed',
          run_started_at: '2026-12-04T17:50:00Z',
          updated_at: '2026-12-04T18:08:00Z',
        },
      ],
      { expectedSha: SHA_HEAD, runStartedAt: start, currentRunId: 99 }
    ),
    Date.parse('2026-12-04T17:50:00Z')
  );
});

test('sweepRefCaches skips pruning when run SHA is not the current ref head (non-cancellable older run)', async () => {
  const calls = [];
  const fetchImpl = async (url, init = {}) => {
    calls.push({ method: init.method ?? 'GET', url });
    if (url.includes('/commits/')) return { ok: true, status: 200, text: async () => SHA_HEAD };
    throw new Error(`should not list or delete when not ref head: ${url}`);
  };
  const result = await sweepRefCaches({
    repo: 'tribgames/mixdog',
    ref: REF,
    expectedSha: SHA_OLD,
    runStartedAt: '2026-12-04T18:00:00Z',
    token: 'tok',
    fetchImpl,
    log: () => {},
    warn: () => {},
  });
  assert.equal(result.skipped, 'not-ref-head');
  assert.deepEqual(result.deleted, []);
  assert.equal(calls.length, 1);
});

test('sweepRefCaches aborts before deleting if a newer commit lands while listing caches', async () => {
  let commitChecks = 0;
  const deletes = [];
  const fetchImpl = async (url, init = {}) => {
    if (url.includes('/commits/')) {
      commitChecks += 1;
      return { ok: true, status: 200, text: async () => (commitChecks === 1 ? SHA_HEAD : SHA_NEWER) };
    }
    if (url.includes('/actions/runs')) {
      return { ok: true, status: 200, json: async () => ({ workflow_runs: [] }) };
    }
    if (url.includes('/actions/caches?')) {
      return {
        ok: true,
        status: 200,
        json: async () => ({
          actions_caches: [
            { id: 1, ref: REF, key: KEY_OLD, created_at: '2026-12-04T17:00:00Z', size_in_bytes: 100 },
            { id: 2, ref: REF, key: KEY_NEW, created_at: '2026-12-04T18:00:00Z', size_in_bytes: 100 },
          ],
        }),
      };
    }
    if ((init.method ?? 'GET') === 'DELETE') deletes.push(url);
    throw new Error(`unexpected request ${url}`);
  };
  const result = await sweepRefCaches({
    repo: 'tribgames/mixdog',
    ref: REF,
    expectedSha: SHA_HEAD,
    runStartedAt: '2026-12-04T17:55:00Z',
    token: 'tok',
    fetchImpl,
    log: () => {},
    warn: () => {},
  });
  assert.equal(result.skipped, 'ref-moved');
  assert.deepEqual(deletes, []);
  assert.equal(commitChecks, 2);
});

test('prunePredecessorCaches paginates, deletes older entries, and tolerates 404 on concurrent delete', async () => {
  const calls = [];
  const page1 = Array.from({ length: 100 }, (_, i) => ({
    id: 1000 + i,
    ref: REF,
    key: `unrelated-${i}`,
    created_at: '2026-12-04T10:00:00Z',
    size_in_bytes: 10,
  }));
  const page2 = [
    { id: 10, ref: REF, key: `${PREFIX}aaa`, created_at: '2026-12-04T15:00:00Z', size_in_bytes: 104857600 },
    { id: 11, ref: REF, key: `${PREFIX}bbb`, created_at: '2026-12-04T16:00:00Z', size_in_bytes: 104857600 },
    { id: 12, ref: REF, key: KEY_NEW, created_at: '2026-12-04T18:00:00Z', size_in_bytes: 104857600 },
  ];
  const fetchImpl = async (url, init = {}) => {
    calls.push({ method: init.method ?? 'GET', url });
    if ((init.method ?? 'GET') === 'GET') {
      const page = new URL(url).searchParams.get('page');
      return { ok: true, status: 200, json: async () => ({ actions_caches: page === '1' ? page1 : page2 }) };
    }
    if (url.endsWith('/10')) return { ok: true, status: 204 };
    if (url.endsWith('/11')) return { ok: false, status: 404 };
    throw new Error(`unexpected delete ${url}`);
  };
  const warnings = [];
  const logs = [];
  const result = await prunePredecessorCaches({
    repo: 'tribgames/mixdog',
    ref: REF,
    key: KEY_NEW,
    prefix: PREFIX,
    token: 'tok',
    fetchImpl,
    log: (m) => logs.push(m),
    warn: (m) => warnings.push(m),
  });
  assert.deepEqual(warnings, []);
  assert.deepEqual(
    result.deleted.map((e) => e.id),
    [10]
  );
  assert.equal(calls.filter((c) => c.method === 'GET').length, 2);
  assert.equal(calls.filter((c) => c.method === 'DELETE').length, 2);
  assert.match(logs[0], /deleted 1\/2 superseded cache\(s\).*100\.0 MiB freed/);
});

test('prunePredecessorCaches warns without throwing on HTTP 403 or network error', async () => {
  const warnings = [];
  const result403 = await prunePredecessorCaches({
    repo: 'tribgames/mixdog',
    ref: REF,
    key: KEY_NEW,
    prefix: PREFIX,
    token: 'tok',
    fetchImpl: async () => ({ ok: false, status: 403 }),
    log: () => {},
    warn: (m) => warnings.push(m),
  });
  assert.equal(result403.skipped, 'list-http-403');
  assert.match(warnings[0], /HTTP 403/);

  const warningsNet = [];
  const resultNet = await prunePredecessorCaches({
    repo: 'tribgames/mixdog',
    ref: REF,
    key: KEY_NEW,
    prefix: PREFIX,
    token: 'tok',
    fetchImpl: async () => {
      throw new Error('ECONNRESET');
    },
    log: () => {},
    warn: (m) => warningsNet.push(m),
  });
  assert.equal(resultNet.skipped, 'list-error');
  assert.match(warningsNet[0], /ECONNRESET/);
});
