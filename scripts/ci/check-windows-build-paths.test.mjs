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
  assert.equal(normalizeWinPath('D:/mixdog-build/runner/'), 'd:\\mixdog-build\\runner');
  assert.equal(isCoveredBy('D:/mixdog-build/runner/mixdog-core-tests-build/target-windows', ['D:\\mixdog-build']), true);
  assert.equal(isCoveredBy('D:\\mixdog-build', ['D:\\mixdog-build']), true);
  assert.equal(isCoveredBy('D:\\mixdog-build2\\target', ['D:\\mixdog-build']), false);
  assert.equal(isCoveredBy('D:\\a\\mixdog\\mixdog\\native\\core\\target', ['D:\\mixdog-build']), false);
});

test('parseExclusionLog extracts paths section and status', () => {
  const sample = [
    '2026-12-09T00:00:00+09:00 added',
    'paths:',
    '  D:\\mixdog-build',
    '  C:\\Project\\mixdog',
    'processes:',
    '  C:\\Program Files\\Git\\mingw64\\bin\\git.exe',
  ].join('\n');
  assert.deepEqual(parseExclusionLog(sample), {
    status: 'added',
    paths: ['D:\\mixdog-build', 'C:\\Project\\mixdog'],
  });
  assert.equal(parseExclusionLog('2026-12-09T00:00:00+09:00 removed\npaths:\n').status, 'removed');
  assert.equal(parseExclusionLog('2026-12-09T00:00:00+09:00 FAILED: access denied\n').status, 'failed');
});

test('evaluatePaths reports missing log, non-added status, uncovered paths, and clean coverage', () => {
  const missing = evaluatePaths({
    logPath: 'D:\\mixdog-build\\tmp\\defender-exclusions.log',
    entries: [['CARGO_TARGET_DIR', 'D:\\a\\mixdog\\target']],
    exists: () => false,
  });
  assert.equal(missing.ok, false);
  assert.match(missing.warnings[0], /not found/);

  const logText = '2026-12-09T00:00:00+09:00 added\npaths:\n  D:\\mixdog-build\nprocesses:\n';
  const covered = evaluatePaths({
    logPath: 'D:\\mixdog-build\\tmp\\defender-exclusions.log',
    entries: [
      ['CARGO_TARGET_DIR', 'D:/mixdog-build/runner/mixdog-core-tests-build/target-windows'],
      ['TMP', 'D:\\mixdog-build\\runner\\mixdog-core-tests-build\\tmp'],
    ],
    exists: () => true,
    read: () => logText,
  });
  assert.deepEqual(covered, { ok: true, warnings: [] });

  const uncovered = evaluatePaths({
    logPath: 'D:\\mixdog-build\\tmp\\defender-exclusions.log',
    entries: [
      ['CARGO_TARGET_DIR', 'D:/mixdog-build/runner/mixdog-core-tests-build/target-windows'],
      ['GITHUB_WORKSPACE', 'D:\\a\\mixdog\\mixdog'],
    ],
    exists: () => true,
    read: () => logText,
  });
  assert.equal(uncovered.ok, false);
  assert.equal(uncovered.warnings.length, 1);
  assert.match(uncovered.warnings[0], /GITHUB_WORKSPACE/);
  const unreadable = evaluatePaths({
    logPath: 'D:\\mixdog-build\\tmp\\defender-exclusions.log',
    entries: [['CARGO_TARGET_DIR', 'D:/mixdog-build/runner/mixdog-core-tests-build/target-windows']],
    exists: () => true,
    read: () => {
      throw new Error('EACCES: permission denied');
    },
  });
  assert.equal(unreadable.ok, false);
  assert.match(unreadable.warnings[0], /Could not read Defender exclusion log.*EACCES/);
});

test('defaultLogPath resolves beside MIXDOG_BUILD_ROOT runner dir', () => {
  assert.equal(defaultLogPath({ MIXDOG_BUILD_ROOT: 'D:/mixdog-build/runner' }), 'D:\\mixdog-build\\tmp\\defender-exclusions.log');
  assert.equal(defaultLogPath({ MIXDOG_BUILD_ROOT: 'D:/mixdog-build' }), 'D:\\mixdog-build\\tmp\\defender-exclusions.log');
  assert.equal(defaultLogPath({ MIXDOG_BUILD_ROOT: 'D:\\' }), 'D:\\mixdog-build\\tmp\\defender-exclusions.log');
});
