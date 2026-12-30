import assert from 'node:assert/strict';
import test from 'node:test';

import {
  defaultLogPath,
  evaluatePaths,
  isCoveredBy,
  normalizeWinPath,
  parseExclusionLog,
} from './check-windows-build-paths.mjs';

test('normalizeWinPath and isCoveredBy match case-insensitively on directory boundaries', () => {
  assert.equal(normalizeWinPath('E:/build-root/runner/'), 'e:\\build-root\\runner');
  assert.equal(isCoveredBy('E:/build-root/runner/mixdog-core-tests-build/target-windows', ['E:\\build-root']), true);
  assert.equal(isCoveredBy('E:\\build-root', ['E:\\build-root']), true);
  assert.equal(isCoveredBy('E:\\build-root2\\target', ['E:\\build-root']), false);
  assert.equal(isCoveredBy('D:\\a\\mixdog\\mixdog\\native\\core\\target', ['E:\\build-root']), false);
});

test('parseExclusionLog extracts paths section and status', () => {
  const sample = [
    '2026-12-09T00:00:00+09:00 added',
    'paths:',
    '  E:\\build-root',
    '  C:\\work\\repo',
    'processes:',
    '  C:\\Program Files\\Git\\mingw64\\bin\\git.exe',
  ].join('\n');
  assert.deepEqual(parseExclusionLog(sample), {
    status: 'added',
    paths: ['E:\\build-root', 'C:\\work\\repo'],
  });
  assert.equal(parseExclusionLog('2026-12-09T00:00:00+09:00 removed\npaths:\n').status, 'removed');
  assert.equal(parseExclusionLog('2026-12-09T00:00:00+09:00 FAILED: access denied\n').status, 'failed');
});

test('evaluatePaths reports missing log, non-added status, uncovered paths, and clean coverage', () => {
  const missing = evaluatePaths({
    logPath: 'E:\\build-root\\tmp\\defender-exclusions.log',
    entries: [['CARGO_TARGET_DIR', 'D:\\a\\mixdog\\target']],
    exists: () => false,
  });
  assert.equal(missing.ok, false);
  assert.match(missing.warnings[0], /not found/);

  const logText = '2026-12-09T00:00:00+09:00 added\npaths:\n  E:\\build-root\nprocesses:\n';
  const covered = evaluatePaths({
    logPath: 'E:\\build-root\\tmp\\defender-exclusions.log',
    entries: [
      ['CARGO_TARGET_DIR', 'E:/build-root/runner/mixdog-core-tests-build/target-windows'],
      ['TMP', 'E:\\build-root\\runner\\mixdog-core-tests-build\\tmp'],
    ],
    exists: () => true,
    read: () => logText,
  });
  assert.deepEqual(covered, { ok: true, warnings: [] });

  const uncovered = evaluatePaths({
    logPath: 'E:\\build-root\\tmp\\defender-exclusions.log',
    entries: [
      ['CARGO_TARGET_DIR', 'E:/build-root/runner/mixdog-core-tests-build/target-windows'],
      ['GITHUB_WORKSPACE', 'D:\\a\\mixdog\\mixdog'],
    ],
    exists: () => true,
    read: () => logText,
  });
  assert.equal(uncovered.ok, false);
  assert.equal(uncovered.warnings.length, 1);
  assert.match(uncovered.warnings[0], /GITHUB_WORKSPACE/);
  const unreadable = evaluatePaths({
    logPath: 'E:\\build-root\\tmp\\defender-exclusions.log',
    entries: [['CARGO_TARGET_DIR', 'E:/build-root/runner/mixdog-core-tests-build/target-windows']],
    exists: () => true,
    read: () => {
      throw new Error('EACCES: permission denied');
    },
  });
  assert.equal(unreadable.ok, false);
  assert.match(unreadable.warnings[0], /Could not read Defender exclusion log.*EACCES/);
});

test('defaultLogPath resolves beside MIXDOG_BUILD_ROOT runner dir', () => {
  assert.equal(
    defaultLogPath({ MIXDOG_BUILD_ROOT: 'E:/build-root/runner' }),
    'E:\\build-root\\tmp\\defender-exclusions.log'
  );
  assert.equal(defaultLogPath({ MIXDOG_BUILD_ROOT: 'E:/build-root' }), 'E:\\build-root\\tmp\\defender-exclusions.log');
  assert.equal(defaultLogPath({ MIXDOG_BUILD_ROOT: 'E:\\' }), 'E:\\mixdog-build\\tmp\\defender-exclusions.log');
  assert.equal(
    defaultLogPath({ MIXDOG_DEFENDER_LOG: 'F:\\logs\\defender.log', MIXDOG_BUILD_ROOT: 'E:\\' }),
    'F:\\logs\\defender.log'
  );
  assert.equal(defaultLogPath({}), null);
});

test('evaluatePaths without a log path names how to give one', () => {
  const result = evaluatePaths({ logPath: null, entries: [['TMP', 'E:\\tmp']], exists: () => true });
  assert.equal(result.ok, false);
  assert.match(result.warnings[0], /MIXDOG_BUILD_ROOT.*--log/);
});
