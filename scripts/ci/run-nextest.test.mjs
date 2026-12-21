import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { EventEmitter } from 'node:events';
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

import { parseJunit } from './coverage/adapters.mjs';
import { integrityProblems } from './coverage/evidence.mjs';
import { parseToml } from './coverage/toml-lite.mjs';
import { beginReceipt, finishReceipt } from './receipt.mjs';
import {
  WINDOWS_CMD_PATH_LIMIT,
  applyWindowsPath,
  buildParallelPlan,
  checkWindowsTestPath,
  compactWindowsPath,
  extractProcessScopedOverrides,
  invocationRecords,
  mergeJunitReports,
  nextestWindowsPathAdditions,
  planPartitionThreads,
  rewriteConfigJunitPath,
  runParallelPlan,
  splitArgs,
} from './run-nextest.mjs';

const ROOT = fileURLToPath(new URL('../../', import.meta.url));
const NEXTEST_TOML = readFileSync(join(ROOT, 'native/core/.config/nextest.toml'), 'utf8');

test('compactWindowsPath deduplicates, drops missing dirs, and isolates host profile personal entries while keeping cargo, rustup, python, and system dirs', () => {
  const existing = new Set([
    'c:\\windows\\system32',
    'c:\\windows',
    'c:\\program files\\git\\usr\\bin',
    'c:\\program files\\git\\cmd',
    'e:\\a\\_tool\\node\\22.23.5\\x64',
    'c:\\users\\ci-user\\.cargo\\bin',
    'c:\\users\\ci-user\\.rustup\\toolchains\\1.99.1\\bin',
    'c:\\users\\ci-user\\appdata\\local\\programs\\python\\python313',
    'c:\\users\\ci-user\\appdata\\local\\programs\\python\\python313\\scripts',
    'c:\\users\\ci-user\\appdata\\local\\microsoft\\winget\\packages\\example.tool_microsoft.winget.source_8wekyb3d8bbwe\\bin',
    'c:\\users\\ci-user\\appdata\\local\\programs\\microsoft vs code\\bin',
    'c:\\users\\ci-user\\appdata\\roaming\\npm',
  ]);
  const raw = [
    'C:\\Program Files\\Git\\usr\\bin',
    'E:\\build-root\\runner\\mixdog-core-tests-build\\test-profile\\run-1\\home\\bin',
    'C:\\Users\\ci-user\\.cargo\\bin',
    'E:\\a\\_tool\\node\\22.23.5\\x64',
    'C:\\Program Files\\Git\\usr\\bin\\',
    'C:\\WINDOWS\\system32',
    'C:\\WINDOWS',
    'C:\\WINDOWS\\system32\\',
    'C:\\Program Files\\Git\\cmd',
    'C:\\Users\\ci-user\\.cargo\\bin',
    'C:\\Users\\ci-user\\AppData\\Local\\Programs\\Python\\Python313\\',
    'C:\\Users\\ci-user\\AppData\\Local\\Programs\\Python\\Python313\\Scripts\\',
    'C:\\Users\\ci-user\\AppData\\Local\\Microsoft\\WinGet\\Packages\\Example.Tool_Microsoft.Winget.Source_8wekyb3d8bbwe\\bin',
    'C:\\Users\\ci-user\\AppData\\Local\\Programs\\Microsoft VS Code\\bin',
    'C:\\Users\\ci-user\\AppData\\Roaming\\npm',
    'C:\\Users\\ci-user\\.rustup\\toolchains\\1.99.1\\bin',
  ].join(';');

  const compacted = compactWindowsPath(raw, {
    cargoHome: 'C:\\Users\\ci-user\\.cargo',
    rustupHome: 'C:\\Users\\ci-user\\.rustup',
    isolatedFrom: 'C:\\Users\\ci-user',
    exists: (dir) => existing.has(dir.toLowerCase()),
  });

  assert.deepEqual(compacted.split(';'), [
    'C:\\Program Files\\Git\\usr\\bin',
    'C:\\Users\\ci-user\\.cargo\\bin',
    'E:\\a\\_tool\\node\\22.23.5\\x64',
    'C:\\WINDOWS\\system32',
    'C:\\WINDOWS',
    'C:\\Program Files\\Git\\cmd',
    'C:\\Users\\ci-user\\AppData\\Local\\Programs\\Python\\Python313',
    'C:\\Users\\ci-user\\AppData\\Local\\Programs\\Python\\Python313\\Scripts',
    'C:\\Users\\ci-user\\.rustup\\toolchains\\1.99.1\\bin',
  ]);
});

test('applyWindowsPath replaces mixed-case Path, strips MIXDOG_ISOLATED_FROM_USERPROFILE, and leaves host profile entries alone when unset', () => {
  const env = {
    Path: 'C:\\WINDOWS\\system32;C:\\Users\\ci-user\\.cargo\\bin;C:\\Users\\ci-user\\AppData\\Local\\Microsoft\\WinGet\\Packages\\Huge.Pkg\\bin',
    CARGO_HOME: 'C:\\Users\\ci-user\\.cargo',
    USERPROFILE: 'E:\\build-root\\runner\\test-profile\\userprofile',
    MIXDOG_ISOLATED_FROM_USERPROFILE: 'C:\\Users\\ci-user',
  };
  applyWindowsPath(env, { exists: () => true });
  assert.equal('Path' in env, false);
  assert.equal('MIXDOG_ISOLATED_FROM_USERPROFILE' in env, false);
  assert.equal(env.PATH, 'C:\\WINDOWS\\system32;C:\\Users\\ci-user\\.cargo\\bin');

  // Without MIXDOG_ISOLATED_FROM_USERPROFILE, host profile entries are kept (no guessing from CARGO_HOME).
  const untouched = {
    Path: 'C:\\WINDOWS\\system32;C:\\Users\\ci-user\\.cargo\\bin;C:\\Users\\ci-user\\AppData\\Roaming\\npm',
    CARGO_HOME: 'C:\\Users\\ci-user\\.cargo',
    USERPROFILE: 'E:\\build-root\\runner\\test-profile\\userprofile',
  };
  applyWindowsPath(untouched, { exists: () => true });
  assert.equal(
    untouched.PATH,
    'C:\\WINDOWS\\system32;C:\\Users\\ci-user\\.cargo\\bin;C:\\Users\\ci-user\\AppData\\Roaming\\npm'
  );
});

test('nextestWindowsPathAdditions and checkWindowsTestPath pass at 8191 chars and fail loudly with length and limit at 8192', () => {
  const binariesMeta = {
    'rust-build-meta': {
      'build-directory': 'E:/build-root/runner/mixdog-core-tests-build/target-windows',
      'base-output-directories': ['debug'],
      'linked-paths': Array.from(
        { length: 37 },
        (_, i) => `debug/build/crate-${String(i).padStart(2, '0')}-0123456789abcdef/out`
      ),
    },
  };
  const additions = nextestWindowsPathAdditions(binariesMeta, {
    sysroot: 'C:\\Users\\ci-user\\.rustup\\toolchains\\1.99.1-x86_64-pc-windows-msvc',
    hostTriple: 'x86_64-pc-windows-msvc',
  });
  assert.equal(additions.prepended.length, 40);
  assert.equal(additions.appended.length, 1);
  assert.equal(additions.prepended[37], 'E:/build-root/runner/mixdog-core-tests-build/target-windows\\debug');
  assert.equal(additions.prepended[38], 'E:/build-root/runner/mixdog-core-tests-build/target-windows\\debug\\deps');
  assert.equal(
    additions.prepended[39],
    'C:\\Users\\ci-user\\.rustup\\toolchains\\1.99.1-x86_64-pc-windows-msvc\\lib\\rustlib\\x86_64-pc-windows-msvc\\lib'
  );
  assert.equal(additions.appended[0], 'C:\\Users\\ci-user\\.rustup\\toolchains\\1.99.1-x86_64-pc-windows-msvc\\bin');

  // Hosted/compacted PATH stays well under 8191 and passes.
  const ok = checkWindowsTestPath('C:\\WINDOWS\\system32;C:\\WINDOWS;D:\\.cargo\\bin', additions);
  assert.equal(ok.ok, true);
  assert.ok(ok.length <= WINDOWS_CMD_PATH_LIMIT);

  // Exact boundary: 8191 passes, 8192 fails loudly naming both the effective length and 8191.
  const overhead = checkWindowsTestPath('', additions).length + 1; // +1 for separator before base
  const atLimit = checkWindowsTestPath('X'.repeat(WINDOWS_CMD_PATH_LIMIT - overhead), additions);
  assert.equal(atLimit.ok, true);
  assert.equal(atLimit.length, WINDOWS_CMD_PATH_LIMIT);

  const overLimit = checkWindowsTestPath('X'.repeat(WINDOWS_CMD_PATH_LIMIT - overhead + 1), additions);
  assert.equal(overLimit.ok, false);
  assert.equal(overLimit.length, WINDOWS_CMD_PATH_LIMIT + 1);
  assert.match(overLimit.message, /8192/);
  assert.match(overLimit.message, /8191/);
});

test('compacted Windows PATH stays under 8192 chars after 39 nextest build-out entries are prepended (and cmd.exe resolves ping on win32)', () => {
  const nextestPrefix = Array.from(
    { length: 39 },
    (_, i) =>
      `E:/build-root/runner/mixdog-core-tests-build/target-windows\\debug\\build\\crate-${String(i).padStart(2, '0')}-0123456789abcdef\\out`
  ).join(';');
  const bloatedHost = Array.from(
    { length: 40 },
    (_, i) =>
      `C:\\Users\\ci-user\\AppData\\Local\\Microsoft\\WinGet\\Packages\\Vendor.Tool${String(i).padStart(2, '0')}_Microsoft.Winget.Source_8wekyb3d8bbwe\\bin-x86_64`
  ).join(';');
  const env = {
    Path: `C:\\WINDOWS\\system32;C:\\WINDOWS;C:\\Users\\ci-user\\.cargo\\bin;${bloatedHost}`,
    CARGO_HOME: 'C:\\Users\\ci-user\\.cargo',
    USERPROFILE: 'E:\\build-root\\runner\\test-profile\\userprofile',
    MIXDOG_ISOLATED_FROM_USERPROFILE: 'C:\\Users\\ci-user',
  };
  const uncompactedWithNextest = `${nextestPrefix};${env.Path}`;
  assert.ok(
    uncompactedWithNextest.length >= 8192,
    `fixture reproduces >=8192-char cmd.exe PATH overflow (got ${uncompactedWithNextest.length})`
  );
  if (process.platform === 'win32') {
    const broken = spawnSync('cmd.exe', ['/C', 'ping -n 1 127.0.0.1 >nul'], {
      env: { ...process.env, PATH: uncompactedWithNextest },
      encoding: 'utf8',
    });
    assert.notEqual(broken.status, 0, 'uncompacted >=8192-char PATH reproduces cmd.exe ping lookup failure');
  }

  applyWindowsPath(env, { exists: (dir) => !dir.includes('nonexistent') });
  const compactedWithNextest = `${nextestPrefix};${env.PATH}`;
  assert.ok(
    compactedWithNextest.length < 8192,
    `compacted PATH with nextest entries must stay under 8192 (got ${compactedWithNextest.length})`
  );

  if (process.platform === 'win32') {
    const res = spawnSync('cmd.exe', ['/C', 'ping -n 1 127.0.0.1 >nul'], {
      env: { ...process.env, PATH: compactedWithNextest },
      encoding: 'utf8',
    });
    assert.equal(res.status, 0, `cmd.exe must resolve ping with compacted PATH: ${res.stderr}`);
  }
});

test('splitArgs parses --parallel-partitions and rejects invalid values', () => {
  const parsed = splitArgs([
    '--junit',
    'out.xml',
    '--parallel-partitions',
    '4',
    '--',
    '--profile',
    'ci',
    '--',
    '--no-tests=fail',
  ]);
  assert.equal(parsed.options.junit, 'out.xml');
  assert.equal(parsed.options.parallelPartitions, 4);
  assert.deepEqual(parsed.scope, ['--profile', 'ci']);
  assert.deepEqual(parsed.extra, ['--no-tests=fail']);

  assert.throws(() => splitArgs(['--parallel-partitions', '0', '--', '--profile', 'ci']), /positive integer/);
  assert.throws(() => splitArgs(['--parallel-partitions', 'abc', '--', '--profile', 'ci']), /positive integer/);
});

test('extractProcessScopedOverrides isolates test-group and threads-required != 1 on fixtures and covers every matching override in native/core/.config/nextest.toml', () => {
  const fixture = `
[test-groups]
db = { max-threads = 1 }
heavy = { max-threads = 4 }

[profile.default]
[[profile.default.overrides]]
filter = 'package(svc-a) & test(=boot)'
test-group = 'db'

[[profile.default.overrides]]
filter = 'package(svc-b)'
slow-timeout = { period = "120s", terminate-after = 4 }

[[profile.default.overrides]]
filter = 'package(ws) & test(=solo)'
threads-required = 'num-test-threads'

[[profile.default.overrides]]
filter = 'package(worker) & binary(=it)'
test-group = 'heavy'

[[profile.default.overrides]]
filter = 'package(fast-tail)'
priority = 50
`;
  const fromFixture = extractProcessScopedOverrides(fixture, 'ci');
  assert.deepEqual(
    fromFixture.overrides.map((ov) => ({ testGroup: ov.testGroup, threadsRequired: ov.threadsRequired })),
    [
      { testGroup: 'db', threadsRequired: null },
      { testGroup: null, threadsRequired: 'num-test-threads' },
      { testGroup: 'heavy', threadsRequired: null },
    ]
  );
  assert.match(fromFixture.filter, /package\(svc-a\)/);
  assert.match(fromFixture.filter, /package\(ws\)/);
  assert.match(fromFixture.filter, /package\(worker\)/);
  assert.doesNotMatch(fromFixture.filter, /package\(svc-b\)/);
  assert.doesNotMatch(fromFixture.filter, /package\(fast-tail\)/);
  assert.match(fromFixture.groupFilter, /package\(svc-a\)/);
  assert.match(fromFixture.groupFilter, /package\(worker\)/);
  assert.doesNotMatch(fromFixture.groupFilter, /package\(ws\)/);
  assert.match(fromFixture.exclusiveFilter, /package\(ws\)/);
  assert.doesNotMatch(fromFixture.exclusiveFilter, /package\(svc-a\)/);
  assert.doesNotMatch(fromFixture.exclusiveFilter, /package\(worker\)/);

  // Live config: every override declaring test-group or threads-required != 1 is partitioned into groupFilter vs exclusiveFilter.
  const parsedLive = parseToml(NEXTEST_TOML);
  const liveExpected = [
    ...(parsedLive.profile?.default?.overrides ?? []),
    ...(parsedLive.profile?.ci?.overrides ?? []),
  ].filter(
    (ov) =>
      (typeof ov['test-group'] === 'string' && ov['test-group']) ||
      (ov['threads-required'] !== undefined && ov['threads-required'] !== 1)
  );
  const fromLive = extractProcessScopedOverrides(NEXTEST_TOML, 'ci');
  assert.equal(fromLive.overrides.length, liveExpected.length);
  for (const ov of liveExpected) {
    const normalized = ov.filter.replace(/\r?\n\s*/g, ' ').trim();
    assert.ok(
      fromLive.overrides.some((entry) => entry.filter === normalized),
      `live override (${ov['test-group'] ?? ov['threads-required']}) must land in the scoped set`
    );
    assert.ok(fromLive.filter.includes(normalized));
    if (ov['threads-required'] !== undefined && ov['threads-required'] !== 1) {
      assert.ok(fromLive.exclusiveFilter?.includes(normalized));
    } else {
      assert.ok(fromLive.groupFilter?.includes(normalized));
    }
  }

  // A filterless process-scoped override fails safe by keeping everything exclusive.
  const filterless = extractProcessScopedOverrides(
    '[profile.default]\n[[profile.default.overrides]]\nthreads-required = "num-test-threads"\n',
    'default'
  );
  assert.equal(filterless.filter, 'all()');
  assert.equal(filterless.exclusiveFilter, 'all()');
  assert.equal(filterless.groupFilter, null);

  const none = extractProcessScopedOverrides('[profile.ci]\nretries = 0\n', 'ci');
  assert.equal(none.filter, null);
  assert.equal(none.groupFilter, null);
  assert.equal(none.exclusiveFilter, null);
});

test('rewriteConfigJunitPath updates the target profile junit path, preserves report-skipped and overrides, and refuses a missing junit section', () => {
  const rewritten = rewriteConfigJunitPath(NEXTEST_TOML, 'ci', 'junit.part-2.xml');
  const parsed = parseToml(rewritten);
  assert.equal(parsed.profile.ci.junit.path, 'junit.part-2.xml');
  assert.equal(parsed.profile.ci.junit['report-skipped'], 'ignored');
  assert.equal(parsed.profile.default.junit.path, 'junit.xml');

  assert.throws(
    () => rewriteConfigJunitPath(NEXTEST_TOML, 'ci-ignored', 'junit.part-1.xml'),
    /missing \[profile\.ci-ignored\.junit\]/
  );
});

test('planPartitionThreads and buildParallelPlan cap total threads to machine cores and partition filters disjointly', () => {
  assert.deepEqual(planPartitionThreads(4, 20), [5, 5, 5, 5]);
  assert.deepEqual(planPartitionThreads(4, 18), [5, 5, 4, 4]);
  assert.deepEqual(planPartitionThreads(4, 4), [1, 1, 1, 1]);
  assert.deepEqual(planPartitionThreads(4, 2), [1, 1]);

  const plan = buildParallelPlan({
    scope: ['--config-file', 'native/core/.config/nextest.toml', '--profile', 'ci', '-E', 'all()'],
    extra: ['--no-tests=fail'],
    junitPath: 'native/core/target/nextest/ci/junit.xml',
    configText: NEXTEST_TOML,
    parallelPartitions: 4,
    totalCores: 20,
    platform: 'linux',
  });
  assert.equal(plan.noTestsMode, 'fail');
  assert.equal(plan.parallelPasses.length, 4);
  // Every process running at once counts against the cores: the partitions and the test-group pass beside them.
  assert.equal(plan.groupPass.concurrent, true);
  assert.equal(plan.groupPass.deferred, false);
  const concurrent = [...plan.parallelPasses, plan.groupPass];
  assert.equal(
    concurrent.reduce((sum, pass) => sum + pass.testThreads, 0),
    20
  );
  for (const pass of concurrent) {
    assert.equal(pass.extra[pass.extra.indexOf('--test-threads') + 1], String(pass.testThreads), pass.label);
  }
  for (const [totalCores, parallelPartitions] of [
    [10, 2],
    [20, 3],
    [20, 6],
    [20, 9],
  ]) {
    const { parallelPasses, groupPass } = buildParallelPlan({
      scope: ['--profile', 'ci', '-E', 'all()'],
      extra: [],
      junitPath: 'junit.xml',
      configText: NEXTEST_TOML,
      totalCores,
      parallelPartitions,
    });
    assert.equal(groupPass.concurrent, true);
    assert.equal(groupPass.deferred, false);
    assert.equal(groupPass.testThreads, 2);
    assert.equal(parallelPasses.length, parallelPartitions);
    assert.equal(new Set(parallelPasses.map((pass) => pass.testThreads)).size, 1);
    assert.equal(
      parallelPasses.reduce((sum, pass) => sum + pass.testThreads, groupPass.testThreads),
      totalCores
    );
  }
  for (const overrides of [
    { platform: 'darwin', totalCores: 10, parallelPartitions: 4 },
    { platform: 'darwin' },
    { scope: ['--profile', 'ci', '-E', 'package(=mixdog-exthost-worker)'] },
    { extra: ['--run-ignored', 'only'] },
    { scope: ['--profile', 'default', '-E', 'all()'] },
    { totalCores: 16 },
  ]) {
    const options = {
      scope: ['--profile', 'ci', '-E', 'all()'],
      extra: [],
      platform: 'win32',
      totalCores: 20,
      parallelPartitions: 4,
      junitPath: 'junit.xml',
      configText: NEXTEST_TOML,
      ...overrides,
    };
    const { parallelPasses, groupPass } = buildParallelPlan(options);
    assert.equal(groupPass.concurrent, true);
    assert.equal(groupPass.deferred, false, JSON.stringify(overrides));
    assert.equal(
      parallelPasses.reduce((sum, pass) => sum + pass.testThreads, groupPass.testThreads),
      options.totalCores
    );
    if (options.totalCores === 10)
      assert.deepEqual(
        parallelPasses.map((pass) => pass.testThreads),
        [2, 2, 2, 2]
      );
  }
  // The M4's full gate defers the groups too: its two equal slices take all ten cores until one ends.
  const mac = buildParallelPlan({
    scope: ['--profile', 'ci', '-E', 'all()'],
    extra: [],
    platform: 'darwin',
    totalCores: 10,
    parallelPartitions: 2,
    junitPath: 'junit.xml',
    configText: NEXTEST_TOML,
  });
  assert.equal(mac.groupPass.deferred, true);
  assert.equal(mac.groupPass.testThreads, 2);
  assert.deepEqual(
    mac.parallelPasses.map((pass) => pass.testThreads),
    [5, 5]
  );
  // One core has no second share: the test-group pass runs after the partition instead of beside it.
  const oneCore = buildParallelPlan({
    scope: ['--profile', 'ci', '-E', 'all()'],
    extra: [],
    junitPath: 'junit.xml',
    configText: NEXTEST_TOML,
    parallelPartitions: 4,
    totalCores: 1,
  });
  assert.deepEqual(
    oneCore.parallelPasses.map((pass) => pass.testThreads),
    [1]
  );
  assert.equal(oneCore.groupPass.concurrent, false);
  assert.equal(oneCore.groupPass.testThreads, 1);
  assert.deepEqual(
    plan.parallelPasses.map((pass) => pass.partition),
    ['slice:1/4', 'slice:2/4', 'slice:3/4', 'slice:4/4']
  );
  const junitPaths = new Set([
    ...plan.parallelPasses.map((p) => p.junitPath),
    plan.groupPass.junitPath,
    plan.serialPass.junitPath,
  ]);
  assert.equal(junitPaths.size, 6);
  assert.ok(plan.parallelPasses.every((p) => p.extra.includes('--no-tests=pass')));
  assert.ok(plan.groupPass.extra.includes('--no-tests=pass'));
  assert.equal(plan.groupPass.partition, null);
  assert.equal(plan.groupPass.label, 'groups');
  assert.ok(plan.serialPass.extra.includes('--no-tests=pass'));
  assert.equal(plan.serialPass.partition, null);
  assert.equal(plan.serialPass.label, 'serial');

  const parallelFilter = plan.parallelPasses[0].scope[plan.parallelPasses[0].scope.indexOf('-E') + 1];
  const groupFilter = plan.groupPass.scope[plan.groupPass.scope.indexOf('-E') + 1];
  const serialFilter = plan.serialPass.scope[plan.serialPass.scope.indexOf('-E') + 1];
  assert.match(parallelFilter, /^\(all\(\)\) & not \(/);
  assert.match(groupFilter, /^\(all\(\)\) & \(.*\) & not \(/);
  assert.match(serialFilter, /^\(all\(\)\) & \(/);
  assert.doesNotMatch(serialFilter, /office-engine|pg-cluster|docx_export_roundtrip/);

  assert.throws(
    () =>
      buildParallelPlan({
        scope: ['--profile', 'ci'],
        extra: ['--partition', 'slice:1/2'],
        junitPath: 'junit.xml',
        configText: NEXTEST_TOML,
        parallelPartitions: 4,
        totalCores: 8,
      }),
    /cannot be combined with an explicit --partition/
  );
  assert.throws(
    () =>
      buildParallelPlan({
        scope: ['--profile', 'ci', '-E', 'package(a)', '-E', 'package(b)'],
        extra: [],
        junitPath: 'junit.xml',
        configText: NEXTEST_TOML,
        parallelPartitions: 4,
        totalCores: 8,
      }),
    /at most one -E/
  );
});

test('mergeJunitReports deduplicates ignored cases across passes, prefers executed over ignored, and preserves CDATA payloads', () => {
  const xml1 = `<?xml version="1.0" encoding="UTF-8"?>
<testsuites name="nextest-run" tests="3" failures="1" errors="0" time="1.250">
    <testsuite name="pkg-a" tests="3" disabled="1" errors="0" failures="1">
        <testcase name="tests::ok" classname="pkg-a" time="0.250"/>
        <testcase name="tests::boom" classname="pkg-a" time="1.000">
            <failure type="test failure">failed</failure>
            <system-out><![CDATA[literal </testcase></testsuite></testsuites> inside output]]></system-out>
        </testcase>
        <testcase name="tests::ignored_everywhere" classname="pkg-a" time="0.000">
            <skipped type="ignored"/>
        </testcase>
    </testsuite>
</testsuites>`;
  const xml2 = `<?xml version="1.0" encoding="UTF-8"?>
<testsuites name="nextest-run" tests="0" failures="0" errors="0" time="0.000"/>`;
  const xml3 = `<?xml version="1.0" encoding="UTF-8"?>
<testsuites name="nextest-run" tests="2" failures="0" errors="0" time="0.500">
    <testsuite name="pkg-a" tests="2" disabled="2" errors="0" failures="0">
        <testcase name="tests::ignored_everywhere" classname="pkg-a" time="0.000">
            <skipped type="ignored"/>
        </testcase>
        <testcase name="tests::ignored_then_run" classname="pkg-a" time="0.000">
            <skipped type="ignored"/>
        </testcase>
    </testsuite>
</testsuites>`;
  const xml4 = `<?xml version="1.0" encoding="UTF-8"?>
<testsuites name="nextest-run" tests="1" failures="0" errors="0" time="0.250">
    <testsuite name="pkg-a" tests="1" disabled="0" errors="0" failures="0">
        <testcase name="tests::ignored_then_run" classname="pkg-a" time="0.250"/>
    </testsuite>
</testsuites>`;

  const merged = mergeJunitReports([xml1, xml2, xml3, xml4]);
  assert.match(merged, /tests="4" failures="1" errors="0" time="2\.000"/);
  assert.match(merged, /literal <\/testcase><\/testsuite><\/testsuites> inside output/);
  const parsed = parseJunit(merged);
  assert.deepEqual(
    parsed.map((c) => [c.binaryId, c.name, c.status]),
    [
      ['pkg-a', 'tests::ok', 'pass'],
      ['pkg-a', 'tests::boom', 'fail'],
      ['pkg-a', 'tests::ignored_everywhere', 'ignored'],
      ['pkg-a', 'tests::ignored_then_run', 'pass'],
    ]
  );
});

function writeFakeNextestScript(dir) {
  const scriptPath = join(dir, 'fake-nextest.mjs');
  writeFileSync(
    scriptPath,
    `import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';

const args = process.argv.slice(2);
const opt = (flag) => {
  const i = args.indexOf(flag);
  return i >= 0 ? args[i + 1] : null;
};
const cfgPath = opt('--config-file');
const cfgText = readFileSync(cfgPath, 'utf8');
const junitMatch = /^path\\s*=\\s*"([^"]+)"/m.exec(cfgText.slice(cfgText.indexOf('[profile.ci.junit]')));
const junitName = junitMatch[1];
const passId = junitName.replace(/^junit\\./, '').replace(/\\.xml$/, '');
const partition = opt('--partition') ?? passId;
const junitFile = join(process.env.FAKE_JUNIT_DIR, junitName);
const mode = process.env.FAKE_MODE ?? 'ok';

const finish = () => {
  mkdirSync(dirname(junitFile), { recursive: true });
  const writeXml = (cases) => {
    const fails = cases.filter((c) => c.fail).length;
    const disabled = cases.filter((c) => c.ignored).length;
    const body = cases
      .map((c) => {
        const inner = c.fail
          ? '<failure type="test failure">' + c.fail + '</failure>'
          : c.ignored
            ? '<skipped type="ignored"/>'
            : '';
        return '<testcase name="' + c.name + '" classname="' + c.suite + '" time="0.010">' + inner + '</testcase>';
      })
      .join('');
    const suites = cases.length
      ? '<testsuite name="' +
        cases[0].suite +
        '" tests="' +
        cases.length +
        '" disabled="' +
        disabled +
        '" failures="' +
        fails +
        '" errors="0">' +
        body +
        '</testsuite>'
      : '';
    writeFileSync(
      junitFile,
      '<?xml version="1.0" encoding="UTF-8"?><testsuites name="nextest-run" tests="' +
        cases.length +
        '" failures="' +
        fails +
        '" errors="0" time="0.010">' +
        suites +
        '</testsuites>'
    );
  };

  const slug = partition.replace(/[^a-z0-9]/g, '_');
  if (mode === 'empty') {
    writeXml([]);
    process.exit(0);
  }
  if (mode === 'sparse') {
    writeXml(partition === 'slice:1/4' ? [{ suite: 'pkg', name: 'only_one' }] : []);
    process.exit(0);
  }
  if (mode === 'duplicate-executed') {
    writeXml([{ suite: 'pkg', name: 'shared_case' }]);
    process.exit(0);
  }
  if (mode === 'repeated-ignored') {
    writeXml([
      { suite: 'pkg', name: 'case_' + slug },
      { suite: 'pkg', name: 'ignored_helper', ignored: true },
    ]);
    process.exit(0);
  }
  if (mode === 'ignored-and-run') {
    writeXml([
      { suite: 'pkg', name: 'case_' + slug },
      partition === 'serial'
        ? { suite: 'pkg', name: 'resolved_case' }
        : { suite: 'pkg', name: 'resolved_case', ignored: true },
    ]);
    process.exit(0);
  }
  if (mode === 'multi-fail') {
    if (partition === 'slice:2/4') {
      console.error('failure output from partition 2');
      writeXml([{ suite: 'pkg', name: 'p2_fail', fail: 'boom 2' }]);
      process.exit(100);
    }
    if (partition === 'slice:4/4') {
      console.error('failure output from partition 4');
      writeXml([{ suite: 'pkg', name: 'p4_fail', fail: 'boom 4' }]);
      process.exit(100);
    }
    console.log('ok output from ' + partition);
    writeXml([{ suite: 'pkg', name: 'case_' + slug }]);
    process.exit(0);
  }
  writeXml([{ suite: 'pkg', name: 'case_' + slug }]);
  process.exit(0);
};

if (mode === 'concurrency') {
  process.stdin.resume();
  process.stdin.on('end', finish);
} else {
  finish();
}
`,
    'utf8'
  );
  return scriptPath;
}

test('runParallelPlan runs 4 partitions concurrently, deduplicates ignored cases, fails on duplicate execution, propagates failures, and checks Windows PATH', async () => {
  const work = mkdtempSync(join(tmpdir(), 'mixdog-run-nextest-test-'));
  try {
    const fakeScript = writeFakeNextestScript(work);
    const fakeSpawn = (_cmd, args, opts) => spawn(process.execPath, [fakeScript, ...args], opts);
    const junitPath = join(work, 'junit-out', 'junit.xml');
    const baseOpts = (mode, extraEnv = {}, extraOpts = {}) => ({
      scope: ['--config-file', 'native/core/.config/nextest.toml', '--profile', 'ci', '-E', 'all()'],
      extra: ['--no-tests=fail'],
      junitPath,
      configText: NEXTEST_TOML,
      parallelPartitions: 4,
      totalCores: 16,
      env: { ...process.env, FAKE_JUNIT_DIR: dirname(junitPath), FAKE_MODE: mode, ...extraEnv },
      platform: 'linux',
      spawnImpl: fakeSpawn,
      stdoutWrite: () => {},
      stderrWrite: () => {},
      ...extraOpts,
    });

    // 1. Event-driven concurrency barrier (no timed waits): 4 partitions + groups pass overlap in wave 1,
    // followed exclusively by the serial pass (threads-required != 1) + temp JUnit cleanup.
    const activeWave1 = new Set();
    let peakWave1 = 0;
    let completedWave1 = 0;
    let serialSawActiveWave1 = -1;
    let serialSawCompletedWave1 = -1;
    let releaseScheduled = false;
    const barrierSpawn = (_cmd, args, opts) => {
      const child = spawn(process.execPath, [fakeScript, ...args], { ...opts, stdio: ['pipe', 'pipe', 'pipe'] });
      const cfgIndex = args.indexOf('--config-file');
      const cfgText = cfgIndex >= 0 ? readFileSync(args[cfgIndex + 1], 'utf8') : '';
      const isSerial = /path\s*=\s*"junit\.serial\.xml"/.test(cfgText);
      if (!isSerial) {
        activeWave1.add(child);
        peakWave1 = Math.max(peakWave1, activeWave1.size);
        child.on('close', () => {
          activeWave1.delete(child);
          completedWave1 += 1;
        });
        if (!releaseScheduled) {
          releaseScheduled = true;
          setImmediate(() => {
            releaseScheduled = false;
            for (const c of activeWave1) c.stdin.end();
          });
        }
      } else {
        serialSawActiveWave1 = activeWave1.size;
        serialSawCompletedWave1 = completedWave1;
        child.stdin.end();
      }
      return child;
    };
    const okRun = await runParallelPlan(baseOpts('concurrency', {}, { spawnImpl: barrierSpawn }));
    assert.equal(okRun.status, 0);
    assert.equal(peakWave1, 5, 'all 4 parallel partitions and the test-group pass ran concurrently');
    assert.equal(serialSawActiveWave1, 0, 'no wave-1 pass was still active when exclusive serial started');
    assert.equal(serialSawCompletedWave1, 5, 'all 4 partitions and groups finished before exclusive serial started');
    assert.equal(parseJunit(readFileSync(junitPath, 'utf8')).length, 6);
    assert.equal(existsSync(join(dirname(junitPath), 'junit.part-1.xml')), false, 'temp part junit cleaned up');
    assert.equal(existsSync(join(dirname(junitPath), 'junit.groups.xml')), false, 'temp groups junit cleaned up');
    assert.equal(existsSync(join(dirname(junitPath), 'junit.serial.xml')), false, 'temp serial junit cleaned up');

    // 2. P1 regression: every pass reports the same #[ignore]d case -> exit 0, merged JUnit & receipt hold 1 ignored record.
    const ignoredRun = await runParallelPlan(baseOpts('repeated-ignored'));
    assert.equal(ignoredRun.status, 0);
    const ignoredXml = readFileSync(junitPath, 'utf8');
    const ignoredCases = parseJunit(ignoredXml);
    assert.equal(ignoredCases.length, 7);
    assert.deepEqual(
      ignoredCases.filter((c) => c.name === 'ignored_helper').map((c) => c.status),
      ['ignored']
    );
    const fakeByName = new Map([
      ['pkg', { manifest: 'crates/pkg/Cargo.toml', targets: [{ kind: 'lib', name: 'pkg' }] }],
    ]);
    const receiptView = invocationRecords(ignoredXml, fakeByName, ['--profile', 'ci']);
    assert.equal(receiptView.problems.length, 0);
    assert.equal(
      receiptView.records.filter((r) => r.id[4] === 'ignored_helper').length,
      1,
      'receipt holds exactly one ignored record'
    );

    // 3. Ignored in 5 passes and executed in 1 pass resolves to the single executed record.
    const resolvedRun = await runParallelPlan(baseOpts('ignored-and-run'));
    assert.equal(resolvedRun.status, 0);
    const resolvedCases = parseJunit(readFileSync(junitPath, 'utf8'));
    assert.deepEqual(
      resolvedCases.filter((c) => c.name === 'resolved_case').map((c) => c.status),
      ['pass']
    );

    // 4. Failures in partitions 2 and 4 both fail the run, complete all passes, and preserve all output & JUnit failures.
    let stdout2 = '';
    let stderr2 = '';
    const failRun = await runParallelPlan(
      baseOpts('multi-fail', {}, { stdoutWrite: (s) => (stdout2 += s), stderrWrite: (s) => (stderr2 += s) })
    );
    assert.equal(failRun.status, 100);
    assert.match(stderr2, /\[part 2\/4\] failure output from partition 2/);
    assert.match(stderr2, /\[part 4\/4\] failure output from partition 4/);
    assert.match(stderr2, /FAILED \(part 2\/4\): pkg p2_fail/);
    assert.match(stderr2, /FAILED \(part 4\/4\): pkg p4_fail/);
    assert.match(stdout2, /\[groups\] ok output from groups/);
    assert.match(stdout2, /\[serial\] ok output from serial/);
    const failedMerged = parseJunit(readFileSync(junitPath, 'utf8'));
    assert.equal(failedMerged.length, 6);
    assert.deepEqual(
      failedMerged.filter((c) => c.status === 'fail').map((c) => c.name),
      ['p2_fail', 'p4_fail']
    );

    // 5. Duplicate EXECUTED testcase across partitions still fails loudly.
    let stderr3 = '';
    const dupRun = await runParallelPlan(baseOpts('duplicate-executed', {}, { stderrWrite: (s) => (stderr3 += s) }));
    assert.equal(dupRun.status, 1);
    assert.match(stderr3, /duplicate executed testcase pkg shared_case/);

    // 6. --no-tests=fail passes when at least one partition runs a test, fails with 4 when all partitions run 0 tests.
    const sparseRun = await runParallelPlan(baseOpts('sparse'));
    assert.equal(sparseRun.status, 0);
    const emptyRun = await runParallelPlan(baseOpts('empty'));
    assert.equal(emptyRun.status, 4);

    // 7. Windows PATH-length check blocks launch loudly before spawning any partition when PATH + nextest additions > 8191.
    const metaPath = join(work, 'binaries-metadata.json');
    writeFileSync(
      metaPath,
      JSON.stringify({
        'rust-build-meta': {
          'build-directory': 'E:/build-root/target-windows',
          'base-output-directories': ['debug'],
          'linked-paths': Array.from({ length: 10 }, (_, i) => `debug/build/c${i}/out`),
        },
      }),
      'utf8'
    );
    let spawnedCount = 0;
    let stderr5 = '';
    const blockedRun = await runParallelPlan({
      ...baseOpts(
        'ok',
        { PATH: `C:\\WINDOWS\\system32;${'X'.repeat(8150)}` },
        {
          scope: [
            '--binaries-metadata',
            metaPath,
            '--config-file',
            'native/core/.config/nextest.toml',
            '--profile',
            'ci',
            '-E',
            'all()',
          ],
          platform: 'win32',
          toolchain: { sysroot: 'C:\\rustup\\toolchains\\1.99.1', hostTriple: 'x86_64-pc-windows-msvc' },
          spawnImpl: (...args) => {
            spawnedCount += 1;
            return fakeSpawn(...args);
          },
          stderrWrite: (s) => (stderr5 += s),
        }
      ),
    });
    assert.equal(blockedRun.status, 1);
    assert.equal(spawnedCount, 0, 'no partition spawns when PATH check fails');
    assert.match(stderr5, /8191/);
  } finally {
    rmSync(work, { recursive: true, force: true });
  }
});

test('PATH-check failure closes MIXDOG_RECEIPT with exit status 1 and the limit error so reconcile reports the real cause', () => {
  const work = mkdtempSync(join(tmpdir(), 'mixdog-path-receipt-test-'));
  try {
    const receiptFile = join(work, 'ci.json');
    const envStub = {
      GITHUB_REPOSITORY: 'org/repo',
      GITHUB_WORKFLOW_REF: 'org/repo/.github/workflows/release-gate.yml@refs/heads/main',
      GITHUB_RUN_ID: '1',
      GITHUB_RUN_ATTEMPT: '1',
      MIXDOG_LEG: 'windows/core-tests/1of1',
      MIXDOG_LEG_OS: 'windows',
    };
    const errMsg = "Windows test PATH length 8456 exceeds cmd.exe's 8191-character limit";
    beginReceipt(receiptFile, 'nextest', { slot: 'ci' }, envStub);
    finishReceipt(receiptFile, 1, { records: [], error: errMsg });
    const closed = JSON.parse(readFileSync(receiptFile, 'utf8'));
    assert.equal(closed.complete, true);
    assert.equal(closed.exitCode, 1);
    assert.equal(closed.error, errMsg);
    const problems = integrityProblems(closed);
    assert.ok(
      problems.some((p) => p.includes('ended with exit status 1') && p.includes('8191')),
      `integrityProblems must surface the PATH-limit cause (got ${JSON.stringify(problems)})`
    );

    if (process.platform === 'win32') {
      const cliReceipt = join(work, 'cli-ci.json');
      writeFileSync(join(work, 'junit.xml'), '<testsuites/>', 'utf8');
      const metaPath = join(work, 'binaries-metadata.json');
      writeFileSync(
        metaPath,
        JSON.stringify({
          'rust-build-meta': {
            'build-directory': 'E:/build-root/target-windows',
            'base-output-directories': ['debug'],
            'linked-paths': Array.from(
              { length: 120 },
              (_, i) => `debug/build/crate-${String(i).padStart(3, '0')}-0123456789abcdef/out`
            ),
          },
        }),
        'utf8'
      );
      const res = spawnSync(
        process.execPath,
        [
          join(ROOT, 'scripts/ci/run-nextest.mjs'),
          '--junit',
          join(work, 'junit.xml'),
          '--',
          '--binaries-metadata',
          metaPath,
          '--profile',
          'ci',
        ],
        {
          env: {
            ...process.env,
            ...envStub,
            MIXDOG_SLOT: 'ci',
            MIXDOG_RECEIPT: cliReceipt,
          },
          encoding: 'utf8',
        }
      );
      assert.equal(res.status, 1);
      assert.match(res.stderr, /8191/);
      assert.equal(existsSync(join(work, 'junit.xml')), false, "an earlier run's report must not pass for this run's");
      assert.equal(existsSync(cliReceipt), true, 'single-process PATH failure must still write MIXDOG_RECEIPT');
      const cliParsed = JSON.parse(readFileSync(cliReceipt, 'utf8'));
      assert.equal(cliParsed.complete, true);
      assert.equal(cliParsed.exitCode, 1);
      assert.match(cliParsed.error ?? '', /8191/);
    }
  } finally {
    rmSync(work, { recursive: true, force: true });
  }
});

test('the full Windows gate starts groups in the first freed slot and waits for it before exclusive tests', async (t) => {
  const work = mkdtempSync(join(tmpdir(), 'mixdog-run-nextest-defer-'));
  t.after(() => rmSync(work, { recursive: true, force: true }));
  const flush = () => new Promise((resolve) => setImmediate(resolve));
  const active = new Map();
  const started = [];
  const spawnImpl = (_cmd, args) => {
    const config = parseToml(readFileSync(args[args.indexOf('--config-file') + 1], 'utf8'));
    const file = config.profile.ci.junit.path;
    const id = file.slice('junit.'.length, -'.xml'.length);
    const child = new EventEmitter();
    started.push(id);
    if (id !== 'serial') assert.equal(args[args.indexOf('--test-threads') + 1], id === 'groups' ? '2' : '5', id);
    active.set(id, (code = 0) => {
      active.delete(id);
      const failure = code ? '<failure type="test failure">boom</failure>' : '';
      writeFileSync(
        join(work, file),
        `<testsuites tests="1"><testsuite name="pkg" tests="1" failures="${code ? 1 : 0}"><testcase name="${id}" classname="pkg">${failure}</testcase></testsuite></testsuites>`
      );
      child.emit('close', code, null);
    });
    return child;
  };
  const run = runParallelPlan({
    scope: ['--profile', 'ci', '-E', 'all()'],
    extra: ['--no-tests=fail'],
    junitPath: join(work, 'junit.xml'),
    configText: NEXTEST_TOML,
    platform: 'win32',
    totalCores: 20,
    parallelPartitions: 4,
    env: {},
    checkPath: false,
    spawnImpl,
    stdoutWrite: () => {},
    stderrWrite: () => {},
  });
  const parts = Array.from({ length: 4 }, (_, i) => `part-${i + 1}`);
  assert.deepEqual(started, parts);
  active.get('part-4')(100);
  await flush();
  assert.deepEqual(started, [...parts, 'groups']);
  assert.equal(active.size, 4);
  for (const [id, finish] of active) {
    if (id !== 'groups') finish(id === 'part-2' ? 2 : 0);
  }
  await flush();
  assert.deepEqual([...active.keys()], ['groups']);
  active.get('groups')();
  await flush();
  assert.deepEqual([...active.keys()], ['serial']);
  active.get('serial')();
  const { status, mergedXml } = await run;
  assert.equal(status, 2, 'the first failure in plan order wins');
  const cases = parseJunit(mergedXml);
  assert.deepEqual(
    cases.map((tc) => tc.name),
    [...parts, 'groups', 'serial']
  );
  assert.deepEqual(
    cases.filter((tc) => tc.status === 'fail').map((tc) => tc.name),
    ['part-2', 'part-4']
  );
  const packages = new Map([['pkg', { manifest: 'crates/pkg/Cargo.toml', targets: [{ kind: 'lib', name: 'pkg' }] }]]);
  const receipt = invocationRecords(mergedXml, packages, ['--profile', 'ci']);
  assert.deepEqual(receipt.problems, []);
  assert.equal(receipt.records.length, parts.length + 2);
  for (const id of started) assert.equal(existsSync(join(work, `junit.${id}.xml`)), false);
});
