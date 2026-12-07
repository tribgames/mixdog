import assert from 'node:assert/strict';
import test from 'node:test';
import {
  auditProdAgainstCi,
  formatAuditReport,
  parseCiDeployLog,
  parseProdSnapshot,
} from './audit-prod-relay.mjs';

const HASH_A = 'a'.repeat(64);
const HASH_B = 'b'.repeat(64);
const HASH_LOCAL = 'c'.repeat(64);

test('parseProdSnapshot extracts default index hash, registry JSON, and per-release hashes', () => {
  const stdout = [
    '===DEFAULT_INDEX_SHA256===',
    HASH_A,
    '===REGISTRY_JSON===',
    JSON.stringify({
      schemaVersion: 1,
      releases: [
        { id: '1.5.3-aaaa', desktopVersion: '1.5.3', shellVersion: HASH_A, addedAt: 1700000000000, legacy: false },
        { id: 'legacy', desktopVersion: '', shellVersion: HASH_B, addedAt: 1690000000000, legacy: true },
      ],
    }),
    '===RELEASE_HASHES===',
    `1.5.3-aaaa ${HASH_A}`,
    `legacy ${HASH_B}`,
  ].join('\n');

  const parsed = parseProdSnapshot(stdout);
  assert.equal(parsed.defaultIndexSha256, HASH_A);
  assert.equal(parsed.registry.releases.length, 2);
  assert.deepEqual(parsed.releaseHashes, { '1.5.3-aaaa': HASH_A, legacy: HASH_B });
});

test('parseCiDeployLog extracts activated tag, index sha256, and release id from release.yml logs', () => {
  const log = [
    '2026-12-03T10:00:00Z [deploy] renderer releases: {"releaseId":"1.5.3-aaaa"}',
    `2026-12-03T10:00:02Z [deploy] activated v1.5.3 renderer=${HASH_A} release=1.5.3-aaaa mode=full`,
    `2026-11-20T09:00:02Z [deploy] activated v1.5.2 renderer=${HASH_B} release=1.5.2-bbbb mode=delta`,
  ].join('\n');

  assert.deepEqual(parseCiDeployLog(log), [
    { tag: 'v1.5.3', indexSha256: HASH_A, releaseId: '1.5.3-aaaa' },
    { tag: 'v1.5.2', indexSha256: HASH_B, releaseId: '1.5.2-bbbb' },
  ]);
});

test('auditProdAgainstCi reports VERIFIED (index.html only) when default tree, versioned entries, and legacy match CI evidence', () => {
  const report = auditProdAgainstCi({
    defaultIndexSha256: HASH_A,
    registry: {
      schemaVersion: 1,
      releases: [
        { id: '1.5.3-aaaa', desktopVersion: '1.5.3', shellVersion: HASH_A, addedAt: 1700000000000, legacy: false },
        { id: 'legacy', desktopVersion: '', shellVersion: HASH_B, addedAt: 1690000000000, legacy: true },
      ],
    },
    releaseHashes: { '1.5.3-aaaa': HASH_A, legacy: HASH_B },
    ciReleases: [
      { runId: 101, tag: 'v1.5.3', indexSha256: HASH_A, source: 'ci-artifact' },
      { runId: 90, tag: 'v1.5.0', indexSha256: HASH_B, source: 'ci-log' },
    ],
  });

  assert.equal(report.hasUnverified, false);
  assert.equal(report.defaultTree.status, 'ci-match');
  assert.equal(report.entries[0].status, 'ci-match');
  assert.equal(report.entries[1].status, 'ci-match');
  const text = formatAuditReport(report);
  assert.match(text, /index\.html only; other served files are not covered/i);
  assert.match(text, /VERDICT: VERIFIED \(index\.html only\)/);
});

test('auditProdAgainstCi rejects cross-version hash reuse, unmatched legacy entries, and unverified default trees', () => {
  // 1. Entry claims desktopVersion 1.5.3, but its hash only matches CI v1.5.2 -> must be unverified.
  const crossVersion = auditProdAgainstCi({
    defaultIndexSha256: HASH_A,
    registry: {
      schemaVersion: 1,
      releases: [
        { id: '1.5.3-aaaa', desktopVersion: '1.5.3', shellVersion: HASH_A, addedAt: 1700000000000, legacy: false },
      ],
    },
    releaseHashes: { '1.5.3-aaaa': HASH_A },
    ciReleases: [{ runId: 100, tag: 'v1.5.2', indexSha256: HASH_A, source: 'ci-log' }],
  });
  assert.equal(crossVersion.hasUnverified, true);
  assert.equal(crossVersion.entries[0].status, 'unverified');
  assert.equal(crossVersion.entries[0].otherVersionCi.length, 1);
  assert.match(formatAuditReport(crossVersion), /UNVERIFIED \(hash matched different CI version: v1\.5\.2/);
  assert.match(formatAuditReport(crossVersion), /VERDICT: UNVERIFIED/);

  // 2. Unmatched legacy entry is reported as unverified and fails the audit.
  const unmatchedLegacy = auditProdAgainstCi({
    defaultIndexSha256: HASH_A,
    registry: {
      schemaVersion: 1,
      releases: [
        { id: '1.5.3-aaaa', desktopVersion: '1.5.3', shellVersion: HASH_A, addedAt: 1700000000000, legacy: false },
        { id: 'legacy', desktopVersion: '', shellVersion: HASH_LOCAL, addedAt: 1690000000000, legacy: true },
      ],
    },
    releaseHashes: { '1.5.3-aaaa': HASH_A, legacy: HASH_LOCAL },
    ciReleases: [{ runId: 101, tag: 'v1.5.3', indexSha256: HASH_A, source: 'ci-artifact' }],
  });
  assert.equal(unmatchedLegacy.hasUnverified, true);
  assert.equal(unmatchedLegacy.entries[0].status, 'ci-match');
  assert.equal(unmatchedLegacy.entries[1].status, 'unverified');
  assert.match(formatAuditReport(unmatchedLegacy), /UNVERIFIED \(legacy, no CI evidence\)/);

  // 3. Unverified local build in default tree and registry.
  const localBuild = auditProdAgainstCi({
    defaultIndexSha256: HASH_LOCAL,
    registry: {
      schemaVersion: 1,
      releases: [
        { id: '1.5.3-cccc', desktopVersion: '1.5.3', shellVersion: HASH_LOCAL, addedAt: 1700000000000, legacy: false },
        { id: '1.5.3-aaaa', desktopVersion: '1.5.3', shellVersion: HASH_A, addedAt: 1699000000000, legacy: false },
      ],
    },
    releaseHashes: { '1.5.3-cccc': HASH_LOCAL, '1.5.3-aaaa': HASH_A },
    ciReleases: [{ runId: 101, tag: 'v1.5.3', indexSha256: HASH_A, source: 'ci-log' }],
  });
  assert.equal(localBuild.hasUnverified, true);
  assert.equal(localBuild.defaultTree.status, 'unverified');
  assert.equal(localBuild.entries[0].status, 'unverified');
  assert.equal(localBuild.entries[1].status, 'ci-match');
  const text = formatAuditReport(localBuild);
  assert.match(text, /UNVERIFIED \(no matching CI evidence\)/);
  assert.match(text, /only index\.html is compared; other served files are not covered/i);
});
