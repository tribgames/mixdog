import assert from 'node:assert/strict';
import {
  appendFileSync,
  cpSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  readdirSync,
  rmSync,
  writeFileSync,
} from 'node:fs';
import { availableParallelism, tmpdir } from 'node:os';
import { dirname, join, posix } from 'node:path';
import test from 'node:test';
import { execFile as execFileCallback, execFileSync, spawn, spawnSync } from 'node:child_process';
import { promisify } from 'node:util';

import { parse } from 'yaml'; // throws on duplicate mapping keys
import { PROTOCOL_CLIENT_TEST_PATH } from './node-shards.mjs';
import { SHIPPED_MIXDOGD, SHIPPED_RELAY } from './coverage/wiring.mjs';
import { FULL_STEP } from './gate-proof.mjs';
import { GREEN_STEP } from './last-green.mjs';
import { fileURLToPath } from 'node:url';
import { buildScriptReads, inputProblems, isCoreInput, outsideReads } from './core-inputs.mjs';
import { readWorkspace, selectCore, STORE_BUILDS, STORES, storeInputs } from './core-select.mjs';
import { programProblems, readerProblems } from './input-readers.mjs';
import { LANES, laneReadProblems, laneSources, WHOLE_CORE_READERS } from './lane-core-reads.mjs';
import { familyOfKey } from './prune-predecessor-cache.mjs';

// The wiring of .github/workflows/release-gate.yml and rust-core-unix.yml that a typo breaks silently: a job that needs a job that
// does not exist, an artifact downloaded that no needed job uploaded, an output the selector never writes, a job without a timeout.
const ROOT = new URL('../../', import.meta.url);
// Several scans read every source of the core.
const texts = new Map();
const read = (path) => {
  if (!texts.has(path)) texts.set(path, readFileSync(new URL(path, ROOT), 'utf8'));
  return texts.get(path);
};
const gateText = read('.github/workflows/release-gate.yml');
const gate = parse(gateText);
const unix = parse(read('.github/workflows/rust-core-unix.yml'));
const execFile = promisify(execFileCallback);
const bashPath = () =>
  process.platform === 'win32' ? `${process.env.ProgramFiles || 'C:/Program Files'}/Git/bin/bash.exe` : 'bash';
// Each script run here starts some thirty processes: four at once, as on a hosted runner, leave a developer's PC usable.
let idle = Math.min(4, availableParallelism());
const waiting = [];
async function limited(run) {
  if (idle > 0) idle -= 1;
  else await new Promise((resolve) => waiting.push(resolve));
  try {
    return await run();
  } finally {
    const next = waiting.shift();
    if (next) next();
    else idle += 1;
  }
}
const needsOf = (job) => [job.needs ?? []].flat();
const stepsOf = (job) => job.steps ?? [];
// The step outputs a script of the gate writes (stdout and $GITHUB_OUTPUT), from a run of it at the repository root; `args`
// takes a scratch folder for the files it is given.
const scriptOutputs = (script, { args = () => [], env = {} } = {}) => {
  const dir = mkdtempSync(join(tmpdir(), 'gate-outputs-'));
  const output = join(dir, 'github-output');
  writeFileSync(output, '');
  try {
    const stdout = execFileSync(process.execPath, [script, ...args(dir)], {
      cwd: fileURLToPath(ROOT),
      encoding: 'utf8',
      stdio: ['ignore', 'pipe', 'pipe'],
      env: { ...process.env, ...env, GITHUB_OUTPUT: output },
    });
    return `${stdout}\n${readFileSync(output, 'utf8')}`.split('\n').flatMap((line) => /^(\w+)=/.exec(line)?.[1] ?? []);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
};
// The selector's answer when it selects every crate of `names`, each read as an empty folder.
let emptyCrate;
test.after(() => emptyCrate && rmSync(emptyCrate, { recursive: true, force: true }));
const selectAll = (names = []) => {
  emptyCrate ??= mkdtempSync(join(tmpdir(), 'gate-crate-'));
  const packages = names.map((name) => ({ name, manifest_path: join(emptyCrate, 'Cargo.toml'), dependencies: [] }));
  return selectCore({ root: fileURLToPath(ROOT), changed: [], all: true, metadata: { packages }, stage: [] });
};
let coreWorkspace;
const workspace = () => {
  process.env.RUSTUP_TOOLCHAIN ??= 'stable';
  coreWorkspace ??= readWorkspace({ root: fileURLToPath(ROOT) });
  return coreWorkspace;
};
// Each Postgres nextest profile the selector hands out, with the workspace crate whose selection brings it.
let pgProfileList;
const pgProfiles = () => {
  pgProfileList ??= workspace().flatMap(({ name }) =>
    JSON.parse(selectAll([name]).core_pg_matrix).include.map(({ profile }) => ({ profile, name }))
  );
  return pgProfileList;
};

function ancestors(jobs, name, seen = new Set()) {
  for (const dep of needsOf(jobs[name])) {
    if (!seen.has(dep)) {
      seen.add(dep);
      ancestors(jobs, dep, seen);
    }
  }
  return seen;
}

// Without a limit GitHub lets a hung job run for six hours, on a self-hosted runner for five days.
test('every job of every workflow has a time limit, a call of another workflow aside', () => {
  const files = readdirSync(new URL('.github/workflows/', ROOT)).filter((file) => file.endsWith('.yml'));
  const unlimited = files.flatMap((file) =>
    Object.entries(parse(read(`.github/workflows/${file}`)).jobs)
      .filter(([, job]) => !job.uses && job['timeout-minutes'] === undefined)
      .map(([name]) => `${file}: ${name}`)
  );
  assert.deepEqual(unlimited, []);
});

// Cargo 1.100 dropped deps/ and .fingerprint/, which prune-core-target, lint-check-cache, forget-kept-programs and
// sweep-kept-tests read. A called workflow takes no environment from its caller, and a container none from its job.
test('every workflow that runs cargo or installs Rust, and every container script that does, keeps the old build folder layout', () => {
  const OPT_OUT = '__CARGO_TEMPORARY_BUILD_DIR_NEW_LAYOUT_OPT_OUT';
  const CARGO = /(?:^|[\s;&|(])cargo (?:\+\S+ )?[a-z]|run-(?:nextest|doctest)\.mjs/m;
  const runs = [];
  for (const file of readdirSync(new URL('.github/workflows/', ROOT)).filter((name) => name.endsWith('.yml'))) {
    const workflow = parse(read(`.github/workflows/${file}`));
    const steps = Object.values(workflow.jobs).flatMap(stepsOf);
    if (!steps.some((step) => step.uses?.startsWith('dtolnay/rust-toolchain@') || CARGO.test(step.run ?? ''))) continue;
    runs.push(file);
    assert.equal(workflow.env?.[OPT_OUT], '1', file);
  }
  for (const file of [
    'release-gate.yml',
    'mixdogd-build.yml',
    'graph-release.yml',
    'desktop-package.yml',
    'linux-arm-push.yml',
  ])
    assert.ok(runs.includes(file), file);
  for (const script of ['linux-build-core-old-glibc.sh', 'linux-build-native-old-glibc.sh']) {
    const text = read(`apps/desktop/scripts/${script}`);
    const set = text.indexOf(`export ${OPT_OUT}=1`);
    assert.ok(set >= 0 && set < text.indexOf('cargo build'), script);
  }
});

// the tables name their workflows by literal file name so the coverage inventory can name every case they register
for (const label of ['release-gate.yml', 'rust-core-unix.yml']) {
  const workflow = { 'release-gate.yml': gate, 'rust-core-unix.yml': unix }[label];
  test(`${label}: every needs names an existing job, no job needs itself or a cycle, every job has a timeout`, () => {
    for (const [name, job] of Object.entries(workflow.jobs)) {
      for (const dep of needsOf(job)) assert.ok(workflow.jobs[dep], `${name} needs ${dep}, which does not exist`);
      assert.ok(!ancestors(workflow.jobs, name).has(name), `${name} is in a needs cycle`);
      const timeout = job['timeout-minutes'];
      const conditional =
        typeof timeout === 'string' && /^\$\{\{\s*.+\s+&&\s+([1-9]\d*)\s+\|\|\s+([1-9]\d*)\s*\}\}$/.test(timeout);
      assert.ok((Number.isFinite(timeout) && timeout > 0) || conditional, `${name} has no timeout-minutes`);
    }
  });

  test(`${label}: every third-party action is pinned by a commit hash, and every local action exists with the inputs it is given`, () => {
    for (const [name, job] of Object.entries(workflow.jobs)) {
      for (const step of stepsOf(job)) {
        if (!step.uses) continue;
        if (step.uses.startsWith('./')) {
          const action = parse(read(`${step.uses.slice(2)}/action.yml`));
          for (const input of Object.keys(step.with ?? {}))
            assert.ok(action.inputs?.[input], `${name}: ${step.uses} has no input ${input}`);
        } else {
          assert.match(step.uses, /@[0-9a-f]{40}\b/, `${name}: ${step.uses} is not pinned by a commit hash`);
        }
      }
    }
  });

  test(`${label}: every artifact a job downloads is uploaded by a job it needs, directly or through the jobs it needs`, () => {
    const uploads = new Map();
    for (const [name, job] of Object.entries(workflow.jobs)) {
      for (const step of stepsOf(job)) {
        if (step.uses?.startsWith('actions/upload-artifact@'))
          uploads.set(name, [...(uploads.get(name) ?? []), step.with.name]);
      }
    }
    // A matrix name (`core-tests-${{ matrix.os }}`) is compared up to its first expression.
    const stem = (name) => name.split('${{')[0];
    for (const [name, job] of Object.entries(workflow.jobs)) {
      for (const step of stepsOf(job)) {
        if (!step.uses?.startsWith('actions/download-artifact@')) continue;
        // a pattern download (the evidence of every leg, the nextest listings) names a family; the composite upload-evidence action and
        // the listing upload of core-list produce them, and the reconciliation fails when a declared one is absent
        if (step.with.pattern) {
          assert.ok(name === 'complete', `${name} downloads a pattern`);
          continue;
        }
        // the release's own builds (mixdogd for core-real, mixdog-relay for relay-rust), waited for on the release's call:
        // read through the Actions API the wait polls, because a plain download can lag the listing
        if (
          (name === 'core-real' && step.with.name === SHIPPED_MIXDOGD) ||
          (name === 'relay-rust' && step.with.name === SHIPPED_RELAY)
        ) {
          assert.ok(
            step.with['github-token'] === '${{ github.token }}' && step.with['run-id'] === '${{ github.run_id }}',
            `${name} downloads ${step.with.name} through the Actions API it waited on`
          );
          continue;
        }
        // Neither smoke waits for the other profile or the other systems.
        if (name === 'core-real-dev' && stem(step.with.name) === 'mixdogd-dev-') {
          assert.deepEqual(needsOf(job), ['changes', 'mixdogd-linux']);
          assert.ok(
            !stepsOf(job).some((other) => /wait-for-artifact\.sh mixdogd-dev-/.test(other.run ?? '')),
            'core-real-dev must not poll for mixdogd-dev on a runner'
          );
          assert.deepEqual(needsOf(workflow.jobs['core-real']), ['changes']);
          assert.ok(
            !stepsOf(workflow.jobs['core-real']).some((other) =>
              /wait-for-artifact\.sh mixdogd-dev-/.test(other.run ?? '')
            ),
            'core-real must not poll for mixdogd-dev on a runner'
          );
        }
        const wanted = stem(step.with.name);
        const from = [...ancestors(workflow.jobs, name)].filter((up) =>
          (uploads.get(up) ?? []).some((have) => stem(have) === wanted)
        );
        assert.ok(from.length > 0, `${name} downloads ${step.with.name}, which no job it needs uploads`);
      }
    }
  });
}

test('release-gate.yml: complete requires every other job, and checks the result of each it lists', () => {
  const others = Object.keys(gate.jobs).filter((name) => name !== 'complete');
  assert.deepEqual([...needsOf(gate.jobs.complete)].sort(), [...others].sort());
  const script = stepsOf(gate.jobs.complete)[0].run;
  const results = Object.entries(stepsOf(gate.jobs.complete)[0].env).filter(
    ([name, value]) => !name.startsWith('SEL_') && /needs\.[\w-]+\.result/.test(value)
  );
  assert.equal(results.length, others.length);
  for (const name of others)
    assert.match(JSON.stringify(stepsOf(gate.jobs.complete)[0].env), new RegExp(`needs\\.${name}\\.result`));
  for (const variable of Object.keys(stepsOf(gate.jobs.complete)[0].env))
    assert.match(script, new RegExp(`\\$${variable}\\b`), `${variable} is never checked`);
});

test('release-gate.yml: every output a job reads from `changes` is declared, and written by the selection or by the script of its step', () => {
  const declared = Object.keys(gate.jobs.changes.outputs);
  const used = new Set([...gateText.matchAll(/needs\.changes\.outputs\.(\w+)/g)].map((match) => match[1]));
  for (const name of used) assert.ok(declared.includes(name), `needs.changes.outputs.${name} is not declared`);
  const selectionScript = stepsOf(gate.jobs.changes).find((step) => step.id === 'paths').run;
  // What each step's script writes: core-select.mjs, core-align.mjs over an empty selection, node-shards.mjs, and gate-proof.mjs
  // without commits to prove (proven=false).
  const scripts = {
    core: Object.keys(selectAll()),
    align: scriptOutputs('scripts/ci/core-align.mjs', {
      args: (dir) => {
        writeFileSync(join(dir, 'whole'), '');
        writeFileSync(join(dir, 'members.json'), '{"packages":[]}');
        return ['args', '--packages', '', '--metadata', join(dir, 'members.json'), '--whole', join(dir, 'whole')];
      },
      // the step writes the same two for the crates macOS and Windows test, prefixed
    }).flatMap((name) => [name, `system_${name}`]),
    shards: scriptOutputs('scripts/ci/node-shards.mjs'),
    proof: scriptOutputs('scripts/ci/gate-proof.mjs', { env: { BASE: '', HEAD: '' } }),
    // Not run: it asks GitHub.
    green: [/GITHUB_OUTPUT, `(\w+)=/.exec(read('scripts/ci/last-green.mjs'))[1]],
  };
  for (const [name, expression] of Object.entries(gate.jobs.changes.outputs)) {
    const [, step, output] = /steps\.(\w+)\.outputs\.(\w+)/.exec(expression);
    if (step === 'paths') {
      const written = new RegExp(`(?:flag ${output}\\b|"${output}=|\\b${output}\\b[^\\n]*(?:;|do))`).test(
        selectionScript
      );
      assert.ok(written, `${name}: the selection step never writes ${output}`);
    } else {
      assert.ok(scripts[step], `${name}: step ${step} has no script here`);
      assert.ok(scripts[step].includes(output), `${name}: the script of step ${step} never writes ${output}`);
    }
  }
});

test('release-gate.yml: unowned shared inputs cannot be excluded by workflow path filters', () => {
  for (const event of ['pull_request', 'push']) {
    assert.ok(Object.hasOwn(gate.on, event));
    assert.equal(gate.on[event]?.paths, undefined, `${event} must reach the conservative selector for every input`);
    assert.equal(gate.on[event]?.['paths-ignore'], undefined);
  }
});

const runOf = (job) =>
  stepsOf(job)
    .map((step) => step.run ?? '')
    .join('\n');
const computerSteps = () => {
  const desktop = gate.jobs['desktop-computer'];
  return {
    desktop,
    helper: desktop.steps.find((step) => step.name === 'Build the native Computer Use helper'),
    suite: desktop.steps.find((step) => step.name === 'Run the Computer Use suites on Windows'),
  };
};

test('release-gate.yml: the Rust core is built once per system and its tests run from that build', () => {
  const build = gate.jobs['core-build-linux'];
  const tests = gate.jobs['core-tests-linux'];
  assert.deepEqual(needsOf(tests), ['changes', 'core-build-linux']);
  assert.equal(build.strategy.matrix, '${{ fromJSON(needs.changes.outputs.build_matrix_linux) }}');
  assert.equal(tests.strategy.matrix, '${{ fromJSON(needs.changes.outputs.test_matrix_linux) }}');
  const archiveCmd = stepsOf(build).find((step) => /cargo nextest archive /.test(step.run ?? ''))?.run ?? '';
  assert.match(
    archiveCmd,
    /cargo nextest archive --manifest-path Cargo\.toml --locked --timings --tests \$ARCHIVE_ARGS "\$\{features\[@\]\}" --zstd-long --archive-file "\$RUNNER_TEMP\/core-tests-\$\{GATE_KEY\}-linux\.tar\.zst"/
  );
  assert.doesNotMatch(
    archiveCmd,
    /--lib\b|--bins\b/,
    '--tests alone must be used so test = false targets stay excluded'
  );
  const archive = stepsOf(build).find((step) => step.with?.archive === false);
  assert.equal(archive?.with.name, 'core-tests-${{ env.GATE_KEY }}-linux.tar.zst');
  assert.equal(posix.basename(archive.with.path), archive.with.name);
  // every consumer reads that upload by its id over several connections (fetch-artifact.mjs)
  assert.equal(archive.id, 'archive');
  assert.equal(build.outputs.archive_id, '${{ steps.archive.outputs.artifact-id }}');
  for (const consumer of ['core-tests-linux', 'core-list-linux', 'core-pg', 'core-entry']) {
    const job = gate.jobs[consumer];
    const steps = stepsOf(job);
    assert.deepEqual(job.permissions, { contents: 'read', actions: 'read' }, consumer);
    assert.equal(job.defaults.run.shell, 'bash', `${consumer}: with pipefail, a failed download fails its pipe`);
    const fetches = steps.filter((step) => /fetch-artifact\.mjs/.test(step.run ?? ''));
    assert.equal(fetches.length, 1, consumer);
    assert.equal(fetches[0].env.GH_TOKEN, '${{ github.token }}', consumer);
    assert.equal(fetches[0].env.ARCHIVE_ID, '${{ needs.core-build-linux.outputs.archive_id }}', consumer);
    assert.ok(!steps.some((step) => step.with?.name === archive.with.name), consumer);
    if (consumer === 'core-list-linux') {
      assert.equal(fetches[0].run, 'node scripts/ci/fetch-artifact.mjs "$ARCHIVE_ID" > core-tests.tar.zst');
      continue;
    }
    // unpacked while it arrives, beside the setup; no test starts before all of it is there and checked
    assert.equal(fetches[0].background, true, consumer);
    assert.match(
      fetches[0].run,
      /then cat core-tests\.tar\.zst; else node scripts\/ci\/fetch-artifact\.mjs "\$ARCHIVE_ID"; fi \|\s+tar -x --zstd -f - -C core-extract\s*$/,
      consumer
    );
    const wait = steps.findIndex((step) => [step.wait ?? []].flat().includes(fetches[0].id));
    const run = steps.findIndex((step) => /run-nextest\.mjs/.test(step.run ?? ''));
    assert.ok(wait > steps.indexOf(fetches[0]) && run > wait, consumer);
  }
  // every background step of these jobs is waited for
  for (const name of ['core-build-linux', 'core-tests-linux', 'core-pg', 'core-entry'])
    for (const [index, step] of stepsOf(gate.jobs[name]).entries())
      if (step.background)
        assert.ok(
          stepsOf(gate.jobs[name]).some((other, at) => at > index && [other.wait ?? []].flat().includes(step.id)),
          `${name}: nothing waits for ${step.id ?? step.name}`
        );
  const nextestWait = stepsOf(build).findIndex((step) => step.wait === 'nextest');
  const archiving = stepsOf(build).findIndex((step) => step.run === archiveCmd);
  assert.ok(nextestWait >= 0 && nextestWait < archiving);
  // the dev daemon builds beside the archive, so no consumer of either waits for both builds of the slowest system; the
  // partitions take no daemon, only the entry scenarios do
  // a job per system: each consumer waits for the daemon of its own system, never for the other's build
  for (const os of ['linux', 'windows']) {
    assert.deepEqual(needsOf(gate.jobs[`mixdogd-${os}`]), ['changes']);
    assert.equal(gate.jobs[`mixdogd-${os}`].if, `needs.changes.outputs.mixdogd_${os} == 'true'`);
    assert.equal(
      gate.jobs[`mixdogd-${os}`].strategy.matrix,
      `\${{ fromJSON(needs.changes.outputs.mixdogd_matrix_${os}) }}`
    );
  }
  // fork pull requests never route to the project's own machines
  const coreStep = stepsOf(gate.jobs.changes).find((step) => step.id === 'core');
  assert.equal(coreStep.env.PR_HEAD_REPO, '${{ github.event.pull_request.head.repo.full_name }}');
  assert.match(
    coreStep.run,
    /\[\[ \( "\$GITHUB_EVENT_NAME" != pull_request \|\| "\$PR_HEAD_REPO" == "\$GITHUB_REPOSITORY" \) && -n "\$RUNNER_STATUS_TOKEN"/
  );
  assert.deepEqual(needsOf(gate.jobs['core-entry']), ['changes', 'core-build-linux', 'mixdogd-linux']);
  assert.deepEqual(needsOf(gate.jobs['runtime-slow']), ['changes', 'mixdogd-linux']);
  assert.deepEqual(
    needsOf(gate.jobs['desktop-slow']),
    ['changes'],
    'no *.slow.test file under apps/desktop reads the daemon'
  );
  for (const [name, job] of Object.entries(gate.jobs))
    assert.ok(!needsOf(job).includes('mixdogd'), `${name} waits for a daemon matrix`);
  assert.doesNotMatch(JSON.stringify(tests), /mixdogd-dev|MIXDOGD_BIN/);
  assert.doesNotMatch(runOf(build), /dev-controls/);
  for (const name of ['runtime-slow', 'desktop-slow', 'desktop-computer'])
    assert.ok(
      !needsOf(gate.jobs[name]).some((need) => need.startsWith('core-build')),
      `${name} waits for the archive builds it does not read`
    );
  assert.doesNotMatch(runOf(tests), /cargo (build|test|nextest archive)/, 'a test leg compiles nothing');
  assert.match(
    runOf(tests),
    /--binaries-metadata core-extract\/target\/nextest\/binaries-metadata\.json [^\n]*\\\n\s+--target-dir-remap core-extract\/target/
  );
  assert.match(runOf(tests), /--partition "slice:\$\{PART\}\/\$\{OF\}"/);
  assert.match(runOf(tests), /--profile ci/);
  // macOS and Windows: one job builds, lists and tests in place, without packing or transferring an archive; every nextest
  // command after the build is given that build and compiles nothing
  const builders = Object.keys(gate.jobs).filter((name) =>
    /cargo nextest (?:archive|list)[^\n]*--tests\b/.test(runOf(gate.jobs[name]))
  );
  assert.deepEqual(builders.sort(), ['core-build-linux', 'core-tests-macos', 'core-tests-windows']);
  for (const [os, jobName, outputName, expectedNextestSteps, description] of [
    [
      'macos',
      'core-tests-macos',
      'macos_build',
      5,
      'the build, the listing, the PostgreSQL profiles started beside the tests, the tests and the hand-off',
    ],
    ['windows', 'core-tests-windows', 'windows_build', 4, 'the build, the listing, the tests and the hand-off'],
  ]) {
    const job = gate.jobs[jobName];
    assert.deepEqual(needsOf(job), ['changes'], os);
    assert.match(job.if, new RegExp(`core_${os} == 'true'`), os);
    assert.equal(job['runs-on'], `\${{ needs.changes.outputs.${outputName} }}`, os);
    const nextest = stepsOf(job).filter((step) => /cargo nextest|run-nextest\.mjs/.test(step.run ?? ''));
    const builds = nextest.filter((step) => !/--binaries-metadata /.test(step.run));
    assert.deepEqual(
      builds.map((step) => step.name),
      ['Build the test binaries once'],
      os
    );
    assert.match(
      builds[0].run,
      /cargo nextest list --manifest-path Cargo\.toml --locked --timings --tests \$ARCHIVE_ARGS "\$\{features\[@\]\}" --list-type binaries-only --message-format json > "\$target_dir\/nextest\/binaries-metadata\.json"/,
      os
    );
    assert.doesNotMatch(
      builds[0].run,
      /--lib\b|--bins\b/,
      `${os}: --tests alone must be used so test = false targets stay excluded`
    );
    assert.ok(nextest.indexOf(builds[0]) === 0 && nextest.length === expectedNextestSteps, `${os}: ${description}`);
    assert.doesNotMatch(JSON.stringify(job), /core-tests\.tar\.zst|download-artifact/, os);
  }
  // the test programs of earlier builds go from every kept folder, by the listing of the build that just ended and only after a build
  // of every crate: the script refuses a selection's listing. On Linux the archive holds it, and the listing takes the archive's time
  const sweep = (name) => stepsOf(gate.jobs[name]).find((step) => /sweep-kept-tests\.mjs/.test(step.run ?? ''));
  for (const name of builders)
    assert.equal(
      sweep(name).if,
      name === 'core-build-linux'
        ? "runner.environment == 'self-hosted' && needs.changes.outputs.core_scope == 'all'"
        : "runner.environment == 'self-hosted' && needs.changes.outputs.full == 'true'",
      name
    );
  for (const name of ['core-tests-macos', 'core-tests-windows'])
    assert.equal(
      sweep(name).run,
      'node scripts/ci/sweep-kept-tests.mjs --manifest-path native/core/Cargo.toml "${CARGO_TARGET_DIR:-native/core/target}/nextest/binaries-metadata.json"',
      name
    );
  assert.match(
    sweep('core-build-linux').run,
    /-f core-tests\.tar\.zst target\/nextest\/binaries-metadata\.json > ("\$RUNNER_TEMP\/[\w.-]+") \|\| true\n(?:#.*\n)?touch -r core-tests\.tar\.zst \1\nnode scripts\/ci\/sweep-kept-tests\.mjs --manifest-path native\/core\/Cargo\.toml \1\n/
  );
});

// git tells the server what its refs name and the checkout leaves none: without this one every fetch brings the whole tree.
test('every checkout the PC keeps names its commit before the checkout fetches', () => {
  const naming = (step) => /git update-ref/.test(step.run ?? '');
  const mixdogdBuild = parse(read('.github/workflows/mixdogd-build.yml'));
  const [first, ...others] = [
    ...['core-build-linux', 'mixdogd-linux', 'mixdogd-windows', 'core-tests-windows', 'core-lint'].map(
      (name) => gate.jobs[name]
    ),
    ...['build', 'build-unix-extra', 'build-windows'].map((name) => mixdogdBuild.jobs[name]),
  ].map((job) => {
    const at = stepsOf(job).findIndex(naming);
    assert.ok(at >= 0 && at < stepsOf(job).findIndex((step) => step.uses?.startsWith('actions/checkout@')));
    return stepsOf(job)[at];
  });
  assert.equal(first.if, "runner.environment == 'self-hosted' && runner.os != 'macOS'");
  assert.equal(first.shell, 'bash');
  for (const step of others) assert.deepEqual(step, first);
  const dir = mkdtempSync(join(tmpdir(), 'gate-kept-ref-'));
  const identity = ['-c', 'user.name=t', '-c', 'user.email=t@example.invalid'];
  const git = (...args) => execFileSync('git', [...identity, ...args], { cwd: dir, encoding: 'utf8' });
  const name = () => execFileSync(bashPath(), ['-e', '-c', first.run], { cwd: dir });
  try {
    name(); // no checkout yet
    git('init', '-q');
    name(); // nothing checked out yet
    git('commit', '-q', '--allow-empty', '-m', 'kept');
    git('checkout', '-q', '--detach');
    name();
    assert.equal(git('rev-parse', 'refs/kept/checkout'), git('rev-parse', 'HEAD'));
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('a kept Linux archive belongs to just the gate and build attempt that uploaded it', () => {
  const build = stepsOf(gate.jobs['core-build-linux']);
  const keep = build[build.findIndex((step) => step.with?.archive === false) + 1];
  const lookup = stepsOf(gate.jobs['core-tests-linux']).find((step) => step.id === 'built-here');
  assert.equal(keep.if, "runner.environment == 'self-hosted'");
  assert.equal(lookup.if, keep.if);
  const dir = mkdtempSync(join(tmpdir(), 'gate-kept-'));
  try {
    const check = execFileSync(bashPath(), ['-eu'], {
      cwd: dir,
      encoding: 'utf8',
      input: `
        RUNNER_TEMP=.
        GITHUB_OUTPUT=answer
        GITHUB_RUN_ID=1
        GITHUB_RUN_ATTEMPT=1
        GATE_KEY=release-abc
        keep() {
          echo archive > core-tests-release-abc-linux.tar.zst
          ${keep.run}
        }
        lookup() {
          : > answer
          ${lookup.run}
          if [[ -s answer ]]; then cat answer; else echo miss; fi
        }
        keep
        lookup
        GATE_KEY=native-abc lookup
        lookup
        keep
        GITHUB_RUN_ID=2 lookup
        keep
        GITHUB_RUN_ATTEMPT=2 lookup
      `,
    });
    assert.deepEqual(check.trim().split(/\r?\n/), ['found=true', 'miss', 'found=true', 'miss', 'miss']);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('release-gate.yml: a partial selection built on the own Linux machine is listed and tested in its build job', () => {
  const inPlace = "needs.changes.outputs.core_linux_in_place == 'true'";
  assert.match(gate.jobs.changes.outputs.core_linux_in_place, /core_scope == 'packages'/);
  for (const output of ['build_matrix_linux', 'test_matrix_linux'])
    assert.ok(
      gate.jobs.changes.outputs.core_linux_in_place.includes(
        `contains(steps.core.outputs.${output}, '"runner":"mixdog-pc-linux"')`
      ),
      output
    );
  // the separate legs run exactly when the build job does not test
  for (const job of ['core-tests-linux', 'core-list-linux', 'core-pg'])
    assert.match(gate.jobs[job].if, /&& needs\.changes\.outputs\.core_linux_in_place != 'true'$/, job);
  const build = stepsOf(gate.jobs['core-build-linux']);
  const upload = build.find((step) => step.with?.archive === false);
  assert.equal(
    upload.if,
    "needs.changes.outputs.core_linux_in_place != 'true' || needs.changes.outputs.core_entry == 'true'"
  );
  const keep = build.indexOf(upload) + 1;
  const tests = build.find((step) => step.id === 'ci');
  const list = build.find((step) => step.id === 'ignored-audit');
  // the PostgreSQL profiles one after the other after the tests, never beside them on the shared PC, from the unpacked tree
  const profiles = ['services_pg', 'pg'].map((id) => build.find((step) => step.id === id));
  assert.ok(build.indexOf(list) > keep && build.indexOf(tests) > build.indexOf(list));
  assert.ok(
    build.indexOf(profiles[0]) > build.indexOf(tests) && build.indexOf(profiles[1]) > build.indexOf(profiles[0])
  );
  assert.equal(tests.if, inPlace);
  assert.equal(list.if, inPlace);
  // the upload runs beside the tests, from its own name of the archive (GitHub refuses an `if` on a wait step)
  assert.equal(upload.background, true);
  assert.match(
    build[keep].run,
    /ln -f "\$RUNNER_TEMP\/core-tests-\$\{GATE_KEY\}-linux\.tar\.zst" core-tests\.tar\.zst/
  );
  const uploaded = build.find((step) => step.wait === 'archive');
  assert.ok(build.indexOf(uploaded) > build.indexOf(profiles[1]));
  assert.equal(uploaded.if, undefined);
  // the same commands as the separate legs
  assert.equal(tests.run, stepsOf(gate.jobs['core-tests-linux']).find((s) => /^Run partition/.test(s.name ?? '')).run);
  assert.equal(list.run, stepsOf(gate.jobs['core-list-linux']).find((s) => s.id === 'ignored-audit').run);
  for (const [index, profile] of ['services-pg', 'pg'].entries()) {
    assert.match(profiles[index].if, /^\$\{\{ !cancelled\(\) && steps\.pg_runtime\.outcome == 'success'/);
    assert.match(profiles[index].run, /--target-dir-remap core-extract\/target/);
    assert.match(profiles[index].run, new RegExp(`--profile ${profile} \\\\\n\\s+-- --run-ignored only \\\\`));
    assert.equal(profiles[index].env.MIXDOG_SLOT, profile);
    assert.equal(profiles[index].env.TMPDIR, '${{ runner.temp }}/pgt', profile);
  }
  // whatever ends them, the clusters under that folder are stopped, only those proved live there, and the folder removed
  const stop = build.find((step) => step.name === 'Stop the clusters the PostgreSQL profiles left');
  assert.ok(build.indexOf(stop) > build.indexOf(profiles[1]));
  assert.equal(stop.if, "always() && steps.pg_runtime.outcome == 'success'");
  assert.match(stop.run, /find "\$dir" -name postmaster\.pid/);
  assert.match(stop.run, /readlink "\/proc\/\$1\/cwd"/);
  assert.match(stop.run, /rm -rf "\$dir"$/m);
  assert.doesNotMatch(stop.run, /pkill|killall/);
  assert.ok(
    build.some(
      (step) => step.uses === './.github/actions/upload-evidence' && step.with.name === 'linux-core-tests-1of1'
    )
  );
  assert.ok(build.some((step) => /^rust-lists-/.test(step.with?.name ?? '')));
  assert.equal(gate.jobs['core-build-linux'].env.MIXDOG_LEG, 'linux/core-tests/1of1');
});

test('release-gate.yml: only a push to main writes the Rust dependency cache', () => {
  // the build's timing reports go to their artifact, not into the saved build folder
  const build = stepsOf(gate.jobs['core-build-linux']);
  const removed = build.findIndex((step) => step.run === 'rm -rf native/core/target/cargo-timings');
  const uploaded = build.findIndex((step) => /core-timings/.test(step.with?.name ?? ''));
  assert.ok(uploaded >= 0, 'the timing reports are uploaded');
  assert.ok(removed > uploaded);
  assert.ok(removed < build.findIndex((step) => step.uses?.startsWith('actions/cache/save@')));
  for (const name of [
    'core-build-linux',
    'core-tests-macos',
    'core-tests-windows',
    'mixdogd-linux',
    'mixdogd-windows',
    'core-lint',
    'core-real',
  ]) {
    // core-lint's checked workspace crates are an entry of their own (`units`), not a dependency cache
    const save = stepsOf(gate.jobs[name]).filter(
      (step) => step.uses?.startsWith('actions/cache/save@') && !/steps\.(?:(?:dev-)?store|units)\./.test(step.with.key)
    );
    assert.equal(save.length, 1, `${name} saves the cache once`);
    assert.match(save[0].if, /refs\/heads\/main/);
    assert.equal(
      stepsOf(gate.jobs[name]).filter((step) => step.uses?.startsWith('actions/cache@')).length,
      0,
      `${name} uses restore and save, not a cache that saves on every miss`
    );
  }

  // mixdogd-linux and mixdogd-windows each save their pruned third-party cache on hosted main runs under their own
  // mixdogd-deps-<os>-* key family, restore that family first and fall back to core-deps-<os>-*
  for (const os of ['linux', 'windows']) {
    const jobName = `mixdogd-${os}`;
    const mixdogdSteps = stepsOf(gate.jobs[jobName]);
    const mixdogdDepsRestore = mixdogdSteps.find((step) => step.id === 'deps');
    const mixdogdPrune = mixdogdSteps.findIndex((step) => /prune-core-target\.mjs/.test(step.run ?? ''));
    const mixdogdDepsSave = mixdogdSteps.findIndex(
      (step) =>
        step.uses?.startsWith('actions/cache/save@') && step.with.key === '${{ steps.deps.outputs.cache-primary-key }}'
    );
    const mixdogdUpload = mixdogdSteps.findIndex((step) => step.name === 'Upload mixdogd');
    assert.match(mixdogdDepsRestore.if, /runner\.environment == 'github-hosted'/);
    const savedFamily = mixdogdDepsRestore.with.key.split('${{')[0];
    assert.equal(savedFamily, `mixdogd-deps-${os}-`);
    const restoreKeys = mixdogdDepsRestore.with['restore-keys']
      .split(/\r?\n/)
      .map((line) => line.trim())
      .filter(Boolean);
    assert.ok(restoreKeys[0].startsWith(`mixdogd-deps-${os}-`), `${jobName} restores its own family first`);
    assert.ok(
      restoreKeys.slice(1).some((line) => line.startsWith(`core-deps-${os}-`)),
      `${jobName} falls back to core-deps-${os}-*`
    );
    // No other job can take the entry as an exact hit (a partial one that would stop it building and saving the rest).
    // The archive builds alone (one list of steps, each its own system's entry) read it by prefix, after their own family:
    // a system whose archive no push builds has no other entry.
    const inFamily = (candidate) => {
      const prefix = candidate.replace('${{ matrix.os }}', os).split('${{')[0];
      return prefix.length === 0 || savedFamily.startsWith(prefix) || prefix.startsWith(savedFamily);
    };
    for (const [otherName, otherJob] of Object.entries(gate.jobs)) {
      if (otherName === jobName) continue;
      for (const step of stepsOf(otherJob)) {
        if (!step.uses?.startsWith('actions/cache/restore@')) continue;
        const fallbacks = (step.with['restore-keys'] ?? '')
          .split(/\r?\n/)
          .map((line) => line.trim())
          .filter(Boolean);
        // core-real reads the entry and saves none for its dev mixdogd (the test of the cache budget below).
        assert.ok(
          otherName === 'core-real' || !inFamily(step.with.key),
          `${otherName} (${step.name ?? step.id}) could take ${jobName} cache as its own`
        );
        const reads = fallbacks.filter(inFamily);
        if ((otherName.startsWith('core-build-') || otherName === 'core-tests-windows') && step.id === 'deps') {
          assert.deepEqual(reads, [fallbacks.at(-1)], `${otherName} reads ${jobName} cache last, after its own family`);
          assert.ok(fallbacks.length > 1 && fallbacks[0].startsWith('core-deps-'));
        } else if (otherName !== 'core-real') {
          assert.deepEqual(reads, [], `${otherName} (${step.name ?? step.id}) could restore ${jobName} cache`);
        }
      }
    }
    assert.ok(mixdogdUpload >= 0 && mixdogdPrune > mixdogdUpload && mixdogdDepsSave > mixdogdPrune);
    assert.equal(mixdogdSteps[mixdogdPrune].if, mixdogdSteps[mixdogdDepsSave].if);
    assert.match(mixdogdSteps[mixdogdDepsSave].if, /runner\.environment == 'github-hosted'/);
    assert.match(mixdogdSteps[mixdogdDepsSave].if, /steps\.store\.outputs\.cache-hit != 'true'/);
    assert.match(mixdogdSteps[mixdogdDepsSave].if, /steps\.deps\.outputs\.cache-hit != 'true'/);
  }
});

test('a pull request finds the Windows dev mixdogd and its dependencies in entries a run of main saved', () => {
  const daemon = stepsOf(gate.jobs['mixdogd-windows']);
  const named = (steps, name) => steps.find((step) => step.name === name);

  // An entry the PC saves is gzip, which a hosted runner cannot read: the boot job, hosted, saves the PC's programs instead.
  const boot = gate.jobs['desktop-computer-boot'];
  const store = daemon.find((step) => step.id === 'store');
  assert.deepEqual(gate.jobs['mixdogd-windows'].outputs, {
    store_flavor: '${{ steps.store-compression.outputs.flavor }}',
    storable: "${{ steps.store.outputs.cache-hit == 'true' || steps.dev-inputs.outputs.cacheable == 'true' }}",
  });
  const keep = named(boot.steps, 'Keep the programs where a hosted runner can read them');
  assert.ok(keep.uses.startsWith('actions/cache/save@'));
  assert.equal(keep.with.path, store.with.path);
  assert.equal(
    keep.with.key,
    store.with.key
      .replace('${{ matrix.os }}', 'windows')
      .replace('${{ runner.arch }}', 'X64')
      .replace('${{ steps.store-compression.outputs.flavor }}', 'zstd')
  );
  assert.equal(
    keep.if,
    "needs.mixdogd-windows.outputs.store_flavor == 'gzip' && needs.mixdogd-windows.outputs.storable == 'true' && github.ref == 'refs/heads/main' && !inputs.read_only_program_cache"
  );
  assert.ok(
    boot.steps.indexOf(keep) > boot.steps.findIndex((step) => step.uses === './.github/actions/upload-evidence')
  );

  const cache = parse(read('.github/workflows/windows-deps-cache.yml'));
  const job = cache.jobs.dependencies;
  assert.equal(job.if, "github.ref == 'refs/heads/main'");
  assert.equal(job['runs-on'], 'windows-2022');
  const deps = daemon.find((step) => step.id === 'deps');
  const own = job.steps.find((step) => step.id === 'deps');
  assert.equal(own.with.key, deps.with.key);
  assert.equal(own.with.path, deps.with.path);
  const save = named(job.steps, 'Save the compiled dependencies');
  assert.equal(save.with.path, deps.with.path);
  assert.equal(save.with.key, '${{ steps.deps.outputs.cache-primary-key }}');
  for (const name of [
    'Put the Rust homes on drive D (Windows)',
    'Resolve the version-neutral Cargo cache key',
    'Keep only the third-party dependencies in the cache',
  ])
    assert.equal(named(job.steps, name).run, named(daemon, name).run, name);
  const build = (text) => /cargo build .*--features/.exec(text)[0];
  const compile = named(job.steps, "Build the dev mixdogd's dependencies").run;
  assert.equal(
    build(compile),
    build(
      named(daemon, 'Build the mixdogd the desktop replays drive, and the programs the npm package check starts').run
    )
  );
  assert.match(compile, /--features dev-controls$/);
});

test("a hosted core-build finds its Linux dependencies in an entry a run of main renews, built with the archive's packages and features", () => {
  const cache = parse(read('.github/workflows/linux-deps-cache.yml'));
  const job = cache.jobs.dependencies;
  const gateBuild = stepsOf(gate.jobs['core-build-linux']);
  const named = (steps, name) => steps.find((step) => step.name === name);
  assert.equal(job.if, "github.ref == 'refs/heads/main'");
  assert.equal(job['runs-on'], 'ubuntu-22.04');
  const deps = gateBuild.find((step) => step.id === 'deps');
  const own = job.steps.find((step) => step.id === 'deps');
  assert.equal(own.with.key, deps.with.key.replace('${{ matrix.os }}', 'linux'));
  assert.equal(own.with.path, deps.with.path);
  const save = named(job.steps, 'Save the compiled dependencies');
  assert.equal(save.with.path, deps.with.path);
  assert.equal(save.with.key, '${{ steps.deps.outputs.cache-primary-key }}');
  for (const name of [
    'Resolve the version-neutral Cargo cache key',
    'Keep only the third-party dependencies in the cache',
  ])
    assert.equal(named(job.steps, name).run, named(gateBuild, name).run, name);
  const compile = named(job.steps, "Build the test binaries' dependencies").run;
  assert.match(compile, /core-select\.mjs --all /);
  assert.match(compile, /cargo test --no-run .*--locked --tests \$packages --features "\$features"/);
  assert.match(
    named(gateBuild, 'Build the test binaries once (nextest archive)').run,
    /cargo nextest archive .*--locked .*--tests \$ARCHIVE_ARGS "\$\{features\[@\]\}"/
  );
  const { workflows } = parse(read('.github/workflows/cache-prune.yml')).on.workflow_run;
  for (const file of ['linux-deps-cache.yml', 'windows-deps-cache.yml'])
    assert.ok(
      workflows.includes(parse(read(`.github/workflows/${file}`)).name),
      `${file}: its older entries are pruned`
    );
});

test('the Windows entries fit the 10 GB of caches: no entry is kept that another holds or that saves a job off the critical path a minute or two', () => {
  const caches = (name) => stepsOf(gate.jobs[name]).filter((step) => step.uses?.startsWith('actions/cache'));
  assert.deepEqual([caches('spawn'), caches('graph')], [[], []]);

  // The dev mixdogd of core-real reads the entry mixdogd-linux saves (same paths, or the cache version differs) and saves none.
  const shared = caches('core-real').find((step) => step.name === 'Restore the dependencies the dev mixdogd shares');
  const source = caches('mixdogd-linux').find((step) => step.id === 'deps');
  assert.equal(shared.with.path, source.with.path);
  assert.equal(shared.with.key.replace('${{ matrix.os }}', 'linux'), source.with.key);
  assert.match(shared.if, /env\.SHIPPING != 'true'/);
  for (const step of caches('core-real').filter((entry) => /\.cargo\//.test(entry.with.path) && entry !== shared))
    assert.match(step.if, /env\.SHIPPING == 'true'/, step.name);

  // Read twice a week, not daily: the least recently read entry of a full cache goes first, and a release's must not.
  const [{ cron }] = parse(read('.github/workflows/windows-deps-cache.yml')).on.schedule;
  assert.match(cron, /^\d+ \d+ \* \* 1,4$/);
});

test('release-gate.yml: a manual full gate of a commit that passed one selects nothing, and any other runs in full', async () => {
  const steps = stepsOf(gate.jobs.changes);
  const passed = steps.find((step) => step.id === 'passed');
  assert.equal(passed.if, "github.event_name == 'workflow_dispatch' && inputs.full_gate");
  assert.deepEqual([passed.env.BASE, passed.env.HEAD], ['${{ github.sha }}', '${{ github.sha }}']);
  assert.match(passed.run, /^node scripts\/ci\/gate-proof\.mjs \|\| echo "proven=false"/);
  const paths = steps.find((step) => step.id === 'paths');
  assert.equal(paths.env.PASSED, '${{ steps.passed.outputs.proven }}');
  const manual = { eventName: 'workflow_dispatch', fullGate: 'true' };
  assert.deepEqual(await selected(['package.json'], { ...manual, passed: 'true' }), ['release_commit']);
  for (const answer of ['false', '']) {
    const names = await selected(['package.json'], { ...manual, passed: answer });
    for (const name of ['full', 'desktop', 'runtime', 'spawn', 'graph']) assert.ok(names.includes(name), name);
  }
});

test('release-gate.yml: the step scripts/release-dispatch.mjs tells a full gate by runs in a full gate alone, right after the selection', () => {
  const steps = stepsOf(gate.jobs.changes);
  const told = steps.findIndex((step) => step.name === FULL_STEP);
  assert.equal(steps[told]?.if, "steps.paths.outputs.full == 'true'");
  assert.equal(steps[told - 1].id, 'paths');
});

test('daily-gate.yml: the full gate waits until no other run needs the machines, gives way to a release but to no push, fails when the gate failed, and never goes on unwatched', () => {
  const daily = parse(read('.github/workflows/daily-gate.yml'));
  const { look, start, watch, end } = daily.jobs;
  assert.match(look.if, /github\.repository == 'tribgames\/mixdog' && github\.ref == 'refs\/heads\/main'/);
  // `end` alone cancels, so it runs whenever a gate was started, however `watch` ended.
  assert.equal(start.outputs.run, '${{ steps.start.outputs.run }}');
  assert.deepEqual(needsOf(end), ['start', 'watch']);
  assert.equal(end.if, "${{ always() && needs.start.outputs.run != '' }}");
  const limit = (name) => Math.max(...String(gate.jobs[name]['timeout-minutes']).match(/\d+/g).map(Number));
  const chain = (name) => limit(name) + Math.max(0, ...needsOf(gate.jobs[name]).map(chain));
  assert.ok(watch['timeout-minutes'] > chain('complete'), 'the watch outlasts the gate');
  // The gate is started with GITHUB_TOKEN, whose runs set off no `workflow_run`: this run's end sweeps the caches it saved.
  assert.ok(parse(read('.github/workflows/cache-prune.yml')).on.workflow_run.workflows.includes(daily.name));

  const run = (workflow, over = {}) => ({
    id: 7,
    name: workflow,
    run_number: 1,
    status: 'in_progress',
    event: 'workflow_dispatch',
    path: `.github/workflows/${workflow}.yml`,
    ...over,
  });
  const own = run('release-gate', { id: 42 });
  // `active` answers the reads of the runs in progress in turn (null: GitHub gives no list), `verdicts` those of the started gate;
  // the last one stays.
  const outcome = ({ active, verdicts = [null], watchLost = false }) => {
    const dir = mkdtempSync(join(tmpdir(), 'daily-gate-'));
    const slash = (path) => path.replaceAll('\\', '/');
    try {
      const answers = { active: active.map((workflow_runs) => ({ workflow_runs })), queued: [{ workflow_runs: [] }] };
      answers.verdict = verdicts.map((conclusion) => ({
        status: conclusion ? 'completed' : 'in_progress',
        conclusion,
      }));
      for (const [kind, list] of Object.entries(answers))
        for (const [at, answer] of list.entries())
          writeFileSync(join(dir, `${kind}-${at}.json`), JSON.stringify(answer));
      const output = join(dir, 'output');
      writeFileSync(output, '');
      const runStep = (job, RUN = '') => {
        const script = join(dir, 'step.sh');
        writeFileSync(
          script,
          `sleep() { echo wait >> "$FAKE/calls"; }
answer() {
  local at; at=$(cat "$FAKE/$1.at" 2>/dev/null || echo 0)
  [ -e "$FAKE/$1-$at.json" ] || at=$((at - 1))
  echo $((at + 1)) > "$FAKE/$1.at"
  if [ "$(cat "$FAKE/$1-$at.json")" = '{"workflow_runs":null}' ]; then return 1; fi
  jq -r "$2" "$FAKE/$1-$at.json" | tr -d '\\r'
}
gh() {
  case "$*" in
    "run cancel "*) echo "cancel $3" >> "$FAKE/calls" ;;
    *--method*release-gate.yml/dispatches*ref=main*full_gate*=true*) echo start >> "$FAKE/calls"; echo run=42 ;;
    *status=queued*) answer queued "$4" ;;
    *status=in_progress*) answer active "$4" ;;
    *actions/runs/42*) answer verdict "$4" ;;
    *) return 9 ;;
  esac
}
${job.steps[0].run}`
        );
        return spawnSync(bashPath(), ['-e', '-o', 'pipefail', slash(script)], {
          encoding: 'utf8',
          env: {
            ...process.env,
            FAKE: slash(dir),
            BUSY: daily.env.BUSY,
            RUN,
            GITHUB_OUTPUT: slash(output),
            GITHUB_REPOSITORY: 'o/r',
            GITHUB_SERVER_URL: 'https://github.com',
            GITHUB_STEP_SUMMARY: slash(join(dir, 'summary')),
          },
        }).status;
      };
      let status = runStep(start);
      const id = /^run=(\d+)$/m.exec(readFileSync(output, 'utf8'))?.[1];
      if (id) {
        if (!watchLost) status = runStep(watch, id);
        assert.equal(runStep(end, id), 0);
      }
      const calls = existsSync(join(dir, 'calls')) ? readFileSync(join(dir, 'calls'), 'utf8').trim().split('\n') : [];
      return { status, calls, verdict: /^verdict=(\w+)$/m.exec(readFileSync(output, 'utf8'))?.[1] };
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  };
  // It waits for whatever has the machines, a list GitHub does not give included, and then starts.
  for (const taken of [run('deploy'), run('release-gate', { event: 'push' }), run('release-gate')])
    assert.deepEqual(
      outcome({ active: [[taken], [taken], []], verdicts: ['success'] }),
      { status: 0, calls: ['wait', 'wait', 'start'], verdict: 'success' },
      `${taken.name} ${taken.event}`
    );
  assert.deepEqual(outcome({ active: [null, []], verdicts: ['success'] }).calls, ['wait', 'start']);
  // Its own gate, a push's, a pull request's and the runs that take no part in a release do not stop it.
  const others = [
    own,
    run('release-gate', { event: 'push' }),
    run('release-gate', { event: 'pull_request' }),
    run('cache-prune'),
  ];
  assert.deepEqual(outcome({ active: [[others[2]], others], verdicts: [null, null, 'success'] }), {
    status: 0,
    calls: ['start', 'wait', 'wait'],
    verdict: 'success',
  });
  for (const taken of [run('deploy'), run('release-gate')])
    assert.deepEqual(outcome({ active: [[], [own], [own, taken]] }), {
      status: 0,
      calls: ['start', 'wait', 'cancel 42'],
      verdict: undefined,
    });
  assert.deepEqual(outcome({ active: [[], [own]], verdicts: [null, 'failure'] }), {
    status: 1,
    calls: ['start', 'wait'],
    verdict: undefined,
  });
  assert.deepEqual(outcome({ active: [[]], watchLost: true }).calls, ['start', 'cancel 42']);
});

test('daily-gate.yml: a commit proven in full starts nothing, and a day without a passed gate opens an issue that the next passed one closes', () => {
  const { look, start, tell } = parse(read('.github/workflows/daily-gate.yml')).jobs;
  assert.equal(stepsOf(look).at(-1).run, 'node scripts/ci/last-green.mjs --full');
  assert.equal(start.if, '${{ needs.look.outputs.base != github.sha }}');
  assert.deepEqual(needsOf(tell), ['look', 'start', 'watch']);
  assert.equal(tell.if, "${{ always() && needs.look.result != 'skipped' }}");
  const { env, run } = stepsOf(tell)[0];
  assert.equal(env.PROVEN, "${{ needs.look.outputs.base == github.sha || needs.watch.outputs.verdict == 'success' }}");
  assert.equal(
    env.FAILED,
    "${{ needs.look.result != 'success' || (needs.look.outputs.base != github.sha && (needs.start.result != 'success' || needs.watch.result != 'success')) }}"
  );
  const told = ({ proven = 'false', failed = 'false', issues = [] }) => {
    const dir = mkdtempSync(join(tmpdir(), 'daily-tell-'));
    const slash = (path) => path.replaceAll('\\', '/');
    try {
      writeFileSync(join(dir, 'issues.json'), JSON.stringify(issues));
      writeFileSync(
        join(dir, 'tell.sh'),
        `gh() {
  case "$1 $2 $*" in
    "api "*"/issues?"*) cat "$RUNNER_TEMP/issues.json" ;;
    "api "*"/jobs?"*) echo "- core-tests (windows)" ;;
    "issue "*) echo "$2 \${3#--title}" >> "$RUNNER_TEMP/calls" ;;
    *) return 9 ;;
  esac
}
jq() { command jq "$@" | tr -d '\\r'; }
${run}`
      );
      const result = spawnSync(bashPath(), ['-e', '-o', 'pipefail', slash(join(dir, 'tell.sh'))], {
        encoding: 'utf8',
        env: {
          ...process.env,
          RUNNER_TEMP: slash(dir),
          GH_REPO: 'o/r',
          GITHUB_SERVER_URL: 'https://github.com',
          GITHUB_RUN_ID: '1',
          TITLE: env.TITLE,
          PROVEN: proven,
          FAILED: failed,
          RUN: '42',
        },
      });
      assert.equal(result.status, 0, result.stderr);
      const text = (name) => (existsSync(join(dir, name)) ? readFileSync(join(dir, name), 'utf8').trim() : '');
      return { calls: text('calls').split(/\s*\n/), report: text('report.md') };
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  };
  const issue = (state) => [{ number: 5, title: env.TITLE, state }];
  const first = told({ failed: 'true' });
  assert.deepEqual(first.calls, ['create']);
  assert.match(first.report, /actions\/runs\/42\n\n- core-tests \(windows\)/);
  assert.deepEqual(told({ failed: 'true', issues: issue('open') }).calls, ['edit 5']);
  assert.deepEqual(told({ failed: 'true', issues: issue('closed') }).calls, ['edit 5', 'reopen 5']);
  assert.deepEqual(told({ proven: 'true', issues: issue('open') }).calls, ['close 5']);
  assert.deepEqual(told({ proven: 'true', issues: issue('closed') }).calls, ['']);
  assert.deepEqual(told({ issues: issue('open') }).calls, [''], 'a gate that gave way says nothing');
});

test('release-gate.yml: the desktop replays and fast shards build no Rust and depend on no producer', () => {
  // the pretest of the lanes builds the main native module through the cache steps; no step of these jobs runs cargo itself
  for (const name of ['desktop-slow', 'desktop-tests'])
    assert.ok(!stepsOf(gate.jobs[name]).some((step) => /\bcargo\s/.test(step.run ?? '')), name);
  assert.doesNotMatch(JSON.stringify(gate.jobs['desktop-slow']), /MIXDOGD_BIN|mixdogd/);
  assert.deepEqual(gate.jobs['desktop-slow'].needs, 'changes');
  assert.deepEqual(gate.jobs['desktop-slow'].strategy.matrix, { shard: [1, 2, 3, 4, 5, 6] });
  assert.deepEqual(gate.jobs['desktop-tests'].needs, 'changes');
  assert.doesNotMatch(JSON.stringify(gate.jobs['desktop-tests']), /MIXDOGD_BIN|computer|windows|mixdogd/);

  // Both sharded desktop lanes assign files by measured weights, skip unused Electron installs, and run event-loop-lag once.
  const fastSteps = stepsOf(gate.jobs['desktop-tests']);
  const slowSteps = stepsOf(gate.jobs['desktop-slow']);
  assert.match(
    runOf(gate.jobs['desktop-tests']),
    /--shard-weights \.\.\/\.\.\/scripts\/ci\/desktop-shard-weights\.json --test-shard=\$\{\{ matrix\.shard \}\}\/4/
  );
  assert.match(
    runOf(gate.jobs['desktop-slow']),
    /--shard-weights \.\.\/\.\.\/scripts\/ci\/desktop-shard-weights\.json --test-shard=\$\{\{ matrix\.shard \}\}\/6/
  );
  assert.doesNotMatch(
    JSON.stringify(gate.jobs['desktop-tests']),
    /electron\/install\.js|electron-key|Restore the Electron download|Save the Electron download/,
    'desktop-tests runs no Electron test and installs no Electron binary'
  );
  // Without the binary, importing `electron` downloads it, and two test processes at once break each other's download.
  const slowLaneEnv = slowSteps.find((step) => /npm run test:slow .*--test-shard/.test(step.run ?? ''))?.env;
  assert.equal(gate.jobs['desktop-tests'].env.ELECTRON_OVERRIDE_DIST_PATH, '/electron-not-installed');
  assert.match(
    slowLaneEnv?.ELECTRON_OVERRIDE_DIST_PATH ?? '',
    /matrix\.shard != 1 && '\/electron-not-installed' \|\| ''/
  );
  const eventLoopRun = fastSteps.find((step) => step.name === 'Run the main-loop bound by itself');
  const eventLoopCheck = fastSteps.find(
    (step) =>
      step.env?.MIXDOG_RECEIPT?.endsWith('desktop-fast-event-loop.json') && /check-skips\.mjs/.test(step.run ?? '')
  );
  assert.equal(eventLoopRun?.if, 'matrix.shard == 1', 'event-loop-lag runs once on shard 1');
  assert.equal(eventLoopCheck?.if, 'matrix.shard == 1', 'event-loop-lag skip check runs on shard 1');

  const slowElectronKey = slowSteps.find((step) => step.id === 'electron-key');
  const slowElectronRestore = slowSteps.find((step) => step.id === 'electron');
  const slowElectronSave = slowSteps.find((step) => step.name === 'Save the Electron download');
  const slowInstall = slowSteps.find((step) => step.name === 'Install dependencies');
  assert.equal(slowElectronKey?.if, 'matrix.shard == 1');
  assert.equal(slowElectronRestore?.if, 'matrix.shard == 1');
  assert.match(slowElectronSave?.if ?? '', /matrix\.shard == 1/);
  assert.match(
    slowInstall?.run ?? '',
    /if \[ "\$SHARD" = "1" \]; then node apps\/desktop\/node_modules\/electron\/install\.js; fi/
  );
  // Chrome's first start on a runner builds its own font cache; done by the pool's launch before the lane, not in a test's.
  const slowFonts = slowSteps.find(
    (step) => step.name === 'Build the font cache of the Chrome the browser pool launches'
  );
  const slowLane = slowSteps.find((step) => /npm run test:slow/.test(step.run ?? ''));
  assert.ok(slowFonts && slowSteps.indexOf(slowFonts) < slowSteps.indexOf(slowLane));
  assert.equal(slowFonts['working-directory'], 'apps/desktop');
  assert.match(slowFonts.run, /puppeteer\.launch\(\{ channel: 'chrome', headless: true, pipe: true,/);
  assert.match(slowFonts.run, /, timeout: 0 \}\);/);
  assert.doesNotMatch(slowFonts.run, /&\s*$|\bfc-cache\b/);
  assert.doesNotMatch(slowInstall?.run ?? '', /\bfc-cache\b/);
});

test('release-gate.yml: desktop-computer builds the Computer Use helper once, before its suites', () => {
  const { desktop, helper, suite } = computerSteps();
  assert.equal(desktop['runs-on'], 'windows-latest');
  assert.equal(
    helper.run,
    'cargo build --locked --manifest-path native/mixdog-computer/Cargo.toml --bin mixdog-computer --target-dir native/mixdog-computer/target'
  );
  assert.ok(desktop.steps.indexOf(helper) < desktop.steps.indexOf(suite));
  assert.equal(
    suite.env.MIXDOG_COMPUTER_BIN,
    '${{ github.workspace }}/native/mixdog-computer/target/debug/mixdog-computer.exe'
  );
  assert.ok(
    !desktop.steps.some((step) => step !== helper && /\bcargo\s/.test(step.run ?? '')),
    'the helper is built by this step only'
  );
  const restore = desktop.steps.find((step) => step.id === 'computer-cargo');
  assert.ok(
    desktop.steps.indexOf(restore) < desktop.steps.indexOf(helper),
    'the helper starts from the restored target'
  );
  assert.doesNotMatch(JSON.stringify(helper), /MIXDOGD_BIN/);
});

test('release-gate.yml: a desktop-computer suite that fails keeps none of its shard from running', () => {
  const { suite } = computerSteps();
  const suites = suite.run.split('\n').filter((line) => /MIXDOG_SLOT=/.test(line));
  assert.equal(suites.length, 7);
  for (const line of suites) assert.match(line, / \|\| status=1$/);
  assert.match(suite.run, /\n\s*exit "\$status"\s*$/);
  // the visualize suite is left out of one shard's Electron lane and run by the other
  assert.match(suite.run, /SLOT=computer-electron .* --exclude-path src\/main\/visualize\/ /);
  assert.match(suite.run, /SLOT=visualize-electron .* npm run test:electron .* -- src\/main\/visualize\/ /);
});

test("release-gate.yml: desktop-computer-boot takes this run's Windows daemon and the desktop bundle, and the shards wait for neither", () => {
  const { desktop, suite } = computerSteps();
  assert.deepEqual(desktop.needs, ['changes']);
  assert.equal(suite.env.MIXDOGD_BIN, undefined);
  assert.ok(!desktop.steps.some((step) => step.uses?.startsWith('actions/download-artifact@')));
  const boot = gate.jobs['desktop-computer-boot'];
  const bootRun = boot.steps.find((step) => step.name === 'Run the app boot on Windows');
  assert.equal(bootRun.env.MIXDOGD_BIN, '${{ github.workspace }}/mixdogd-store/mixdogd.exe');
  assert.equal(
    bootRun.run,
    'npm run test:electron --prefix apps/desktop --ignore-scripts -- src/main/app-start.electron.test.mjs'
  );
  assert.match(suite.run, /--exclude-path src\/main\/app-start\.electron\.test\.mjs/);
  assert.deepEqual(boot.needs, ['changes', 'desktop', 'mixdogd-windows']);
  assert.equal(boot.if, desktop.if);
  assert.ok(!boot.steps.some((step) => /rust-toolchain|\bcargo\s/.test(`${step.uses ?? ''} ${step.run ?? ''}`)));
  const fetched = boot.steps.filter((step) => step.uses?.startsWith('actions/download-artifact@'));
  assert.deepEqual(
    fetched.map((step) => [step.with.name, step.with.path]),
    [
      ['mixdogd-dev-${{ env.GATE_KEY }}-windows', 'mixdogd-store'],
      ['desktop-out-${{ env.GATE_KEY }}', 'apps/desktop/out'],
    ]
  );
  assert.ok(fetched.every((step) => boot.steps.indexOf(step) < boot.steps.indexOf(bootRun)));
});

test('release-gate.yml: desktop-computer skips the Rust toolchain and both builds when its caches hold them', () => {
  const { desktop, helper } = computerSteps();
  const steps = desktop.steps;
  const exe = steps.find((step) => step.id === 'computer-exe');
  assert.equal(exe.with.path, 'native/mixdog-computer/target/debug/mixdog-computer.exe');
  assert.equal(helper.if, "steps.computer-exe.outputs.cache-hit != 'true'");
  assert.equal(steps.find((step) => step.id === 'computer-cargo').if, helper.if);
  const ready = steps.find((step) => step.id === 'main-native-ready');
  assert.match(ready.run, /touch native\/mixdog-main-native\/target\/release\/mixdog_main_native\.dll/);
  const toolchain = steps.find((step) => step.uses?.startsWith('dtolnay/rust-toolchain@'));
  assert.equal(
    toolchain.if,
    "matrix.shard == 2 || steps.computer-exe.outputs.cache-hit != 'true' || steps.main-native-ready.outputs.ready != 'true'"
  );
  assert.match(steps.find((step) => step.id === 'rust-pin').run, /RUSTUP_TOOLCHAIN=\$version" >> "\$GITHUB_ENV"/);
  const save = steps.find((step) => step.with?.key === '${{ steps.computer-exe.outputs.cache-primary-key }}');
  assert.equal(save.with.path, exe.with.path);
  assert.match(save.if, /inputs\.gate != 'release'/);
});

test('release-gate.yml: desktop-computer installs and stages the root packages before its suites', () => {
  const { desktop, suite } = computerSteps();
  const boot = gate.jobs['desktop-computer-boot'];
  for (const [job, run] of [
    [desktop, suite],
    [boot, boot.steps.find((step) => step.name === 'Run the app boot on Windows')],
  ]) {
    const install = job.steps.find((step) => step.name === 'Install dependencies');
    const stage = job.steps.find((step) => step.name?.startsWith('Stage the root packages'));
    assert.match(install.run, /lock-subset\.mjs ci-boot-subset onnxruntime-node pptxgenjs jszip strip-ansi unpdf tsx/);
    // scripts/test.mjs always loads tsx (scripts/test-tsx.mjs): the root-tree invocation fails without it
    assert.match(stage.run, /test -f node_modules\/tsx\/package\.json/);
    assert.match(stage.run, /copyPptxgenjsData/);
    assert.match(stage.run, /cp -R packages\/\. node_modules\/@mixdog\/$/m, 'every package of the repository');
    assert.ok(
      job.steps.indexOf(install) < job.steps.indexOf(stage) && job.steps.indexOf(stage) < job.steps.indexOf(run)
    );
  }
});

test('release-gate.yml: the desktop job runs for desktop or computer changes and uploads its bundle', () => {
  assert.equal(
    gate.jobs.desktop.if,
    "needs.changes.outputs.desktop == 'true' || needs.changes.outputs.desktop_computer == 'true'"
  );
  assert.ok(stepsOf(gate.jobs.desktop).some((step) => step.with?.name === 'desktop-out-${{ env.GATE_KEY }}'));
  assert.match(gate.jobs['mixdogd-windows'].steps.find((step) => step.name === 'Upload mixdogd').with.name, /-windows/);
});

test("release-gate.yml: a job that can run on the project's own Mac relies on no search path of the machine", () => {
  for (const name of ['runtime-macos', 'computer-backend', 'spawn', 'core-tests-macos', 'core-lint', 'core-real']) {
    const steps = stepsOf(gate.jobs[name]);
    const node = steps.findIndex((step) => /(?:^|[\s(])node /m.test(step.run ?? ''));
    const setup = steps.findIndex((step) => /setup-node/.test(step.uses ?? '') && !step.if);
    assert.ok(setup >= 0 && setup < node, `${name} runs node before it is set up`);
    for (const { run = '' } of steps)
      if (run.includes('brew install'))
        assert.ok(
          run.indexOf('/opt/homebrew/bin') >= 0 && run.indexOf('/opt/homebrew/bin') < run.indexOf('brew install')
        );
  }
});

test('release-gate.yml: the CSS regressions of job desktop have a base on a push, a warm Chrome and no Electron download', () => {
  const steps = stepsOf(gate.jobs.desktop);
  const select = steps.find((step) => step.id === 'css-tests');
  assert.equal(select.env.BASE, '${{ github.event.pull_request.base.sha || needs.changes.outputs.green_base }}');
  const named = (name) => steps.findIndex((step) => step.name === name);
  const warm = named('Build the font cache of the Chrome the browser pool launches');
  const run = named('Run selected CSS regressions');
  assert.ok(warm >= 0 && warm < run);
  assert.equal(steps[warm].if, steps[run].if);
  assert.equal(steps[run].env.ELECTRON_OVERRIDE_DIST_PATH, '/electron-not-installed');
});

test('release-gate.yml: the Node lanes install and build nothing a root test does not read', () => {
  for (const name of ['runtime', 'runtime-slow', 'runtime-macos']) {
    const text = JSON.stringify(gate.jobs[name]);
    assert.doesNotMatch(
      text,
      /office-runtime|libreoffice|build:spawn:test|stage-native-tools/i,
      `${name} still carries the deleted setup`
    );
  }
  // Only the Linux default lane is sharded, by the count scripts/ci/node-shards.mjs sizes from the files it discovers.
  assert.match(JSON.stringify(gate.jobs.runtime), /--test-shard=\$\{\{ matrix\.shard \}\}\/\$\{\{ matrix\.of \}\}/);
  assert.match(gate.jobs.runtime.strategy.matrix, /needs\.changes\.outputs\.runtime_matrix/);
  assert.doesNotMatch(JSON.stringify(gate.jobs['runtime-macos']), /test-shard/);
  assert.doesNotMatch(JSON.stringify(gate.jobs['runtime-slow']), /test-shard/);
  // Behaviour check: run scripts/test.mjs --list with the lane flags from runtime-macos and runtime.
  // runtime-macos omits scripts/ci/** fast tests (which have no macOS-specific behaviour); runtime includes them.
  const macLane = stepsOf(gate.jobs['runtime-macos']).find((step) => step.name === 'Run the default test lane').run;
  const macFlags = (macLane.match(/npm test\s+--\s+([^\n]+)/)?.[1] ?? '').trim().split(/\s+/).filter(Boolean);
  const listFiles = (flags = []) =>
    execFileSync(process.execPath, ['scripts/test.mjs', '--list', ...flags], {
      cwd: fileURLToPath(ROOT),
      encoding: 'utf8',
    })
      .split(/\r?\n/)
      .map((line) => line.trim().split(/\s+/)[1])
      .filter(Boolean)
      .map((file) => file.replaceAll('\\', '/'));
  const macListed = listFiles(macFlags);
  const linuxListed = listFiles();
  assert.ok(macListed.length > 0, 'runtime-macos still runs root fast tests');
  assert.deepEqual(
    macListed.filter((file) => file.startsWith('scripts/ci/')),
    [],
    'runtime-macos excludes scripts/ci/** fast tests'
  );
  assert.deepEqual(
    macListed.filter((file) => file.startsWith(`${PROTOCOL_CLIENT_TEST_PATH}/`)),
    [],
    'runtime-macos excludes packages/protocol-client/test/** fast tests (covered on Linux)'
  );
  assert.ok(
    linuxListed.some((file) => file.startsWith('scripts/ci/')),
    'runtime (linux) still runs scripts/ci/** fast tests'
  );
  assert.ok(
    linuxListed.some((file) => file.startsWith(`${PROTOCOL_CLIENT_TEST_PATH}/`)),
    'runtime (linux) fallback still discovers packages/protocol-client/test/** fast tests'
  );
});

test('release-gate.yml: every script a step runs from scripts/ci exists', () => {
  for (const [, path] of gateText.matchAll(/(scripts\/ci\/[\w.-]+\.mjs)/g))
    assert.ok(existsSync(new URL(path, ROOT)), path);
  assert.ok(readdirSync(new URL('scripts/ci/', ROOT)).includes('core-select.test.mjs'));
});

test('release-gate.yml: phone e2e, full React typecheck and archive required features have owners', () => {
  assert.match(JSON.stringify(gate.jobs['relay-rust']), /npm run check:source --prefix apps\/mobile/);
  assert.match(JSON.stringify(gate.jobs['relay-rust']), /npm run test:e2e --prefix apps\/mobile/);
  assert.match(JSON.stringify(gate.jobs.packages), /npm run typecheck --prefix apps\/mobile/);
  assert.match(JSON.stringify(gate.jobs.packages), /npm_ci --prefix apps\/desktop/);
  assert.match(JSON.stringify(gate.jobs.packages), /npm_ci --prefix apps\/mobile/);
  assert.match(JSON.stringify(gate.jobs['core-build-linux']), /core_build_features/);
  assert.match(JSON.stringify(gate.jobs['core-tests-linux']), /--no-tests=fail/);
});

test('release-gate.yml: a pull request restores shared caches and never saves one of its own', () => {
  for (const [name, job] of Object.entries(gate.jobs)) {
    for (const step of stepsOf(job)) {
      // `actions/cache` saves from a post step on every miss, a pull request included.
      assert.ok(!step.uses?.startsWith('actions/cache@'), `${name}: ${step.name ?? step.uses} saves on a pull request`);
      if (step.uses?.startsWith('actions/cache/save@')) {
        assert.match(
          step.if,
          /github\.event_name != 'pull_request'|github\.ref == 'refs\/heads\/main'/,
          `${name}: ${step.name} must not run on a pull request`
        );
      }
      // setup-node's own cache saves the same way: the repository's wrapper restores only on a pull request.
      assert.ok(
        !(step.uses?.startsWith('actions/setup-node@') && step.with?.cache),
        `${name}: use ./.github/actions/setup-node-ci for a cached setup-node`
      );
    }
  }
  const action = parse(read('.github/actions/setup-node-ci/action.yml'));
  assert.equal(
    action.runs.steps.some((step) => step.uses?.startsWith('actions/cache')),
    false,
    'setup-node-ci does not restore or save an npm download cache'
  );
  assert.equal(action.runs.steps[0].with?.cache, undefined, 'setup-node-ci disables setup-node npm cache');
});

test('release-gate.yml: release-profile builds run on a push to main or a manual run, not on a pull request', () => {
  const real = gate.jobs['core-real'];
  assert.match(real.if, /github\.event_name == 'pull_request' && needs\.changes\.outputs\.core_scripts == 'true'/);
  for (const step of stepsOf(real).filter((s) =>
    /Build mixdogd as it ships|Boot mixdogd|stop past its deadline/.test(s.name ?? '')
  )) {
    assert.match(step.if, /github\.event_name != 'pull_request'/, step.name);
  }
  const relay = stepsOf(gate.jobs['relay-rust']);
  const release = relay.find((step) => step.name === 'Build the relay as it ships');
  const debug = relay.find((step) => /test profile \(pull request\)/.test(step.name ?? ''));
  assert.equal(
    release.if,
    "github.event_name != 'pull_request' && env.SHIPPED_BUILD != 'true' && steps.store.outputs.cache-hit != 'true'"
  );
  assert.equal(debug.if, "github.event_name == 'pull_request' && steps.store.outputs.cache-hit != 'true'");
  assert.doesNotMatch(debug.run, /--release/);
  // The pull request reads the entry core-build writes (same key formula, the dev profile's family).
  const restore = relay.find((step) => step.name === 'Restore the compiled test dependencies');
  const buildKey = stepsOf(gate.jobs['core-build-linux'])
    .find((step) => step.id === 'deps')
    .with.key.replace('core-deps-${{ matrix.os }}-', 'core-deps-linux-');
  assert.equal(restore.with.key, buildKey, 'relay-rust and core-build hash the same inputs');
  assert.match(restore.with.key, /^core-deps-linux-/);
});

test('release-gate.yml: core-tests install only the packages the tests read, without scripts, and no relay twin host; the machine-path check runs in checks', () => {
  const tests = stepsOf(gate.jobs['core-tests-linux'])
    .map((step) => step.run ?? '')
    .join('\n');
  assert.match(tests, /node scripts\/ci\/lock-subset\.mjs ci-node-subset pptxgenjs jszip @napi-rs\/canvas/);
  assert.match(tests, /npm ci --prefix ci-node-subset --ignore-scripts /);
  // mixdog-office tests/pptx_script.rs passes by returning early without the package, so the leg proves it is there
  assert.match(tests, /test -f node_modules\/pptxgenjs\/package\.json/);
  assert.match(tests, /test -f node_modules\/@napi-rs\/canvas\/package\.json/);
  assert.doesNotMatch(tests, /apps\/relay/);
  assert.doesNotMatch(
    JSON.stringify(gate.jobs['core-tests-linux']),
    /setup-node-ci/,
    'no npm download cache restore for a two-package install'
  );
  assert.ok(stepsOf(gate.jobs.checks).some((step) => step.run === 'node scripts/check-machine-paths.mjs'));
  assert.ok(existsSync(new URL('scripts/check-machine-paths.mjs', ROOT)));
});

test('release-gate.yml: a split cache restore never falls back to an entry built for another lockfile', () => {
  const restores = (name) => stepsOf(gate.jobs[name]).filter((step) => step.uses?.startsWith('actions/cache/restore@'));
  // Targets of standalone crates: the lockfile hash is in every restore key, the sources may differ.
  for (const [job, lock] of [
    ['computer-backend', 'mixdog-computer'],
    ['patch', 'mixdog-patch'],
  ]) {
    for (const step of restores(job)) {
      assert.match(
        step.with['restore-keys'],
        new RegExp(`hashFiles\\('native/${lock}/Cargo\\.lock'(, 'rust-toolchain\\.toml')?\\)`),
        `${job}: ${step.name}`
      );
      assert.match(
        step.with.key,
        new RegExp(
          `hashFiles\\('native/${lock}/Cargo\\.lock'(, 'rust-toolchain\\.toml')?\\) \\}\\}-\\$\\{\\{ hashFiles\\('native/${lock}/src/\\*\\*'\\) \\}\\}`
        ),
        `${job}: ${step.name}`
      );
    }
  }
  // the relay's release restore falls back to the entries of its own prefix: a segment that no other entry's key starts with
  const prefixed = restores('relay-rust').filter((step) => step.name === 'Restore the compiled release dependencies');
  assert.equal(prefixed.length, 1);
  for (const step of prefixed) {
    const fallback = step.with['restore-keys'].trim();
    assert.ok(
      fallback.endsWith('-') && step.with.key.startsWith(fallback),
      `${step.name} falls back to its own prefix`
    );
  }
  const real = stepsOf(gate.jobs['core-real']).find((step) => step.id === 'deps');
  const realSave = stepsOf(gate.jobs['core-real']).find(
    (step) =>
      step.uses?.startsWith('actions/cache/save@') && step.with.key === '${{ steps.deps.outputs.cache-primary-key }}'
  );
  const relayReleaseStep = restores('relay-rust').find(
    (step) => step.name === 'Restore the compiled release dependencies'
  );
  const relayRelease = relayReleaseStep.with.key;
  assert.equal(
    relayRelease.replace('core-release-linux-', ''),
    real.with.key.replace('core-release-${{ matrix.os }}-', ''),
    'relay-rust reads the entry core-real (linux) writes in the shipping profile'
  );
  for (const step of [relayReleaseStep, real])
    assert.ok(
      step.with['restore-keys'].trim().endsWith('-shipping-${{ steps.rust-pin.outputs.version }}-'),
      `${step.name} falls back to entries of the same compiler only`
    );
  // actions/cache hashes the path list into the cache version: restoring fewer paths than the writer saved never hits
  const cachePaths = (step) =>
    step.with.path
      .split(/\r?\n/)
      .map((line) => line.trim())
      .filter(Boolean);
  assert.deepEqual(
    cachePaths(relayReleaseStep),
    cachePaths(real),
    'relay-rust restores the exact same four paths core-real restores'
  );
  assert.deepEqual(
    cachePaths(relayReleaseStep),
    cachePaths(realSave),
    'relay-rust restores the exact same four paths core-real saves'
  );
  assert.equal(real.if.includes("env.SHIPPED_BUILD != 'true'"), true, 'the release call restores no dependency cache');
});

test('release-gate.yml: release calls take the shipped relay and use version-neutral Cargo cache keys without saving', () => {
  const relayJob = gate.jobs['relay-rust'];
  const relaySteps = stepsOf(relayJob);
  assert.equal(relayJob['timeout-minutes'], "${{ inputs.gate == 'release' && 120 || 45 }}");
  assert.equal(relayJob.permissions?.actions, 'read', 'relay-rust needs actions: read to wait for the shipped relay');
  assert.equal(relayJob.env.SHIPPED_BUILD, "${{ inputs.gate == 'release' || inputs.gate == 'relay-recovery' }}");
  // the relay recovery calls the gate after its own Linux x64 build, as the release does
  const recover = parse(read('.github/workflows/recover-relay.yml')).jobs;
  assert.equal(recover['coverage-gate'].needs, 'mixdogd-linux-x64');
  assert.equal(recover['coverage-gate'].with.gate, 'relay-recovery');
  assert.equal(recover['mixdogd-linux-x64'].with.platforms, 'linux-x64');
  const waitRelay = relaySteps.find((step) => /wait-for-artifact\.sh/.test(step.run ?? ''));
  const downloadRelay = relaySteps.find(
    (step) => step.uses?.startsWith('actions/download-artifact@') && step.with.name === SHIPPED_RELAY
  );
  const chmodRelay = relaySteps.find((step) => step.name === 'Name the shipped relay executable');
  assert.equal(waitRelay, undefined, 'coverage-gate starts after the Linux x64 relay is ready');
  assert.ok(downloadRelay && chmodRelay, 'relay-rust downloads and prepares the shipped relay');
  assert.equal(downloadRelay.if, "env.SHIPPED_BUILD == 'true'");
  assert.equal(downloadRelay.with.path, 'native/core/target/release');
  assert.equal(chmodRelay.if, "env.SHIPPED_BUILD == 'true'");
  assert.match(chmodRelay.run, /chmod \+x native\/core\/target\/release\/mixdog-relay/);
  assert.match(chmodRelay.run, /touch native\/core\/target\/release\/mixdog-relay/);
  assert.ok(relaySteps.indexOf(downloadRelay) < relaySteps.indexOf(chmodRelay));
  for (const name of [
    'Take the relay of these inputs from the store',
    'Restore the compiled release dependencies',
    'Build the relay as it ships',
    'Keep the relay in the store',
    'Place the stored relay',
  ]) {
    const step = relaySteps.find((candidate) => candidate.name === name);
    assert.match(step.if ?? '', /env\.SHIPPED_BUILD != 'true'/, `relay-rust skips "${name}" on a release call`);
  }

  // Caches whose files are rewritten by scripts/set-core-version.mjs must key on scripts/cargo-cache-key.mjs
  // rather than raw hashFiles() over those version-bumped files, and must never save on a release call.
  const versionBumped =
    /hashFiles\([^)]*(?:native\/core\/Cargo\.(?:toml|lock)|native\/mixdog-main-native\/Cargo\.lock)/;
  // The dependency set alone: the workspace manifest and lock, the cargo config, and each member crate's dependency tables.
  const CORE_KEY_ARGS =
    'native/core/Cargo.toml native/core/Cargo.lock native/core/.cargo/config.toml native/core/crates';
  for (const [jobName, prefix, keyStepId, args, saves] of [
    ['core-build-linux', 'core-deps-', 'cargo-key', CORE_KEY_ARGS, true],
    ['core-tests-macos', 'core-deps-', 'cargo-key', CORE_KEY_ARGS, true],
    ['core-tests-windows', 'core-deps-', 'cargo-key', CORE_KEY_ARGS, true],
    ['mixdogd-linux', 'mixdogd-deps-', 'cargo-key', CORE_KEY_ARGS, true],
    ['mixdogd-windows', 'mixdogd-deps-', 'cargo-key', CORE_KEY_ARGS, true],
    ['core-doctests', 'core-deps-', 'cargo-key', CORE_KEY_ARGS, false],
    ['core-lint', 'core-clippy-', 'cargo-key', CORE_KEY_ARGS, true],
    ['core-real', 'core-release-', 'cargo-key', CORE_KEY_ARGS, true],
    ['relay-rust', 'core-release-', 'cargo-key', CORE_KEY_ARGS, false],
    ['relay-rust', 'core-deps-', 'cargo-key', CORE_KEY_ARGS, false],
    [
      'desktop-tests',
      'main-native-cargo-',
      'main-native-key',
      'native/core/Cargo.toml native/mixdog-main-native/Cargo.lock',
      true,
    ],
    [
      'desktop-computer',
      'main-native-cargo-',
      'main-native-key',
      'native/core/Cargo.toml native/mixdog-main-native/Cargo.lock',
      true,
    ],
    [
      'desktop-slow',
      'main-native-cargo-',
      'main-native-key',
      'native/core/Cargo.toml native/mixdog-main-native/Cargo.lock',
      true,
    ],
  ]) {
    const steps = stepsOf(gate.jobs[jobName]);
    const keyStep = steps.find((step) => step.id === keyStepId);
    assert.ok(keyStep, `${jobName} resolves ${keyStepId}`);
    assert.ok(
      keyStep.run.includes(`key=$(node scripts/cargo-cache-key.mjs ${args})`),
      `${jobName} assigns ${keyStepId} directly so a digest failure aborts the step`
    );
    assert.match(keyStep.run, /\btest -n "\$key"/, `${jobName} refuses an empty ${keyStepId}`);
    assert.doesNotMatch(
      keyStep.run,
      /echo\s+"key=\$\(/,
      `${jobName} must not swallow cargo-cache-key.mjs exit status inside echo`
    );
    const restore = steps.find(
      (step) => step.uses?.startsWith('actions/cache/restore@') && step.with.key.startsWith(prefix)
    );
    assert.ok(restore, `${jobName} restores ${prefix}`);
    assert.ok(steps.indexOf(keyStep) < steps.indexOf(restore), `${jobName} computes ${keyStepId} before restore`);
    assert.ok(
      restore.with.key.includes(`\${{ steps.${keyStepId}.outputs.key }}`),
      `${jobName} ${prefix} key uses steps.${keyStepId}.outputs.key`
    );
    assert.doesNotMatch(
      restore.with.key,
      versionBumped,
      `${jobName} ${prefix} key does not hashFiles version-bumped files`
    );
    assert.doesNotMatch(
      restore.with['restore-keys'] ?? '',
      versionBumped,
      `${jobName} ${prefix} restore-keys do not hashFiles version-bumped files`
    );
    if (saves) {
      const save = steps.find(
        (step) =>
          step.uses?.startsWith('actions/cache/save@') &&
          (step.with.key === `\${{ steps.${restore.id}.outputs.cache-primary-key }}` ||
            // core-lint's key, whose last word says how the check ended
            (jobName === 'core-lint' &&
              step.with.key ===
                restore.with.key.replace(
                  /-checked$/,
                  "-${{ steps.compile.outputs.checked == 'true' && 'checked' || 'ended' }}"
                )))
      );
      assert.ok(save, `${jobName} saves ${prefix}`);
      assert.match(
        save.if,
        /inputs\.gate != 'release'|env\.SHIPPED_BUILD != 'true'/,
        `${jobName} does not save ${prefix} from a release call`
      );
    }
  }

  // No Cargo cache in release-gate.yml is saved from a release's call (even outside the converted families).
  for (const [jobName, job] of Object.entries(gate.jobs)) {
    for (const step of stepsOf(job)) {
      if (!step.uses?.startsWith('actions/cache/save@')) continue;
      if (!/\.cargo\/|\/target\b/.test(step.with?.path ?? '')) continue;
      assert.match(
        step.if ?? '',
        /inputs\.gate != 'release'|env\.SHIPPED_BUILD != 'true'/,
        `${jobName}: "${step.name}" must not save a Cargo cache on a release call`
      );
    }
  }
});

test('release-gate.yml: every lane filter is checked against the compiled test list of the archive core-build makes, before a release', () => {
  const lists = gate.jobs['core-list-linux'];
  assert.deepEqual(needsOf(lists), ['changes', 'core-build-linux']);
  const index = stepsOf(lists).findIndex(
    (step) => step.name === 'Check that every lane filter selects a compiled test'
  );
  const download = stepsOf(lists).findIndex((step) => /fetch-artifact\.mjs/.test(step.run ?? ''));
  const listing = stepsOf(lists).findIndex((step) => step.id === 'ignored-audit');
  assert.ok(
    download >= 0 && listing > download && index > listing,
    'the check reads the listing of the downloaded archive'
  );
  assert.ok(
    index < stepsOf(lists).findIndex((step) => step.uses?.startsWith('actions/upload-artifact@')),
    'a failed check uploads no listing'
  );
  const step = stepsOf(lists)[index];
  assert.equal(step.if, "matrix.os == 'linux'");
  // the unfiltered listing of every test the archive compiled
  assert.match(
    stepsOf(lists)[listing].run,
    /cargo nextest list --archive-file core-tests\.tar\.zst --extract-to core-extract --workspace-remap native\/core --config-file native\/core\/\.config\/nextest\.toml --message-format json > rust-lists\/all\.json/
  );
  // nextest exits 96 (error canonicalizing destination directory) on an --extract-to folder that does not exist
  const listRun = stepsOf(lists)[listing].run;
  assert.match(listRun, /^\s*mkdir -p [^\n]*\bcore-extract\b/m);
  assert.ok(listRun.indexOf('mkdir -p') < listRun.indexOf('--extract-to core-extract'));
  assert.match(step.run, /node scripts\/ci\/check-lane-filters\.mjs rust-lists\/all\.json/);
  assert.doesNotMatch(JSON.stringify(gate.jobs['core-tests-linux']), /check-lane-filters|nextest list/, 'no leg lists');
  // a pull request archive holds only some crates; a main push or manual run archives all and requires every lane package
  assert.match(step.run, /CORE_SCOPE" != all .*--allow-missing-packages/s);
  assert.match(step.env.CORE_SCOPE, /needs\.changes\.outputs\.core_scope/);
  assert.ok('core_scope' in gate.jobs.changes.outputs);
  // the lane runner keeps its own zero-selection failure (kept as text: it is reached only through a cargo build of the lane)
  assert.match(read('scripts/rust-core/k1-lanes.mjs'), /selects no test that runs/);
  assert.ok(existsSync(new URL('scripts/ci/check-lane-filters.mjs', ROOT)));
});

test('release-gate.yml: core-real runs the harness suites after the helper is built', () => {
  const run = stepsOf(gate.jobs['core-real'])
    .map((step) => step.run ?? '')
    .join('\n');
  const names = stepsOf(gate.jobs['core-real']).map((step) => step.name);
  assert.ok(
    names.indexOf('Build the process-tree helper') <
      names.indexOf('Terminal-bench harness suites for the Rust core (OAuth preflight, prebake)')
  );
  assert.match(
    run,
    /anthropic_oauth_preflight_rust\.test\.mjs benchmarks\/terminal-bench-2\.1\/harness\/prebake-rust\.test\.mjs/
  );
  // `node --test` of a missing file fails the job: every test file the job names exists
  for (const path of run.match(
    /(?:scripts\/rust-core|benchmarks\/token-lang|benchmarks\/terminal-bench-2\.1\/harness)\/[\w./-]+\.test\.mjs/g
  ))
    assert.ok(existsSync(new URL(path, ROOT)), `${path} does not exist`);
  const selection = stepsOf(gate.jobs.changes).find((step) => step.id === 'paths').run;
  assert.match(
    selection,
    /CORE_SCRIPTS_RE=.*terminal-bench-2\\\.1\/harness\/\(anthropic_oauth_preflight_rust\|prebake-rust\)/
  );
  for (const file of ['anthropic_oauth_preflight_rust.test.mjs', 'prebake-rust.test.mjs'])
    assert.ok(existsSync(new URL(`benchmarks/terminal-bench-2.1/harness/${file}`, ROOT)), file);
});

test('release-gate.yml: the standalone window and browser-import test jobs run their own manifests', () => {
  assert.match(
    JSON.stringify(gate.jobs.window),
    /run-nextest\.mjs .*--manifest-path native\/mixdog-window\/Cargo\.toml/
  );
  assert.match(
    JSON.stringify(gate.jobs['browser-import']),
    /run-nextest\.mjs .*--manifest-path \\+"\$RUNNER_TEMP\/browser-import\/Cargo\.toml/
  );
  assert.equal(gate.jobs.window['runs-on'], 'windows-latest');
});

test('release-gate.yml: toolchain actions consume the root pin and desktop output key covers the current closure', () => {
  for (const job of Object.values(gate.jobs))
    for (const step of stepsOf(job)) {
      if (step.uses?.startsWith('dtolnay/rust-toolchain@'))
        assert.equal(step.with.toolchain, '${{ steps.rust-pin.outputs.version }}');
    }
  const key = stepsOf(gate.jobs.desktop).find((step) => step.id === 'desktop-out').with.key;
  const release = parse(read('.github/workflows/release.yml'));
  assert.equal(stepsOf(release.jobs['desktop-build']).find((step) => step.id === 'desktop-out').with.key, key);
  const manifestCommand = (job) => stepsOf(job).find((step) => step.id === 'desktop-key').run;
  assert.equal(manifestCommand(gate.jobs.desktop), manifestCommand(release.jobs['desktop-build']));
  assert.match(
    manifestCommand(gate.jobs.desktop),
    /manifest-cache-key\.mjs package-lock\.json apps\/desktop\/package-lock\.json apps\/desktop\/package\.json\)$/m
  );
  for (const input of [
    'packages/**',
    'src/**',
    'apps/desktop/scripts/**',
    'apps/mobile/src/**',
    'apps/relay/lib/feedback-attachments.mjs',
    'apps/relay/lib/media-http.mjs',
    'apps/relay/lib/relay-close-codes.mjs',
  ]) {
    assert.ok(key.includes(input));
  }
  // The version and changelogs are stamped after the build (apps/desktop/scripts/app-meta.mjs), so a release bump keeps the key.
  for (const input of ['CHANGELOG.md', 'changelog/', 'apps/desktop/package.json'])
    assert.ok(!key.includes(input), input);
  for (const job of [gate.jobs.desktop, release.jobs['desktop-build']]) {
    const steps = stepsOf(job);
    const stamp = steps.findIndex(
      (step) => step.run === 'node apps/desktop/scripts/app-meta.mjs --out=apps/desktop/out'
    );
    assert.ok(stamp > steps.findIndex((step) => step.id === 'desktop-out'), 'stamps after the restore');
    assert.ok(
      stamp < steps.findIndex((step) => /upload-artifact|cache\/save/.test(step.uses ?? '')),
      'stamps before the output leaves the job'
    );
  }
});

test('release-gate.yml: every bash step parses after expression placeholders are replaced', async () => {
  const scripts = new Map();
  for (const [name, job] of Object.entries(gate.jobs))
    for (const step of stepsOf(job)) {
      if (!step.run || (step.shell && !step.shell.startsWith('bash'))) continue;
      const script = step.run.replace(/\$\{\{[\s\S]*?\}\}/g, 'placeholder');
      if (!scripts.has(script)) scripts.set(script, `${name}: ${step.name}`);
    }
  assert.ok(scripts.size > 0);
  await Promise.all(
    [...scripts].map(([script, step]) =>
      limited(async () => {
        const bash = execFile(bashPath(), ['-n']);
        bash.child.stdin.end(script);
        await assert.doesNotReject(bash, step);
      })
    )
  );
});

test('release-gate.yml: the Postgres-backed tests run from the core-build archive under the profile that selects them, with the shipped runtime', () => {
  const job = gate.jobs['core-pg'];
  assert.deepEqual(needsOf(job), ['changes', 'core-build-linux']);
  // macOS runs both profiles in core-tests-macos from its in-place build, beside its tests: one step starts them one after the
  // other before the tests, one step per profile reports each after the tests.
  const mac = gate.jobs['core-tests-macos'];
  assert.deepEqual(needsOf(mac), ['changes']);
  assert.equal(mac.env.MIXDOG_LEG, 'macos/core-tests/1of1');
  const macSteps = stepsOf(mac);
  const start = macSteps.find((step) => step.id === 'pg_start');
  const builtHere =
    /--binaries-metadata "\$target_dir\/nextest\/binaries-metadata\.json" --cargo-metadata "\$target_dir\/nextest\/cargo-metadata\.json"/;
  const commands = start.run.split(/^\s*MIXDOG_SLOT=/m).slice(1);
  assert.deepEqual(
    commands.map((command) => command.split(' ')[0]),
    ['services-pg', 'pg']
  );
  for (const [index, profile] of ['services-pg', 'pg'].entries()) {
    const command = commands[index];
    assert.match(
      command,
      new RegExp(`^${profile} MIXDOG_RECEIPT="\\$RECEIPTS/${profile}\\.json" node scripts/ci/run-nextest\\.mjs `)
    );
    assert.match(command, new RegExp(`--profile ${profile} `));
    assert.match(command, builtHere);
    assert.match(command, /--run-ignored only/);
    // services-pg runs beside the ci slices on the M4's ten cores; two threads keep it from taking theirs.
    if (profile === 'services-pg') assert.match(command, /--run-ignored only --test-threads 2 /);
    assert.match(command, /--no-tests=fail/);
    assert.match(
      start.env[profile === 'pg' ? 'PG' : 'SERVICES_PG'],
      new RegExp(`core_pg_macos_profiles\\), '${profile}'\\)`)
    );
    const report = macSteps.find((step) => step.id === profile.replace('-', '_'));
    assert.equal(report.env.PROFILE, profile);
    assert.match(
      report.if,
      new RegExp(
        `!cancelled\\(\\) && steps\\.pg_start\\.outcome == 'success' && contains\\(fromJSON\\(needs\\.changes\\.outputs\\.core_pg_macos_profiles\\), '${profile}'\\)`
      )
    );
    assert.ok(
      macSteps.indexOf(report) > macSteps.findIndex((step) => step.id === 'ci'),
      `${profile} is reported after the tests`
    );
  }
  assert.ok(
    macSteps.indexOf(start) < macSteps.findIndex((step) => step.id === 'ci'),
    'the profiles start before the tests'
  );
  assert.match(runOf(mac), /node scripts\/ci\/provision-pg-runtime\.mjs/);
  // the profiles run whatever the tests end, never after a failed setup
  const provision = macSteps.find((step) => /provision-pg-runtime/.test(step.run ?? ''));
  assert.match(start.if, new RegExp(`!cancelled\\(\\) && steps\\.${provision.id}\\.outcome == 'success'`));
  assert.match(start.run, /^\s*RECEIPTS="\$RUNNER_TEMP\/receipts"$/m);
  // The chain is a process group of its own, marked, with its clusters in its own temporary folder; an earlier job's
  // reports are removed before it starts. Whatever ends the job, a step after the reports ends the chain and everything
  // that left its group (the marked processes, the postmasters by their data directories) and removes a stopped run's reports.
  assert.match(
    start.run,
    /^\s*set -m\n\s*\(\n\s*MIXDOG_PG_CHAIN="\$\(cat "\$out\/mark"\)"\n\s*TMPDIR="\$RUNNER_TEMP\/pgt"\n\s*export MIXDOG_PG_CHAIN TMPDIR$/m
  );
  assert.match(
    start.run,
    /^\s*rm -rf "\$out" "\$RUNNER_TEMP\/pgt" native\/core\/target\/nextest\/services-pg native\/core\/target\/nextest\/pg$/m
  );
  const stopAt = macSteps.findIndex((step) => step.name === 'Stop what the PostgreSQL profiles left running');
  const stop = macSteps[stopAt];
  assert.equal(stop.if, "always() && steps.pg_start.outcome == 'success'");
  assert.ok(stopAt > macSteps.findIndex((step) => step.id === 'pg'), 'the chain is stopped after its reports');
  assert.ok(
    stopAt < macSteps.findIndex((step) => step.uses === './.github/actions/upload-evidence'),
    'and before the evidence is uploaded'
  );
  assert.match(stop.run, /kill -TERM -- "-\$chain"/);
  assert.match(stop.run, /kill -KILL -- "-\$chain"/);
  assert.match(stop.run, /ps -E -ww -axo pid=,command=/);
  assert.match(stop.run, /find "\$RUNNER_TEMP\/pgt" -name postmaster\.pid/);
  assert.match(stop.run, /exit 1/);
  assert.match(stop.run, /rm -rf native\/core\/target\/nextest\/services-pg native\/core\/target\/nextest\/pg/);
  // Behaviour: the second profile starts after the first ends, whatever it ended; each report waits for its profile and
  // ends with its status; a chain that died without a status fails its report.
  const pgDir = mkdtempSync(join(tmpdir(), 'core-pg-beside-'));
  try {
    const slash = (p) => p.replaceAll('\\', '/');
    const binDir = join(pgDir, 'bin');
    mkdirSync(binDir, { recursive: true });
    const order = join(pgDir, 'order.log');
    writeFileSync(
      join(binDir, 'node'),
      `#!/bin/sh\nif [ -n "$SLOW" ]; then sleep 60; fi\nsleep 1\necho "$MIXDOG_SLOT start" >> "${slash(order)}"\necho "ran $MIXDOG_SLOT"\nif [ "$MIXDOG_SLOT" = services-pg ]; then exit 3; fi\nexit 0\n`,
      { mode: 0o755 }
    );
    const env = (extra) => ({
      ...process.env,
      PATH: `${binDir}${process.platform === 'win32' ? ';' : ':'}${process.env.PATH}`,
      RUNNER_TEMP: slash(pgDir),
      SERVICES_PG: 'true',
      PG: 'true',
      ...extra,
    });
    const bash = (script, extra = {}) =>
      spawnSync(bashPath(), ['-eo', 'pipefail', '-c', script], { cwd: pgDir, encoding: 'utf8', env: env(extra) });
    mkdirSync(join(pgDir, 'native/core/target/nextest/pg'), { recursive: true });
    writeFileSync(join(pgDir, 'native/core/target/nextest/pg/junit.xml'), 'an earlier job');
    assert.equal(bash(start.run).status, 0, 'the start step returns at once');
    assert.ok(
      !existsSync(join(pgDir, 'native/core/target/nextest/pg/junit.xml')),
      "an earlier job's report is removed"
    );
    const awaitRun = macSteps.find((step) => step.id === 'services_pg').run;
    assert.equal(macSteps.find((step) => step.id === 'pg').run, awaitRun);
    const services = bash(awaitRun, { PROFILE: 'services-pg' });
    assert.equal(services.status, 3, 'a failed profile fails its report');
    assert.match(services.stdout, /ran services-pg/);
    const pg = bash(awaitRun, { PROFILE: 'pg' });
    assert.equal(pg.status, 0);
    assert.match(pg.stdout, /ran pg/);
    assert.deepEqual(readFileSync(order, 'utf8').trim().split(/\r?\n/), ['services-pg start', 'pg start']);
    rmSync(join(pgDir, 'pg-profiles', 'pg.status'));
    const lost = bash(awaitRun, { PROFILE: 'pg' });
    assert.equal(lost.status, 1, 'a profile that left no result fails its report');
    assert.match(lost.stdout, /ended without a result/);
    // A finished chain leaves nothing to stop; a chain still running (a cancelled job) is ended with its reports.
    const ended = bash(stop.run);
    assert.equal(ended.status, 0, ended.stderr);
    assert.doesNotMatch(ended.stdout, /stopped the PostgreSQL profiles/);
    assert.ok(!existsSync(join(pgDir, 'pgt')));
    assert.equal(bash(start.run, { SLOW: '1' }).status, 0);
    const chain = readFileSync(join(pgDir, 'pg-profiles', 'pid'), 'utf8').trim();
    mkdirSync(join(pgDir, 'native/core/target/nextest/services-pg'), { recursive: true });
    writeFileSync(join(pgDir, 'native/core/target/nextest/services-pg/junit.xml'), 'partial');
    const cancelled = bash(stop.run);
    assert.equal(cancelled.status, 0, cancelled.stderr);
    assert.match(cancelled.stdout, /stopped the PostgreSQL profiles that were still running/);
    assert.notEqual(bash(`kill -0 -- -${chain}`).status, 0, 'the chain group is gone');
    assert.ok(!existsSync(join(pgDir, 'native/core/target/nextest/services-pg')), 'a stopped run leaves no report');
    assert.ok(!existsSync(join(pgDir, 'pgt')));
  } finally {
    rmSync(pgDir, { recursive: true, force: true });
  }
  assert.match(job.strategy.matrix, /needs\.changes\.outputs\.core_pg_matrix/);
  const run = stepsOf(job)
    .map((step) => step.run ?? '')
    .join('\n');
  assert.doesNotMatch(run, /cargo (build|test|nextest archive)/, 'the job compiles nothing');
  assert.match(run, /--target-dir-remap core-extract\/target --workspace-remap native\/core/);
  assert.match(run, /--profile "\$\{\{ matrix\.profile \}\}"/);
  assert.match(run, /--run-ignored only/);
  assert.match(run, /--no-tests=fail/);
  assert.match(run, /node scripts\/ci\/provision-pg-runtime\.mjs "\$RUNNER_TEMP\/pg-runtime" \| tee -a "\$GITHUB_ENV"/);
  assert.equal(stepsOf(job).filter((step) => step.uses?.startsWith('actions/cache')).length, 0, 'no cache of its own');
  // every profile the selector hands out exists in nextest.toml, with the filter that names the crate that brings it
  const nextest = read('native/core/.config/nextest.toml');
  for (const { profile, name: pkg } of pgProfiles()) {
    const body = nextest.slice(nextest.indexOf(`[profile.${profile}]`));
    assert.ok(nextest.includes(`[profile.${profile}]`), profile);
    assert.match(body.slice(0, body.indexOf('\n]')), new RegExp(`package\\(${pkg}\\)`), `${profile} selects ${pkg}`);
  }
  // the tests the issue named: the daemon's session-project and ssh-origin modules are in the profile's filter and its time budget
  assert.match(nextest, /\[profile\.pg\][\s\S]*session_project_flow_tests[\s\S]*\^ssh_origin_tests::/);
  assert.match(
    nextest,
    /\[\[profile\.default\.overrides\]\]\nfilter = '''package\(mixdog-app-server-daemon\)[\s\S]*\^ssh_origin_tests::[\s\S]*terminate-after = 6/
  );
  // priority-50 ordering override starts isolated_workers early without adding it to a serial test-group
  const priority50 = nextest.match(/\[\[profile\.default\.overrides\]\]\nfilter = '''([\s\S]*?)'''\npriority = 50/);
  assert.ok(priority50, 'nextest.toml has the priority = 50 override');
  assert.match(priority50[1], /package\(mixdog-core-session\) & test\(\/\^session::isolated_workers::tests::\/\)/);
});

test('release-gate.yml: complete fails any job its own `if` selected that did not succeed, for every job of the graph', () => {
  const step = stepsOf(gate.jobs.complete)[0];
  const variable = (name) => name.toUpperCase().replace(/-/g, '_');
  const jobs = Object.keys(gate.jobs).filter((name) => name !== 'complete' && name !== 'changes');
  assert.deepEqual([...needsOf(gate.jobs.complete)].sort(), ['changes', ...jobs].sort());
  const flat = (text) => String(text).replace(/\s+/g, ' ').trim();
  for (const job of jobs) {
    assert.ok(gate.jobs[job].if !== undefined, `${job} has no \`if\`, so nothing says when it is selected`);
    // the selection is the job's own condition, verbatim, and the result is the job's own
    assert.equal(
      flat(step.env[`SEL_${variable(job)}`]),
      `\${{ ${flat(gate.jobs[job].if)} }}`,
      `${job}: SEL_ differs from the job's if`
    );
    assert.equal(step.env[variable(job)], `\${{ needs.${job}.result }}`);
    assert.match(
      step.run,
      new RegExp(`gate ${job} "\\$SEL_${variable(job)}" "\\$${variable(job)}"`),
      `${job} is never gated`
    );
  }
});

// The gate function of `complete`, run over a selected / result pair.
function runGate(selected, result) {
  const script = stepsOf(gate.jobs.complete)[0].run;
  const start = script.indexOf('gate() {');
  const body = script.slice(start, script.indexOf('\n          gate ', start)).replace(/^ {10}/gm, '');
  try {
    execFileSync(bashPath(), ['-c', `${body}\ngate job "${selected}" "${result}"`], {
      encoding: 'utf8',
      stdio: 'pipe',
    });
    return true;
  } catch {
    return false;
  }
}

test('release-gate.yml: complete passes a skipped job only when it was not selected', () => {
  // desktop_tests=true with desktop-tests skipped is the false green the review found
  assert.equal(runGate('true', 'skipped'), false);
  assert.equal(runGate('true', 'success'), true);
  for (const result of ['failure', 'cancelled']) {
    assert.equal(runGate('true', result), false);
    assert.equal(runGate('false', result), false);
  }
  assert.equal(runGate('false', 'skipped'), true);
  assert.equal(runGate('false', 'success'), true);
});

test('release-gate.yml: a failed shard discovery fails changes, and no one-shard matrix stands in for it', () => {
  const output = gate.jobs.changes.outputs.runtime_matrix;
  assert.doesNotMatch(output, /"shard":1/);
  const step = stepsOf(gate.jobs.changes).find((s) => s.id === 'shards');
  assert.match(step.run, /\| tee/);
  assert.equal(step.shell, 'bash', 'an explicit bash shell runs with pipefail');
  // every step that pipes into tee has pipefail: an explicit bash shell, a bash default, or set -o pipefail
  for (const [name, job] of Object.entries(gate.jobs)) {
    for (const s of stepsOf(job)) {
      if (!/\|\s*tee\b/.test(s.run ?? '')) continue;
      const shell = s.shell ?? job.defaults?.run?.shell;
      assert.ok(
        shell === 'bash' || /set -\w*o pipefail|set -\w*u?o? ?pipefail/.test(s.run),
        `${name}: ${s.name} pipes into tee without pipefail`
      );
    }
  }
});
test('release-gate.yml: the build is a clean checkout and no tracked script reads a file a clean checkout lacks', () => {
  const runs = (name) => stepsOf(gate.jobs[name]).map((step) => step.run ?? '');
  assert.ok(runs('checks').includes('node scripts/ci/check-clean-checkout.mjs --readers'));
  for (const name of [
    'core-build-linux',
    'core-tests-macos',
    'core-tests-windows',
    'mixdogd-linux',
    'mixdogd-windows',
    'core-lint',
  ]) {
    const index = runs(name).indexOf('node scripts/ci/check-clean-checkout.mjs --build');
    assert.ok(index >= 0, `${name} checks its checkout`);
    assert.ok(stepsOf(gate.jobs[name]).findIndex((step) => step.uses?.startsWith('actions/checkout@')) < index);
  }
});
// A machine that keeps its build folder hands on, from a build whose fingerprint survived, the program another build wrote over it
// (run 46204864593: mixdog 1.5.1 beside mixdogd 1.5.0; cargo names an MSVC program without its build's hash).
//
// Scope: every job of every workflow whose build folder outlives the run (its checkout keeps ignored files, `clean` not true, or
// CARGO_TARGET_DIR names a folder) and whose steps start cargo build, test, run, nextest run, archive or list, on their own line
// or through a script or composite action of the repository they run. Each such build must follow the removal of the programs
// (scripts/ci/forget-kept-programs.mjs) for exactly the manifest it builds (its --manifest-path, else the Cargo.toml cargo finds
// from the step's working directory and `cd`). The removal clears every profile folder of that manifest's target folder, so the
// profile and the target a build selects are not read here; what would move its output from the target folder the removal reads
// is refused: --target-dir, --artifact-dir, --config or -Z on the build, CARGO_TARGET_DIR, CARGO_BUILD_TARGET_DIR,
// CARGO_BUILD_BUILD_DIR or CARGO_HOME in the build step's own env or written to $GITHUB_ENV after the removal. A build that runs
// on Linux alone is named below and exempt: cargo names every program there by its build's hash.
const LINUX_ONLY_BUILDS = {
  'mixdogd-build.yml#build step "Build the programs (glibc 2.28)"': 'the Linux legs, in their container (matrix.image)',
  'mixdogd-build.yml#build-macos-arm64 step "Build the programs (glibc 2.28)"':
    'no container on macOS (matrix.image is empty)',
  'mixdogd-build.yml#build-macos-x64 step "Build the programs (glibc 2.28)"':
    'no container on macOS (matrix.image is empty)',
  'mixdogd-build.yml#build-unix-extra step "Build the programs (glibc 2.28)"':
    'only the Linux arm64 leg has a container',
  // the step the Windows leg shares with the Unix legs (YAML anchor): its leg has no image, so it never runs there
  'mixdogd-build.yml#build-windows step "Build the programs (glibc 2.28)"':
    'the Linux legs alone (matrix.image is empty)',
  'linux-arm-push.yml#core': 'the Linux arm64 machine',
};
// `nextest list` builds what it lists, as `run` does, unless it is given a build (the exemption below).
const CARGO_BUILD = /\bcargo\s+(?:\+\S+\s+)?(?:build|test|run|nextest\s+(?:run|archive|list))\b/;
const SCRIPT_BUILD = new RegExp(
  `${CARGO_BUILD.source}|['"]cargo['"]\\s*,\\s*\\[\\s*['"](?:build|test|run|nextest)['"]`
);
const SCRIPT_PATH = /(?:^|[\s"'/=])((?:apps|scripts|bin|native|\.github)\/[\w./-]+\.(?:sh|mjs|cjs|js|ps1|py))\b/g;
const unquote = (word) => word.replace(/^["']|["']$/g, '');
// `${{ matrix.target }}` as one word, written alike wherever it stands
const compact = (text) =>
  String(text ?? '').replace(/\$\{\{\s*([^}]*?)\s*\}\}/g, (_, inner) => `\${{${inner.replace(/\s+/g, '')}}}`);
const exists = (path) => existsSync(new URL(path, ROOT));
/** The Cargo.toml cargo reads from `dir` of the repository: the first one up from it. */
function manifestFrom(dir) {
  for (let at = posix.normalize(dir); ; at = posix.dirname(at)) {
    const manifest = at === '.' ? 'Cargo.toml' : `${at}/Cargo.toml`;
    if (exists(manifest)) return manifest;
    if (at === '.' || at === '/') return null;
  }
}
/** The manifests of the cargo builds a run starts, from `dir` and its `cd`s. */
function cargoBuilds(run, dir) {
  const builds = [];
  for (const line of compact(run)
    .replace(/\\\r?\n\s*/g, ' ')
    .split(/\r?\n/))
    for (const command of line.split(/&&|;|\|\|/)) {
      const words = command.trim().split(/\s+/).map(unquote);
      if (words[0] === 'cd' && words[1]) dir = posix.normalize(posix.join(dir, words[1]));
      if (!CARGO_BUILD.test(command)) continue;
      const moving = words.find((word) => /^(?:--target-dir|--artifact-dir|--config)(?:=|$)|^-Z/.test(word));
      assert.equal(
        moving,
        undefined,
        `${command.trim()}: ${moving} moves what it builds from the target folder the removal clears`
      );
      const option = (name) => (words.includes(name) ? words[words.indexOf(name) + 1] : undefined);
      builds.push(
        option('--manifest-path') ? posix.normalize(posix.join(dir, option('--manifest-path'))) : manifestFrom(dir)
      );
    }
  return builds;
}
const MOVING_ENV = /\b(CARGO_TARGET_DIR|CARGO_BUILD_TARGET_DIR|CARGO_BUILD_BUILD_DIR|CARGO_HOME)\b/;
/** The run texts of a step and of the composite actions it uses. */
function runsOf(step, seen = []) {
  const own = [String(step.run ?? '')];
  if (!step.uses?.startsWith('./') || seen.includes(step.uses)) return own;
  return [
    ...own,
    ...(parse(read(`${step.uses.slice(2)}/action.yml`)).runs?.steps ?? []).flatMap((inner) =>
      runsOf(inner, [...seen, step.uses])
    ),
  ];
}
/** The scripts of the repository a step runs, and those of the composite actions it uses, that start a cargo build. */
function scriptBuilds(step, seen = []) {
  // the script's code: its comment lines say what it does in words, which may name a build it does not start
  const code = (path) =>
    read(path)
      .split(/\r?\n/)
      .filter((line) => !/^\s*(?:\/\/|#|\*|\/\*)/.test(line))
      .join('\n');
  const found = [...String(step.run ?? '').matchAll(SCRIPT_PATH)]
    .map((match) => match[1])
    .filter((path) => exists(path) && SCRIPT_BUILD.test(code(path)));
  if (step.uses?.startsWith('./') && !seen.includes(step.uses))
    for (const inner of parse(read(`${step.uses.slice(2)}/action.yml`)).runs?.steps ?? []) {
      if (CARGO_BUILD.test(inner.run ?? '')) found.push(`${step.uses} (its own step)`);
      found.push(...scriptBuilds(inner, [...seen, step.uses]));
    }
  return found;
}
/** The manifests the removal names. */
function removedManifests(run) {
  const words = compact(run).split(/\s+/).map(unquote);
  return new Set(words.flatMap((word, at) => (word === '--manifest-path' ? [posix.normalize(words[at + 1])] : [])));
}
// The nano zone of macOS's allocator can give one block to two owners (native/core/crates/mixdog-cli/src/nano_zone.rs). A
// listing runs the test programs too, unless it is of the binaries alone.
test('every workflow: exactly the steps that run our Rust test programs on macOS turn the nano zone off, on macOS only', () => {
  const ON_MACOS = 'if [[ "$RUNNER_OS" == macOS ]]; then export MallocNanoZone=0; fi #';
  const RUNS = /run-nextest\.mjs|cargo test\b|cargo nextest run\b|cargo nextest list (?!.*--list-type binaries-only)/;
  const off = [];
  for (const file of readdirSync(new URL('.github/workflows/', ROOT)).filter((name) => name.endsWith('.yml'))) {
    const workflow = parse(read(`.github/workflows/${file}`));
    assert.equal(workflow.env?.MallocNanoZone, undefined, file);
    for (const [name, job] of Object.entries(workflow.jobs ?? {})) {
      assert.equal(job.env?.MallocNanoZone, undefined, `${file}#${name}`);
      const systems = JSON.stringify([job['runs-on'], job.strategy]);
      // core-real's systems are the selector's (core-select.mjs `core_real_matrix`), so its text names none.
      const macos = name === 'core-real' || /macos|-m4-/.test(systems);
      const macosOnly = macos && !job.strategy;
      for (const step of stepsOf(job)) {
        const at = `${file}#${name}: ${step.name}`;
        const runs = macos && RUNS.test(step.run ?? '');
        assert.equal(step.env?.MallocNanoZone, runs && macosOnly ? '0' : undefined, at);
        assert.equal((step.run ?? '').startsWith(ON_MACOS), runs && !macosOnly, at);
        if (runs) off.push(at);
      }
    }
  }
  assert.deepEqual(off.sort(), [
    'release-gate.yml#computer-backend: Unit tests',
    'release-gate.yml#core-real: Unit tests of the process-tree helper',
    'release-gate.yml#core-tests-macos: List the build (unfiltered, and per profile that runs ignored tests)',
    'release-gate.yml#core-tests-macos: Run the hand-off scenarios (against the mixdogd of the build)',
    'release-gate.yml#core-tests-macos: Run the tests',
    'release-gate.yml#core-tests-macos: Start the PostgreSQL profiles beside the tests',
    "release-gate.yml#spawn: Test the process manager with the core's features",
    'runtime-platform-smoke.yml#rust-onnx-runtime: Embed the probe string with the shipped model',
    'rust-core-unix.yml#unix: Composed core over Postgres',
    'rust-core-unix.yml#unix: Search read cancel',
    'rust-core-unix.yml#unix: Unit tests',
  ]);
});
test('every workflow: a build in a kept build folder is preceded by the removal of the programs an earlier build left', () => {
  const kept = [];
  const keepsRecorded = [];
  for (const file of readdirSync(new URL('.github/workflows/', ROOT)).filter((name) => name.endsWith('.yml'))) {
    const workflow = parse(read(`.github/workflows/${file}`));
    for (const [name, job] of Object.entries(workflow.jobs ?? {})) {
      const steps = stepsOf(job);
      if (steps.some((step) => /--keep-recorded\b/.test(step.run ?? ''))) keepsRecorded.push(`${file}#${name}`);
      const checkout = steps.find((step) => step.uses?.startsWith('actions/checkout@'));
      const targetDir = [workflow.env, job.env, ...steps.map((step) => step.env)].some(
        (env) => env?.CARGO_TARGET_DIR !== undefined
      );
      if (!targetDir && (checkout?.with?.clean === undefined || checkout.with.clean === true)) continue;
      const ref = `${file}#${name}`;
      const base = job.defaults?.run?.['working-directory'] ?? workflow.defaults?.run?.['working-directory'] ?? '.';
      let starts = false;
      const builds = steps.flatMap((step, at) => {
        const label = `${ref} step ${JSON.stringify(step.name ?? step.uses ?? String(at + 1))}`;
        // nextest runs the binaries of an archive, or of a build named by its two metadata files, as they are: it compiles
        // nothing into the folder
        if (/--(?:archive-file|binaries-metadata)\b/.test(step.run ?? '') && !/\bnextest\s+archive\b/.test(step.run))
          return [];
        const own = cargoBuilds(step.run, step['working-directory'] ?? base);
        const scripts = scriptBuilds(step);
        if (!own.length && !scripts.length) return [];
        starts = true;
        if (Object.hasOwn(LINUX_ONLY_BUILDS, ref) || Object.hasOwn(LINUX_ONLY_BUILDS, label)) return [];
        assert.deepEqual(
          scripts,
          [],
          `${label} builds through ${scripts.join(', ')}: what it builds cannot be read here`
        );
        const moved = Object.keys(step.env ?? {}).find((name) => MOVING_ENV.test(name));
        assert.equal(
          moved,
          undefined,
          `${label} sets ${moved}, which moves what it builds from the target folder the removal clears`
        );
        return own.map((manifest) => ({ manifest, at, label }));
      });
      if (!starts) continue;
      kept.push(ref);
      if (!builds.length) continue;
      const stamp = steps.findIndex((step) => /\.build-stamp/.test(step.run ?? ''));
      const forget = steps.findIndex((step) => /node scripts\/ci\/forget-kept-programs\.mjs\b/.test(step.run ?? ''));
      assert.ok(forget >= 0, `${ref} builds in a kept folder without removing the programs an earlier build left`);
      assert.ok(
        stamp >= 0 && stamp < forget && builds.every(({ at }) => forget < at),
        `${ref}: the removal comes after the folder's stamp and before every build`
      );
      assert.equal(steps[forget].if, steps[stamp].if, `${ref}: the removal runs wherever the folder is kept`);
      const last = Math.max(...builds.map(({ at }) => at));
      for (const [offset, step] of steps.slice(forget + 1, last).entries()) {
        const written = runsOf(step).find((run) => /\bGITHUB_ENV\b/.test(run) && MOVING_ENV.test(run));
        assert.equal(
          written,
          undefined,
          `${ref} step ${forget + 2 + offset} writes ${MOVING_ENV.exec(written ?? '')?.[1]} to $GITHUB_ENV between the removal and a build`
        );
      }
      const removed = removedManifests(steps[forget].run);
      for (const { manifest, label } of builds)
        assert.ok(
          removed.has(manifest),
          `${label} builds ${manifest} in the kept folder, and the removal does not name it`
        );
    }
  }
  assert.deepEqual(kept.sort(), [
    'linux-arm-push.yml#core',
    'mixdogd-build.yml#build',
    'mixdogd-build.yml#build-macos-arm64',
    'mixdogd-build.yml#build-macos-x64',
    'mixdogd-build.yml#build-unix-extra',
    'mixdogd-build.yml#build-windows',
    'release-gate.yml#core-build-linux',
    'release-gate.yml#core-tests-macos',
    'release-gate.yml#core-tests-windows',
    'release-gate.yml#mixdogd-linux',
    'release-gate.yml#mixdogd-windows',
  ]);
  assert.deepEqual(
    keepsRecorded,
    ['release-gate.yml#core-tests-windows'],
    'a build whose programs ship links them itself'
  );
});

// The `paths` step of `changes`, run over a two-commit repository: which selector outputs a change turns on.
// `renames` are files of the base commit moved by the change; `changedOut` receives the list the step selected from.
const IDENTITY = 't <t@example.invalid> 0 +0000';
const inline = (path, text) => `M 100644 inline ${path}\ndata ${Buffer.byteLength(text)}\n${text}\n`;
let emptyRepository;
test.after(() => emptyRepository && rmSync(emptyRepository, { recursive: true, force: true }));
/** Initialises `dir` with the base commit (base.txt and the sources of `renames`) and the change on it; answers both shas. */
async function twoCommits(dir, changedPaths, renames, text) {
  if (!emptyRepository) {
    emptyRepository = mkdtempSync(join(tmpdir(), 'gate-select-base-'));
    execFileSync('git', ['init', '-q', '--template='], { cwd: emptyRepository });
  }
  cpSync(emptyRepository, dir, { recursive: true });
  const stream = [
    `commit refs/heads/base\nmark :1\ncommitter ${IDENTITY}\ndata 0\n`,
    inline('base.txt', 'x'),
    ...renames.map(([from]) => inline(from, 'a module of several lines\n'.repeat(20))),
    `commit refs/heads/change\nmark :2\ncommitter ${IDENTITY}\ndata 0\nfrom :1\n`,
    ...renames.map(([from, to]) => `R ${from} ${to}\n`),
    ...changedPaths.map((path) => inline(path, text)),
    'get-mark :1\nget-mark :2\ndone\n',
  ];
  const git = execFile('git', ['fast-import', '--quiet', '--done'], { cwd: dir });
  git.child.stdin.end(stream.join(''));
  return (await git).stdout.trim().split('\n');
}
const selected = (changedPaths, options) => limited(() => selection(changedPaths, options));
/** Fails unless a change of `paths` turns on exactly `outputs`. */
async function selects(paths, outputs, options) {
  assert.deepEqual(await selected(paths, options), outputs, paths.join(', '));
}
async function selection(
  changedPaths,
  {
    renames = [],
    text = 'changed',
    changedOut,
    outputsOut,
    eventName = 'pull_request',
    proven = '',
    passed = '',
    fullGate = 'false',
    noBase = false,
  } = {}
) {
  const script = stepsOf(gate.jobs.changes).find((step) => step.id === 'paths').run;
  const dir = mkdtempSync(join(tmpdir(), 'gate-select-'));
  const slash = (path) => path.replaceAll('\\', '/');
  try {
    const [base, sha] = await twoCommits(dir, changedPaths, renames, text);
    if (eventName === 'push')
      appendFileSync(
        join(dir, '.git/config'),
        `[uploadpack]\n\tallowAnySHA1InWant = true\n[remote "origin"]\n\turl = ${slash(dir)}\n`
      );
    // the files of the checkout, which are the change when there is no base
    if (noBase) execFileSync('git', ['read-tree', sha], { cwd: dir });
    const output = join(dir, 'github-output');
    writeFileSync(output, '');
    // the script's /tmp is the runner's; the test points it at the scratch directory
    const local = script.replaceAll('/tmp/', `${slash(dir)}/`);
    // From a file: the script is longer than a Windows command line takes.
    writeFileSync(join(dir, 'paths.sh'), local);
    await execFile(bashPath(), [slash(join(dir, 'paths.sh'))], {
      cwd: dir,
      env: {
        ...process.env,
        PROVEN: proven,
        PASSED: passed,
        GITHUB_STEP_SUMMARY: slash(join(dir, 'github-summary')),
        EVENT_NAME: eventName,
        FULL_GATE: fullGate,
        PR_BASE: eventName === 'pull_request' ? base : '',
        PUSH_BASE: eventName === 'push' && !noBase ? base : '',
        HEAD_MESSAGE: '',
        ACTOR: 'someone',
        GITHUB_REPOSITORY: 'o/r',
        GITHUB_SHA: sha,
        GITHUB_OUTPUT: slash(output),
      },
    });
    if (changedOut) changedOut.push(...readFileSync(join(dir, 'changed'), 'utf8').split('\n').filter(Boolean));
    if (outputsOut)
      for (const line of readFileSync(output, 'utf8').split('\n').filter(Boolean))
        outputsOut[line.slice(0, line.indexOf('='))] = line.slice(line.indexOf('=') + 1);
    const flags = Object.fromEntries(
      readFileSync(output, 'utf8')
        .split('\n')
        .filter(Boolean)
        .map((line) => line.split('='))
    );
    return Object.keys(flags)
      .filter((name) => flags[name] === 'true')
      .sort();
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

test('release-gate.yml: a change to the toolchain pin, the workflow or the core workspace selects every job that consumes it', async () => {
  const TOOLCHAIN_JOBS = [
    'browser_import',
    'computer',
    'core_scripts',
    'graph',
    'patch',
    'relay',
    'secure_desktop',
    'spawn',
    'window',
  ];
  const WORKFLOW_JOBS = [...TOOLCHAIN_JOBS, 'desktop', 'desktop_tests', 'mobile', 'packages', 'runtime'];
  const WORKSPACE_JOBS = ['core_scripts', 'desktop', 'desktop_tests', 'relay', 'runtime', 'spawn'];
  const table = [
    ['.github/workflows/release-gate.yml', WORKFLOW_JOBS],
    ['native/core/Cargo.lock', WORKSPACE_JOBS],
    ['native/core/Cargo.toml', WORKSPACE_JOBS],
    ['apps/mobile/src/phone-client.ts', ['desktop', 'desktop_tests', 'mobile', 'relay']],
    ['apps/relay/lib/media-http.mjs', ['desktop', 'desktop_tests', 'relay']],
    ['CHANGELOG.md', ['desktop', 'desktop_tests']],
    ['changelog/ja.md', ['desktop', 'desktop_tests']],
    ['changelog/pictures/release-default.png', ['desktop', 'desktop_tests']],
    ['native/mixdog-window/src/lib.rs', ['desktop_computer', 'runtime', 'window']],
    ['native/mixdog-browser-import/Cargo.toml', ['browser_import', 'runtime']],
    ['native/mixdog-graph/Cargo.toml', ['graph', 'runtime']],
  ];
  await Promise.all([
    ...table.map(async ([path, jobs]) => {
      const got = await selected([path]);
      for (const job of jobs) assert.ok(got.includes(job), `${path} must select ${job}; selected ${got.join(', ')}`);
    }),
    selects(['docs/readme.md'], []),
    selects(['apps/desktop/src/renderer/connectors.css'], ['desktop', 'desktop_css_only']),
    selects(['rust-toolchain.toml'], [...TOOLCHAIN_JOBS, 'desktop_computer', 'rustfmt'].sort()),
  ]);
  // each output the table names is read by a job's own `if`
  for (const job of TOOLCHAIN_JOBS.filter((name) => name !== 'core_scripts'))
    assert.ok(gateText.includes(`needs.changes.outputs.${job} == 'true'`), job);
});

test('release-gate.yml: nextest inputs and the computer helper select their PR consumers without adding unrelated lanes', async () => {
  const standalone = [
    'browser_import',
    'computer',
    'core_scripts',
    'graph',
    'patch',
    'secure_desktop',
    'spawn',
    'window',
  ];
  const inputs = ['.github/actions/install-nextest/action.yml', 'native/.config/nextest-standalone.toml'];
  await Promise.all([
    ...[inputs, ...inputs.map((path) => [path])].map((paths) => selects(paths, standalone)),
    selects(['native/mixdog-computer/Cargo.toml'], ['computer', 'desktop_computer', 'runtime', 'rustfmt']),
  ]);
  // A helper-only PR runs the Windows job alone; a desktop source change runs the three Linux shards and the Windows job.
  assert.equal(
    gate.jobs['desktop-computer'].if,
    "needs.changes.outputs.desktop_windows == 'true' || needs.changes.outputs.desktop_computer == 'true'"
  );
  assert.equal(gate.jobs['desktop-tests'].if, "needs.changes.outputs.desktop_tests == 'true'");
  assert.deepEqual(gate.jobs['desktop-tests'].strategy.matrix, { shard: [1, 2, 3, 4] });
  assert.match(gate.jobs.packages.if, /needs\.changes\.outputs\.desktop_sources == 'true'/);
  assert.match(
    stepsOf(gate.jobs.changes).find((step) => step.id === 'core').env.MIXDOGD_WINDOWS,
    /steps\.paths\.outputs\.desktop_windows == 'true' \|\| steps\.paths\.outputs\.desktop_computer == 'true'/
  );
  // A change of the desktop's test files alone runs its Linux legs; the Windows boot (with its mixdogd) and the phone
  // typecheck follow the desktop's sources, and the Windows boot also the suites it runs itself.
  const linuxOnly = ['desktop', 'desktop_tests'];
  await Promise.all([
    selects(['apps/desktop/src/renderer/composer-auto-focus.test.mjs'], linuxOnly),
    selects(['apps/desktop/src/renderer/transcript-follow-hold.slow.test.mjs'], linuxOnly),
    ...[
      'apps/desktop/src/main/computer/x.test.mjs',
      'apps/desktop/src/main/browser/part-windows.electron.test.mjs',
    ].map((path) => selects([path], [...linuxOnly, 'desktop_windows'].sort())),
    // A test file that skips cases off Windows runs there too, by its own text.
    ...["skip: process.platform !== 'win32' && 'Windows only',", 'const o = {\n  skip:\n    !isWindows,\n};'].map(
      (text) => selects(['apps/desktop/src/main/new.test.mjs'], [...linuxOnly, 'desktop_windows'].sort(), { text })
    ),
    selects(
      ['src/runtime/new.test.mjs'],
      ['desktop', 'desktop_sources', 'desktop_tests', 'desktop_windows', 'runtime'],
      {
        text: "skip: process.platform !== 'win32'",
      }
    ),
    selects(['scripts/new.test.mjs'], ['desktop_computer', 'desktop_windows', 'runtime'], {
      text: "skip: process.platform !== 'win32'",
    }),
    ...['apps/desktop/src/renderer/use-composer-focus.ts', 'apps/desktop/src/renderer/test-helpers.mjs'].map((path) =>
      selects(
        [path, 'apps/desktop/src/renderer/composer-auto-focus.test.mjs'],
        [...linuxOnly, 'desktop_sources', 'desktop_windows'].sort()
      )
    ),
  ]);
});

// A test invocation of a workflow: a line of a step's `run` that starts a test runner (not a comment line).
const TEST_COMMAND =
  /(?:^|[\s;&|(])(?:npm (?:run )?test(?::\w+)?(?=\s|$)|node (?:\.\.\/)*scripts\/test\.mjs|node (?:\.\.\/)*scripts\/ci\/node-test\.mjs|node (?:\.\.\/)*scripts\/ci\/node-runner\.mjs|node (?:\.\.\/)*scripts\/ci\/run-receipt\.mjs|node (?:\.\.\/)*scripts\/ci\/run-nextest\.mjs|cargo test(?=\s)|python3? -m unittest)/;
const receiptNames = (text) => [...text.matchAll(/receipts\/([\w.-]+)\.json/gi)].map((hit) => hit[1]);

function invocationsOf(job) {
  const found = [];
  for (const step of stepsOf(job)) {
    for (const raw of String(step.run ?? '').split('\n')) {
      const line = raw.trim();
      if (line && !line.startsWith('#') && TEST_COMMAND.test(line)) found.push({ step, line });
    }
  }
  return found;
}

for (const label of ['release-gate.yml', 'desktop-package.yml']) {
  const workflow = label === 'release-gate.yml' ? gate : parse(read(`.github/workflows/${label}`));
  test(`${label}: every test invocation leaves its own receipt and a later check of its job names it`, () => {
    for (const [name, job] of Object.entries(workflow.jobs)) {
      const declared = [];
      // a receipt name belongs to one invocation: an inline one to its command line, one in a step's env to that step
      const owner = new Map();
      for (const { step, line } of invocationsOf(job)) {
        const inline = /MIXDOG_RECEIPT="?\$RECEIPTS\/([\w.-]+)\.json/.exec(line)?.[1];
        const fromEnv = receiptNames(step.env?.MIXDOG_RECEIPT ?? '')[0];
        assert.ok(inline || fromEnv, `${name}: "${line}" leaves no receipt (MIXDOG_RECEIPT)`);
        // a cargo or unittest run is not a Node runner: only the wrapper reads its output into a receipt
        if (/cargo test|unittest/.test(line))
          assert.match(
            line,
            /run-receipt\.mjs unittest /,
            `${name}: "${line}" must run through scripts/ci/run-receipt.mjs`
          );
        const id = inline ? line : `step ${stepsOf(job).indexOf(step)}`;
        const receipt = inline ?? fromEnv;
        assert.ok(
          owner.get(receipt) === undefined || owner.get(receipt) === id,
          `${name}: receipt ${receipt} is shared by two invocations`
        );
        owner.set(receipt, id);
        declared.push({ name: receipt, step });
      }
      if (declared.length === 0) continue;
      // core-tests (and core-build-linux, which runs the core-tests leg itself when it tests in place), core-entry, core-pg and
      // the Windows hand-off of core-list leave one receipt per partition or profile whose skips are the reconciliation's (the
      // ignore dispositions of the unfiltered listing include tests a profile leg runs, which need no exception): `complete`
      // reconciles them, there is no per-job skip check to name them in
      if (/^core-(tests-|entry$|pg|list-|build-linux$)/.test(name)) continue;
      const checks = stepsOf(job).filter((step) => /check-skips\.mjs receipts/.test(step.run ?? ''));
      assert.ok(checks.length > 0, `${name}: no check-skips.mjs receipts step`);
      const checked = new Set(
        checks.flatMap((step) => [
          ...receiptNames(step.run ?? ''),
          ...(/\$MIXDOG_RECEIPT/.test(step.run ?? '') ? receiptNames(step.env?.MIXDOG_RECEIPT ?? '') : []),
        ])
      );
      for (const { name: receipt } of declared)
        assert.ok(checked.has(receipt), `${name}: receipt ${receipt} is never checked`);
      const lastRun = Math.max(...declared.map(({ step }) => stepsOf(job).indexOf(step)));
      // a check in the step of the last run (desktop-package.yml) follows its command
      assert.ok(
        stepsOf(job).indexOf(checks.at(-1)) >= lastRun,
        `${name}: the receipts are checked before the last test ran`
      );
    }
  });
}

test('desktop-package.yml: the Windows runtime step takes a receipt and no skip at all', () => {
  const steps = Object.values(parse(read('.github/workflows/desktop-package.yml')).jobs).flatMap(stepsOf);
  const step = steps.find((entry) => /computer-native-package/.test(entry.run ?? ''));
  assert.match(step.env.MIXDOG_RECEIPT, /receipts\/windows-runtime\.json$/);
  assert.match(step.run, /check-skips\.mjs receipts --strict "\$MIXDOG_RECEIPT"/);
});

test('release-gate.yml: every system lists its archive unfiltered for the reconciliation, the reader scan is advisory, and every standalone Rust lane has a check', () => {
  const rust = stepsOf(gate.jobs['core-list-linux']).find(
    (step) => step.name === 'List the archive (unfiltered, and per profile that runs ignored tests)'
  );
  // Linux lists its archive in a job of its own; macOS and Windows list in the single job that builds.
  assert.equal(rust.if, undefined);
  assert.equal(rust.env.OS, '${{ matrix.os }}');
  assert.equal(gate.jobs['core-list-macos'], undefined, 'macOS listing is folded into core-tests-macos');
  const list = gate.jobs['core-list-linux'];
  assert.deepEqual(needsOf(list), ['changes', 'core-build-linux']);
  assert.equal(list.if, gate.jobs['core-tests-linux'].if);
  assert.ok(needsOf(gate.jobs.complete).includes('core-list-linux'));
  assert.equal(gate.jobs['core-list-windows'], undefined, 'Windows listing is folded into core-tests-windows');
  const winSteps = stepsOf(gate.jobs['core-tests-windows']);
  const winList = winSteps.findIndex((step) => step.id === 'ignored-audit');
  const winUpload = winSteps.findIndex(
    (step) => step.uses?.startsWith('actions/upload-artifact@') && /rust-lists/.test(step.with.name)
  );
  assert.ok(winList >= 0 && winUpload > winList);
  assert.equal(winSteps[winUpload].with.name, 'rust-lists-${{ env.GATE_KEY }}-${{ matrix.os }}');
  assert.match(winSteps[winList].run, /printf '\{"leg":"%s","sha":"%s"\}\\n' "windows\/core-list\/1of1"/);
  assert.match(winSteps[winList].run, /--message-format json > rust-lists\/all\.json/);
  const macSteps = stepsOf(gate.jobs['core-tests-macos']);
  const macListIndex = macSteps.findIndex((step) => step.id === 'ignored-audit');
  const macList = macSteps[macListIndex];
  const macUploadIndex = macSteps.findIndex(
    (step) => step.uses?.startsWith('actions/upload-artifact@') && /rust-lists/.test(step.with.name)
  );
  assert.ok(macListIndex >= 0 && macUploadIndex > macListIndex);
  assert.equal(macSteps[macUploadIndex].if, macList.if);
  assert.equal(macSteps[macUploadIndex].with.name, 'rust-lists-${{ env.GATE_KEY }}-macos');
  assert.match(macList.run, /printf '\{"leg":"%s","sha":"%s"\}\\n' "macos\/core-list\/1of1"/);
  assert.match(macList.run, /for profile in pg services-pg/);
  assert.match(macList.run, /--profile "\$profile" --run-ignored only --message-format json/);
  assert.doesNotMatch(
    JSON.stringify(gate.jobs['core-tests-macos']),
    /check-skips\.mjs rust/,
    'a listing that matches a profile credits nothing'
  );
  assert.ok(needsOf(gate.jobs.complete).includes('core-tests-macos'));
  assert.deepEqual(
    pgProfiles()
      .map(({ profile }) => profile)
      .sort(),
    ['pg', 'services-pg'],
    'the listings loop over the profiles the selector hands out'
  );
  assert.match(rust.run, /for profile in pg services-pg/);
  assert.match(rust.run, /--profile "\$profile" --run-ignored only --message-format json/);
  assert.doesNotMatch(
    JSON.stringify(gate.jobs['core-list-linux']),
    /check-skips\.mjs rust/,
    'a listing that matches a profile credits nothing'
  );
  const upload = stepsOf(gate.jobs['core-list-linux']).find(
    (step) => step.uses?.startsWith('actions/upload-artifact@') && /rust-lists/.test(step.with.name)
  );
  assert.equal(upload.with.name, 'rust-lists-${{ env.GATE_KEY }}-${{ matrix.os }}');
  // the entry scenarios the audit lists are run by core-entry, from the Linux archive, against the daemon the same run built,
  // with the audit's filter
  const entry = stepsOf(gate.jobs['core-entry']);
  const run = entry.find(
    (step) => step.name === 'Run the interactive entry scenarios (the terminal interface and --plain, without Node)'
  );
  const fetched = entry.filter((step) => step.uses?.startsWith('actions/download-artifact@'));
  assert.deepEqual(
    fetched.map((step) => step.with.name),
    ['mixdogd-dev-${{ env.GATE_KEY }}']
  );
  assert.ok(fetched.every((step) => entry.indexOf(step) < entry.indexOf(run)));
  assert.equal(gate.jobs['core-entry'].env.MIXDOG_LEG, 'linux/core-entry/1of1');
  assert.equal(run.env.MIXDOG_SLOT, 'entry');
  assert.equal(gate.jobs['core-entry'].if, "needs.changes.outputs.core_entry == 'true'");
  for (const text of [rust.run, run.run])
    assert.match(text, /package\(mixdog-entry\) & binary\(node_free\) & not test\(\/\^exec_\/\)'/);
  // the hand-off scenarios (and the execs, which a terminal program hands to its mixdogd) run on every system from its own archive
  // with a built mixdogd beside mixdog (Linux: the daemon core-entry downloads; macOS and Windows: the full gate's archive holds
  // mixdog-cli's), each the `handoff` profile of its variant, listed with the run's filter
  const plan = JSON.parse(read('scripts/ci/coverage/plan.json'));
  const handoffSet = String.raw`package\(mixdog-entry\) & \(binary\(handoff\) \| \(binary\(node_free\) & test\(\/\^exec_\/\)\)\)`;
  const handoffFilter = new RegExp(`-E '${handoffSet}' -- --run-ignored only --no-tests=fail`);
  const extracted =
    /--binaries-metadata core-extract\/target\/nextest\/binaries-metadata\.json --cargo-metadata core-extract\/target\/nextest\/cargo-metadata\.json\s*\\\s*--target-dir-remap core-extract\/target --workspace-remap native\/core/;
  assert.match(run.run, extracted);
  const builtHere =
    /--binaries-metadata "\$target_dir\/nextest\/binaries-metadata\.json" --cargo-metadata "\$target_dir\/nextest\/cargo-metadata\.json"/;
  for (const [os, job, leg, source] of [
    ['linux', 'core-entry', 'linux/core-entry/1of1', extracted],
    ['macos', 'core-tests-macos', 'macos/core-tests/1of1', builtHere],
    ['windows', 'core-tests-windows', 'windows/core-tests/1of1', builtHere],
  ]) {
    const handoff = stepsOf(gate.jobs[job]).find((step) => step.env?.MIXDOG_SLOT === 'handoff');
    assert.match(handoff?.run ?? '', handoffFilter, os);
    assert.match(handoff.run, source, os);
    assert.equal(gate.jobs[job].env.MIXDOG_LEG, leg, os);
    const variant = plan.rust.variants.find((entry) => entry.name === os);
    assert.deepEqual(variant.profileLegs.handoff, [`${leg}#handoff`], os);
  }
  assert.match(
    stepsOf(gate.jobs['core-entry']).find((step) => step.id === 'handoff').run,
    /MIXDOGD_BIN="\$PWD\/native-dev\/mixdogd"/
  );
  for (const text of [rust.run, macList.run])
    assert.match(
      text,
      new RegExp(
        `--run-ignored only -E '${handoffSet}' --message-format json > "?(\\$RUNNER_TEMP/)?rust-lists/handoff\\.json`
      )
    );
  const readers = stepsOf(gate.jobs.checks).find((step) => /check-clean-checkout\.mjs --readers/.test(step.run ?? ''));
  assert.equal(readers['continue-on-error'], true, 'the reader scan is advice, like the silent-return scan');
  const silent = stepsOf(gate.jobs.checks).find((step) => /scan-silent-returns/.test(step.run ?? ''));
  assert.equal(silent['continue-on-error'], true);
  // every standalone Rust and script lane checks its receipts
  for (const job of [
    'computer-backend',
    'spawn',
    'patch',
    'graph',
    'secure-desktop',
    'window',
    'mobile-scripts',
    'core-real',
    'core-real-dev',
  ]) {
    assert.ok(
      invocationsOf(gate.jobs[job]).length > 0 &&
        stepsOf(gate.jobs[job]).some((step) => /check-skips\.mjs receipts/.test(step.run ?? '')),
      `${job} has a receipt check`
    );
    assert.ok(gate.jobs[job].env?.MIXDOG_LEG, `${job} sets MIXDOG_LEG for its receipt envelope`);
  }
});

test('Linux root delegates protocol-client fast tests only when the packages job is required', () => {
  const planner = stepsOf(gate.jobs.changes).find((step) => step.id === 'shards');
  const selection = planner.env.PROTOCOL_IN_PACKAGES.slice(4, -3).replaceAll(
    'steps.paths.outputs.',
    'needs.changes.outputs.'
  );
  assert.equal(selection, gate.jobs.packages.if);
  const root = stepsOf(gate.jobs.runtime).find((step) => step.env?.EXCLUDED_PATH);
  const client = stepsOf(gate.jobs.packages).find((step) => step.name === "Run the client's suite");
  assert.equal(root.env.EXCLUDED_PATH, '${{ needs.changes.outputs.runtime_excluded_path }}');
  assert.match(root.run, /--exclude-path "\$EXCLUDED_PATH"/);
  assert.equal(client.run, `npm test -- ${PROTOCOL_CLIENT_TEST_PATH}/`);
});

// A local move can still be unstaged. Scan the same sources Cargo reads, including the new side of the move.
let sources;
function sourcePaths() {
  if (sources) return sources;
  const files = (...flags) =>
    execFileSync('git', ['ls-files', '-z', ...flags], { cwd: ROOT, encoding: 'utf8', maxBuffer: 1 << 28 })
      .split('\0')
      .filter(Boolean);
  const deleted = new Set(files('--deleted'));
  sources = files('--cached', '--others', '--exclude-standard').filter((file) => !deleted.has(file));
  return sources;
}

test('the store keys hold every path outside the crates that a compiled source, include or build script reads', () => {
  const rootPath = fileURLToPath(ROOT);
  const paths = sourcePaths();
  const crates = workspace();
  const owner = (path) =>
    crates.filter((crate) => path.startsWith(`${crate.dir}/`)).sort((a, b) => b.dir.length - a.dir.length)[0];
  const sites = outsideReads(paths, read).filter((site) => site.path !== undefined);
  const underTest = (path, crate) => /^(tests|benches|examples)\//.test(path.slice(crate.dir.length + 1));
  for (const [store, packages] of Object.entries(STORES)) {
    const { built, inputs } = storeInputs({ root: rootPath, crates, paths, packages });
    const keyed = new Set(inputs.map((index) => paths[index]));
    const under = (read) => paths.filter((path) => path === read || path.startsWith(`${read}/`));
    for (const site of sites) {
      const crate = owner(site.file);
      if (!crate || !built.has(crate.name) || underTest(site.file, crate)) continue;
      if (owner(site.path)) continue;
      for (const path of under(site.path))
        assert.ok(keyed.has(path), `${store}: ${site.file}:${site.line} reads ${path}, missing from its key`);
    }
    for (const name of built) {
      const crate = crates.find((candidate) => candidate.name === name);
      const script = `${crate.dir}/build.rs`;
      if (!paths.includes(script)) continue;
      assert.ok(keyed.has(script), `${store}: ${script} is missing from its key`);
      for (const path of buildScriptReads(read(script), crate.dir))
        for (const file of paths.filter((tracked) => tracked === path || tracked.startsWith(`${path}/`)))
          assert.ok(keyed.has(file), `${store}: ${script} reads ${file}, missing from its key`);
    }
    // the four tools the core builds from outside its workspace (crates/mixdog-<tool>, `cargo metadata` does not list them)
    if (store !== 'relay')
      for (const tool of ['spawn', 'patch', 'graph', 'secure-desktop'])
        for (const path of paths.filter((file) => file.startsWith(`native/mixdog-${tool}/`)))
          assert.ok(keyed.has(path), `${store}: ${path} is linked into mixdogd and missing from its key`);
    assert.ok(
      ['native/core/Cargo.lock', 'rust-toolchain.toml'].every((path) => keyed.has(path)),
      store
    );
    assert.ok(
      !paths.some((path) => /^scripts\/ci\//.test(path) && keyed.has(path)),
      `${store}: no CI script is a key input`
    );
  }
});

test('the core inputs cover every path outside native/core that a tracked core source reads', () => {
  assert.deepEqual(inputProblems(sourcePaths(), read), []);
  // a crate that starts reading a file outside the declared set fails here, by each way the scan resolves a path
  const crate = 'native/core/crates/mixdog-new';
  const sources = {
    [`${crate}/Cargo.toml`]: '',
    [`${crate}/src/lib.rs`]: 'const A: &str = include_str!("../../../../../apps/web/a.txt");',
    [`${crate}/tests/b.rs`]:
      'fn b() { std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../docs/b.md"); }\n' +
      'fn c() { std::path::Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().nth(4).unwrap().join("design"); }\n' +
      '#[path = "../../../../../vendor/d.rs"] mod d;\nconst E: &[u8] = mixdog_testkit::fixture_bytes!("../../../../LICENSE");\n' +
      'fn f() { let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().nth(4).unwrap(); }',
    // every form an include path takes: concat! of the manifest directory, across lines, cfg_attr(path), a run-time concat!
    [`${crate}/src/catalog.rs`]:
      'const C: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../../../apps/web/catalog.json"));\n' +
      'const D: &str = include_str!(\n    concat!(\n        env!("CARGO_MANIFEST_DIR"),\n        "/../../../../apps/web/split.json",\n    )\n);\n' +
      '#[cfg_attr(windows, path = "../../../../../apps/web/win.rs")]\nmod w;\n' +
      'fn r() { std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../../../../apps/web/run.bin")).unwrap(); }\n' +
      // an include the scan cannot name is a reach all the same, never none
      'const P: &str = "x";\nconst U: &str = include_str!(P);\n' +
      // a comment and a string name nothing
      '// include_str!("../../../../../apps/web/comment.txt")\nconst S: &str = "include_str!(\\"../../../../../apps/web/string.txt\\")";\n' +
      // every delimiter a macro call takes, and an attribute spread over lines
      'const B: &str = include_str!["../../../../../apps/web/bracket.txt"];\n' +
      'const R: &str = include_str!{ concat![env!("CARGO_MANIFEST_DIR"), "/../../../../apps/web/brace.txt"] };\n' +
      '#[cfg_attr(\n    windows,\n    path = "../../../../../apps/web/spread.rs"\n)]\nmod spread;\n' +
      'const Q: &str = include_bytes![P];\n',
  };
  const problems = inputProblems(Object.keys(sources), (path) => sources[path]);
  for (const wanted of [
    /reads apps\/web\/a\.txt/,
    /reads docs\/b\.md/,
    /tests\/b\.rs:2 reads design,/,
    /reads vendor\/d\.rs/,
    /reads LICENSE/,
    /tests\/b\.rs:5 reaches the repository root/,
    /catalog\.rs:1 reads apps\/web\/catalog\.json/,
    /catalog\.rs:2 reads apps\/web\/split\.json/,
    /catalog\.rs:8 reads apps\/web\/win\.rs/,
    /catalog\.rs:10 reads apps\/web\/run\.bin/,
    /catalog\.rs:12 reaches an include path the scan cannot resolve/,
    /catalog\.rs:15 reads apps\/web\/bracket\.txt/,
    /catalog\.rs:16 reads apps\/web\/brace\.txt/,
    /catalog\.rs:17 reads apps\/web\/spread\.rs/,
    /catalog\.rs:22 reaches an include path the scan cannot resolve/,
  ])
    assert.ok(
      problems.some((problem) => wanted.test(problem)),
      `${wanted} in ${problems.join('; ')}`
    );
  assert.ok(!problems.some((problem) => /comment\.txt|string\.txt/.test(problem)), problems.join('; '));
  // the daemon's embedded catalogs and browser-engine's approval classification corpus are core inputs
  assert.ok(isCoreInput('apps/desktop/src/shared/native-ui-catalogs.json'));
  assert.ok(isCoreInput('apps/desktop/src/main/browser/fixtures/approval-classification.json'));
  // and a reach to the repository root is accepted only with what it reads reviewed, inside the declared set
  assert.ok(
    isCoreInput('src/runtime/agent/x.json') &&
      isCoreInput('native/core/Cargo.lock') &&
      !isCoreInput('apps/desktop/src/x.ts')
  );
});

test('every crate that reads an input INPUT_READERS names is listed for it', () => {
  assert.deepEqual(readerProblems(sourcePaths(), read), []);
  assert.match(
    runOf(gate.jobs.checks),
    /\.\.\.readerProblems\(tracked, read\)/,
    'a push of core sources alone is checked too'
  );
  const dir = (name) => `native/core/crates/${name}`;
  const sources = {
    'src/data/a.json': '',
    'src/run.mjs': "import { b } from '../lib/b.mjs';\n",
    'lib/b.mjs': '',
    ...Object.fromEntries(
      ['embeds', 'tests-it', 'starts', 'shares', 'walks'].map((name) => [
        `${dir(name)}/Cargo.toml`,
        `[package]\nname = "${name}"\n`,
      ])
    ),
    [`${dir('embeds')}/src/lib.rs`]: 'const A: &str = include_str!("../../../../../src/data/a.json");\n',
    [`${dir('tests-it')}/src/lib.rs`]:
      '#[cfg(test)]\nmod tests {\n    const A: &str = include_str!("../../../../../src/data/a.json");\n}\n',
    [`${dir('starts')}/tests/it.rs`]:
      'fn m() { std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../src/run.mjs"); }\n',
    // compiles a test source of another crate, which reads the file from there
    [`${dir('shares')}/tests/it.rs`]: '#[path = "../../starts/tests/it.rs"]\nmod it;\n',
    [`${dir('walks')}/tests/it.rs`]:
      'fn w() { std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../src/data"); }\n',
  };
  const problems = (entries) => readerProblems(Object.keys(sources), (path) => sources[path], entries).sort();
  const complete = [
    { inputs: /^src\/data\//, product: ['embeds'], tests: ['tests-it', 'walks'] },
    { inputs: /^lib\//, tests: ['shares', 'starts'] },
  ];
  assert.deepEqual(problems(complete), []);
  assert.deepEqual(
    problems([
      { inputs: /^src\/data\//, tests: ['embeds'] },
      { inputs: /^lib\//, tests: ['walks'] },
    ]),
    [
      'INPUT_READERS /^lib\\// lists walks, which reads none of it: remove it',
      `${dir('embeds')}/src/lib.rs: the build of embeds reads src/data/a.json: list it as a product reader`,
      `${dir('starts')}/tests/it.rs: shares reads lib/b.mjs: list it as a reader`,
      `${dir('starts')}/tests/it.rs: starts reads lib/b.mjs: list it as a reader`,
      `${dir('tests-it')}/src/lib.rs: tests-it reads src/data/a.json: list it as a reader`,
      `${dir('walks')}/tests/it.rs: walks reads src/data/a.json: list it as a reader`,
    ]
  );
});

test('every test that starts a program of another package is listed with it, and every lane builds the package list of the selection', () => {
  assert.deepEqual(programProblems(sourcePaths(), read), []);
  assert.match(
    runOf(gate.jobs.checks),
    /\.\.\.programProblems\(tracked, read\)/,
    'a push of core sources alone is checked too'
  );
  for (const job of ['core-build-linux', 'core-tests-macos', 'core-tests-windows']) {
    const builds = stepsOf(gate.jobs[job]).filter((step) =>
      /cargo nextest (archive|list) --manifest-path/.test(step.run ?? '')
    );
    assert.ok(builds.length, `${job}: its build`);
    for (const step of builds) {
      const output = job === 'core-build-linux' ? 'core_build_args' : 'core_system_build_args';
      assert.equal(step.env.ARCHIVE_ARGS, `\${{ needs.changes.outputs.${output} }}`, job);
      assert.match(step.run, /--tests \$ARCHIVE_ARGS/, job);
    }
  }
  const dir = (name) => `native/core/crates/${name}`;
  const manifest = (name, more = '') => `[package]\nname = "${name}"\n${more}`;
  const beside = (name) =>
    `fn p() { let exe = std::env::current_exe().unwrap(); exe.parent().and_then(Path::parent).unwrap().join("${name}"); }\n`;
  const sources = {
    [`${dir('server')}/Cargo.toml`]: manifest('server', '[[bin]]\nname = "serverd"\n[[test]]\nname = "it"\n'),
    [`${dir('server')}/tests/it.rs`]: 'fn own() { bin_exe!("serverd"); }\n',
    [`${dir('bare')}/Cargo.toml`]: manifest('bare'),
    [`${dir('bare')}/src/main.rs`]: 'fn main() {}\n',
    [`${dir('ui')}/Cargo.toml`]: manifest('ui'),
    [`${dir('ui')}/tests/it.rs`]: beside('serverd.exe'),
    [`${dir('ui')}/src/lib.rs`]: '#[cfg(test)]\nmod tests {\n    fn s() { Command::new("bare"); }\n}\n',
    [`${dir('ui')}/src/find.rs`]: beside('serverd'),
    [`${dir('any')}/Cargo.toml`]: manifest('any'),
    [`${dir('any')}/tests/it.rs`]: beside('unnamed'),
  };
  const source = (path) => {
    assert.ok(path in sources, path);
    return sources[path];
  };
  const problems = (listed) => programProblems(Object.keys(sources), source, listed).sort();
  assert.deepEqual(problems({}), [
    `${dir('any')}/tests/it.rs looks for a program beside the test: list it in TEST_PROGRAMS with the packages that build it`,
    `${dir('ui')}/src/lib.rs looks for a program of bare: list it in TEST_PROGRAMS with the packages that build it`,
    `${dir('ui')}/tests/it.rs looks for a program of server: list it in TEST_PROGRAMS with the packages that build it`,
  ]);
  assert.deepEqual(
    problems({
      [`${dir('any')}/tests/it.rs`]: { packages: [] },
      [`${dir('ui')}/src/lib.rs`]: { packages: ['bare'] },
      [`${dir('ui')}/tests/it.rs`]: { packages: [] },
      [`${dir('server')}/tests/it.rs`]: { packages: [] },
    }),
    [
      `TEST_PROGRAMS names ${dir('server')}/tests/it.rs, which looks for no program: remove it`,
      `TEST_PROGRAMS ${dir('ui')}/src/lib.rs: bare has no [[test]], so no build of it holds its program`,
    ]
  );
});

test('release-gate.yml: the core runs on Linux for a pull request, on three systems in the full gate, which every call is', () => {
  assert.equal(gate.on.schedule, undefined, 'the daily run is a manual full gate that daily-gate.yml starts');
  assert.equal(gate.on.workflow_dispatch.inputs.full_gate.type, 'boolean');
  assert.equal(
    gate.jobs.changes.outputs.full,
    "${{ inputs.ref != '' && steps.proof.outputs.proven != 'true' && 'true' || steps.paths.outputs.full }}"
  );
  const core = stepsOf(gate.jobs.changes).find((step) => step.id === 'core');
  assert.equal(
    core.env.FULL,
    "${{ (inputs.ref != '' && steps.proof.outputs.proven != 'true') || steps.paths.outputs.full == 'true' }}"
  );
  // only the full gate builds every crate whatever changed
  assert.match(core.run, /if \[\[ "\$FULL" == true \]\]; then args\+=\(--all\); fi\n/);
  assert.doesNotMatch(core.run, /--push/);
  // a full run requires every job: a skipped macOS or Windows job fails `complete`, so no release passes a Linux-only gate
  assert.equal(runGate('false', 'skipped'), true);
  const script = stepsOf(gate.jobs.complete)[0].run;
  assert.match(script, /if \[\[ "\$FULL" == true \|\| "\$2" == true \]\]; then\s+\[\[ "\$3" == success \]\]/);
  for (const job of ['core-tests-macos', 'core-tests-windows', 'core-real', 'core-lint'])
    assert.match(script, new RegExp(`gate ${job} `), job);
});

test('release-gate.yml: a program of unchanged inputs is taken from a store keyed by them and built only on a miss', () => {
  const readOnly = gate.on.workflow_dispatch.inputs.read_only_program_cache;
  assert.equal(readOnly.type, 'boolean');
  assert.equal(readOnly.default, false);
  for (const job of Object.values(gate.jobs)) {
    for (const step of stepsOf(job)) {
      const savesProgram =
        step.uses?.startsWith('actions/cache/save@') && /steps\.(?:dev-)?store\.|store_key_/.test(step.with.key);
      assert.equal(!!step.if?.includes('inputs.read_only_program_cache'), !!savesProgram, step.name);
      if (savesProgram) assert.match(step.if, /&& !inputs\.read_only_program_cache$/);
    }
  }
  const outputs = gate.jobs.changes.outputs;
  for (const [job, store, keyed, builds] of [
    [
      'mixdogd-linux',
      'store_key_mixdogd_dev',
      /^mixdogd-dev-\$\{\{ matrix\.os \}\}-/,
      /Build the mixdogd the desktop replays drive/,
    ],
    [
      'mixdogd-windows',
      'store_key_mixdogd_dev',
      /^mixdogd-dev-\$\{\{ matrix\.os \}\}-/,
      /Build the mixdogd the desktop replays drive/,
    ],
    [
      'core-real',
      'store_key_mixdogd',
      /^mixdogd-release-\$\{\{ matrix\.os \}\}-\$\{\{ runner\.arch \}\}-shipping-/,
      /Build mixdogd as it ships/,
    ],
    ['relay-rust', 'store_key_relay', /^relay-release-linux-/, /Build the relay/],
  ]) {
    assert.equal(outputs[store], `\${{ steps.core.outputs.${store} }}`, store);
    const steps = stepsOf(gate.jobs[job]);
    const restore = steps.findIndex((step) => step.id === 'store');
    assert.ok(steps[restore].uses.startsWith('actions/cache/restore@'), job);
    assert.match(steps[restore].with.key, keyed, job);
    assert.ok(steps[restore].with.key.endsWith(`\${{ needs.changes.outputs.${store} }}`), job);
    // the store is read before any compile, and every compile of the program waits for a miss
    const compiles = steps.filter((step) => builds.test(step.name ?? ''));
    assert.ok(compiles.length > 0, job);
    for (const step of compiles) {
      assert.ok(steps.indexOf(step) > restore, `${job}: ${step.name}`);
      assert.match(step.if, /steps\.store\.outputs\.cache-hit != 'true'/, `${job}: ${step.name}`);
    }
    const save = steps.find(
      (step) =>
        step.uses?.startsWith('actions/cache/save@') && step.with.key === '${{ steps.store.outputs.cache-primary-key }}'
    );
    assert.match(save.if, /steps\.store\.outputs\.cache-hit != 'true'/, job);
    assert.equal(save.with.path, steps[restore].with.path, job);
  }
  // Each store key hashes its build spec (core-select.mjs STORE_BUILDS): every build that saves under it is that spec.
  // Flags that select what the build is take part in the spec; the rest change no program. Any other flag fails.
  const NEUTRAL_FLAGS = new Set(['--locked', '--timings']);
  const cargoBuildOf = (run) => {
    const line = run.split('\n').find((text) => /\bcargo build\b/.test(text));
    const tokens = line
      .slice(line.indexOf('cargo build') + 'cargo build'.length)
      .trim()
      .split(/\s+/);
    const built = { packages: [], bins: [], profile: 'dev', features: [], target: 'host' };
    for (let at = 0; at < tokens.length; at++) {
      const token = tokens[at];
      if (token === '-p') built.packages.push(tokens[++at]);
      else if (token === '--bin') built.bins.push(tokens[++at]);
      else if (token === '--release') built.profile = 'release';
      else if (token === '--profile') built.profile = tokens[++at];
      else if (token === '--target') built.target = tokens[++at];
      else if (token === '--manifest-path') at++;
      else if (token === '--features') {
        const value = tokens[++at];
        built.features =
          value === '"$features"' ? run.match(/^features=(\S+)$/m)[1].split(',') : value.split(',').filter(Boolean);
      } else assert.ok(NEUTRAL_FLAGS.has(token), `cargo build flag ${token} is not modelled in STORE_BUILDS: ${line}`);
    }
    return built;
  };
  const BUILD_ENV = /RUSTFLAGS|RUSTC_WRAPPER|CARGO_PROFILE_/;
  const builds = [
    ['mixdogd-linux', /Build the mixdogd the desktop replays drive/, 'mixdogd_dev'],
    ['mixdogd-windows', /Build the mixdogd the desktop replays drive/, 'mixdogd_dev'],
    ['core-real', /^Build mixdogd as it ships$/, 'mixdogd'],
    ['core-real', /^Build mixdogd \(dev, non-shipping\)$/, 'mixdogd_nonshipping'],
    ['relay-rust', /^Build the relay as it ships$/, 'relay'],
  ];
  assert.deepEqual(
    [...new Set(builds.map(([, , store]) => store))].sort(),
    Object.keys(STORE_BUILDS).sort(),
    'every store has its build checked'
  );
  for (const [job, named, store] of builds) {
    const spec = STORE_BUILDS[store];
    const steps = stepsOf(gate.jobs[job]);
    const at = steps.findIndex((step) => named.test(step.name ?? ''));
    assert.ok(at >= 0, `${job}: ${named}`);
    const built = cargoBuildOf(steps[at].run);
    assert.deepEqual(built.packages, spec.packages, `${job} ${store}: packages`);
    assert.deepEqual(built.bins, spec.bins, `${job} ${store}: bins`);
    assert.equal(built.profile, spec.profile, `${job} ${store}: profile`);
    assert.deepEqual(built.features, spec.features, `${job} ${store}: features`);
    assert.equal(built.target, spec.target, `${job} ${store}: target`);
    const selfHosted = steps[at].run.match(/^if \[\[ "\$RUNNER_ENV" == self-hosted \]\]; then features\+=,(\S+); fi$/m);
    assert.deepEqual(
      selfHosted ? selfHosted[1].split(',') : [],
      job === 'mixdogd-windows' ? spec.windowsSelfHostedFeatures : [],
      `${job} ${store}: self-hosted features`
    );
    const flags = [gate.env, gate.jobs[job].env, steps[at].env, steps[at].run].map((value) =>
      JSON.stringify(value ?? '')
    );
    for (const text of flags) assert.doesNotMatch(text, BUILD_ENV, `${job} ${store}: rustflags`);
    // what an earlier step of the job leaves in $GITHUB_ENV reaches the build too
    for (const step of steps.slice(0, at).filter((earlier) => /GITHUB_ENV/.test(earlier.run ?? '')))
      assert.doesNotMatch(step.run, BUILD_ENV, `${job} ${store}: ${step.name} writes build flags to $GITHUB_ENV`);
    assert.equal(spec.rustflags, '', `${job} ${store}: rustflags`);
    const wrapper = steps.findIndex((step) => step.uses === './.github/actions/rustc-threads');
    assert.equal(wrapper >= 0 && wrapper < at ? 'rustc-threads' : 'none', spec.wrapper, `${job} ${store}: wrapper`);
  }
  // The development mixdogd gets its controls as the selected mixdog-cli's own feature: `mixdog-cli/dev-controls` reaches only
  // mixdog-cli's dev-dependency on itself, and the mixdogd of run 46145354382 was built without them. The store key names them.
  for (const job of ['mixdogd-linux', 'mixdogd-windows']) {
    const steps = stepsOf(gate.jobs[job]);
    const build = steps.find((step) => /Build the mixdogd the desktop replays drive/.test(step.name ?? ''));
    if (job === 'mixdogd-windows') {
      // On the PC, the protocol crates' `codegen` as the test build of core-tests (windows) has it, so the two builds share
      // library units in the compile cache; a hosted runner builds dev-controls alone.
      assert.match(build.run, /^features=dev-controls$/m, job);
      assert.match(
        build.run,
        /^if \[\[ "\$RUNNER_ENV" == self-hosted \]\]; then features\+=,mixdog-protocol\/codegen,mixdog-app-protocol\/codegen; fi$/m,
        job
      );
      assert.equal(build.env.RUNNER_ENV, '${{ runner.environment }}', job);
      assert.match(build.run, /-p mixdog-cli --bin mixdogd .*--features "\$features"\s/, job);
    } else assert.match(build.run, /-p mixdog-cli --bin mixdogd .*--features dev-controls\s/, job);
    assert.doesNotMatch(build.run, /mixdog-cli\/dev-controls/, job);
    assert.match(steps.find((step) => step.id === 'store').with.key, /-dev-controls-\$\{\{ needs\.changes/, job);
    const proof = steps.find((step) => step.id === 'dev-inputs');
    const save = steps.find((step) => step.with?.key === '${{ steps.store.outputs.cache-primary-key }}');
    assert.ok(steps.indexOf(build) < steps.indexOf(proof) && steps.indexOf(proof) < steps.indexOf(save), job);
    assert.match(proof.run, /dev-store\.mjs dev-controls/);
    assert.match(save.if, /steps\.dev-inputs\.outputs\.cacheable == 'true'/);
    // The PC writes no entry of its own: the boot job saves its programs for every hosted runner.
    if (job === 'mixdogd-windows') assert.match(save.if, /^runner\.environment == 'github-hosted' && /);
  }
  // mixdogd-windows separates its store key by active cache compression flavor (zstd vs gzip), and changes queries
  // only zstd entries so a gzip entry written by self-hosted mixdog-pc2 never routes mixdogd-windows to a cold hosted miss.
  const winDaemonSteps = stepsOf(gate.jobs['mixdogd-windows']);
  const winCompressionIdx = winDaemonSteps.findIndex((step) => step.id === 'store-compression');
  const winStoreIdx = winDaemonSteps.findIndex((step) => step.id === 'store');
  assert.ok(
    winCompressionIdx >= 0 && winCompressionIdx < winStoreIdx,
    'mixdogd-windows detects compression before restore'
  );
  assert.match(winDaemonSteps[winCompressionIdx].run, /command -v zstd >\/dev\/null 2>&1/);
  assert.match(winDaemonSteps[winCompressionIdx].run, /flavor=zstd/);
  assert.match(winDaemonSteps[winCompressionIdx].run, /flavor=gzip/);
  assert.equal(
    winDaemonSteps[winStoreIdx].with.key,
    'mixdogd-dev-${{ matrix.os }}-${{ runner.arch }}-${{ steps.store-compression.outputs.flavor }}-dev-controls-${{ needs.changes.outputs.store_key_mixdogd_dev }}'
  );
  const listing = stepsOf(gate.jobs.changes).find((step) => step.id === 'core').run;
  assert.match(listing, /caches\?key=mixdogd-dev-windows-X64-zstd-dev-controls-&/);
  // a stored program is reused, never a reason to skip the checks run on it: the key names the binary's inputs, not the checks
  for (const job of ['core-real', 'core-real-dev']) assert.doesNotMatch(gate.jobs[job].if, /stored/, job);
  const realSteps = stepsOf(gate.jobs['core-real']);
  const shipSave = realSteps.find((step) => step.with?.key === '${{ steps.store.outputs.cache-primary-key }}');
  assert.match(shipSave.if, /steps\.ship-inputs\.outputs\.cacheable == 'true'/);
  assert.match(realSteps.find((step) => step.id === 'ship-inputs').run, /dev-store\.mjs shipping/);
  assert.equal(
    stepsOf(gate.jobs['mixdogd-linux']).find((step) => step.id === 'store-compression'),
    undefined,
    'mixdogd-linux stays clean without compression-flavor routing'
  );
  // the dependency entry is written by a build of every crate only, never by a push's selection
  for (const step of stepsOf(gate.jobs['core-build-linux']).filter((s) =>
    /in the cache|Save the compiled dependencies/.test(s.name ?? '')
  ))
    assert.match(step.if, /needs\.changes\.outputs\.core_scope == 'all'/, step.name);
});

test('release-gate.yml: the core builds compile the workspace crates with the parallel front end, through a wrapper of their own', () => {
  const steps = stepsOf(gate.jobs['core-build-linux']);
  const wrapper = steps.findIndex((step) => step.uses === './.github/actions/rustc-threads');
  const toolchain = steps.findIndex((step) => step.uses?.startsWith('dtolnay/rust-toolchain@'));
  const compile = steps.findIndex((step) => /cargo nextest archive/.test(step.run ?? ''));
  assert.ok(toolchain < wrapper && wrapper < compile && steps[wrapper].if === undefined);
  // the test archive, development daemons, and core-real's non-shipping dev build alone: no program a release ships goes
  // through it, in this gate or any other workflow
  for (const name of ['mixdogd-linux', 'mixdogd-windows']) {
    const daemon = stepsOf(gate.jobs[name]);
    const at = daemon.findIndex((step) => step.uses === './.github/actions/rustc-threads');
    assert.ok(
      daemon.findIndex((step) => step.uses?.startsWith('dtolnay/rust-toolchain@')) < at &&
        at < daemon.findIndex((step) => /cargo build/.test(step.run ?? '')) &&
        daemon[at].if === "steps.store.outputs.cache-hit != 'true'",
      name
    );
  }
  const coreRealSteps = stepsOf(gate.jobs['core-real']);
  const coreRealWrapper = coreRealSteps.findIndex((step) => step.uses === './.github/actions/rustc-threads');
  const coreRealShip = coreRealSteps.findIndex((step) => step.name === 'Build mixdogd as it ships');
  const coreRealDev = coreRealSteps.findIndex((step) => step.name === 'Build mixdogd (dev, non-shipping)');
  const coreRealDevStore = coreRealSteps.findIndex((step) => step.id === 'dev-store');
  const coreRealDevSave = coreRealSteps.findIndex(
    (step) =>
      step.uses?.startsWith('actions/cache/save@') &&
      step.with.key === '${{ steps.dev-store.outputs.cache-primary-key }}'
  );
  assert.ok(
    coreRealDevStore >= 0 &&
      coreRealShip < coreRealWrapper &&
      coreRealWrapper < coreRealDev &&
      coreRealDev < coreRealDevSave,
    'core-real rustc-threads and dev-store only surround the non-shipping dev build, strictly after the shipping build'
  );
  assert.equal(
    gate.jobs.changes.outputs.store_key_mixdogd_nonshipping,
    '${{ steps.core.outputs.store_key_mixdogd_nonshipping }}'
  );
  assert.match(
    coreRealSteps[coreRealDevStore].with.key,
    /^mixdogd-dev-\$\{\{ matrix\.os \}\}-\$\{\{ runner\.arch \}\}-nonshipping-\$\{\{ needs\.changes\.outputs\.store_key_mixdogd_nonshipping \}\}$/
  );
  const proof = coreRealSteps.findIndex((step) => step.id === 'dev-inputs');
  assert.ok(coreRealDev < proof && proof < coreRealDevSave);
  assert.match(coreRealSteps[proof].run, /dev-store\.mjs nonshipping/);
  assert.match(coreRealSteps[coreRealDevSave].if, /steps\.dev-inputs\.outputs\.cacheable == 'true'/);
  for (const idx of [coreRealWrapper, coreRealDev, coreRealDevSave]) {
    assert.match(coreRealSteps[idx].if, /env\.SHIPPING != 'true'/);
    assert.match(coreRealSteps[idx].if, /env\.SHIPPED_BUILD != 'true'/);
    assert.match(coreRealSteps[idx].if, /steps\.dev-store\.outputs\.cache-hit != 'true'/);
  }
  assert.match(coreRealSteps[coreRealDev].run, /printf 'RUSTC_WORKSPACE_WRAPPER=\\n' >> "\$GITHUB_ENV"/);
  for (const [name, job] of Object.entries(gate.jobs)) {
    if (!/^(core-build-|core-tests-(macos|windows)$|mixdogd-(linux|windows)|core-real$)/.test(name))
      assert.doesNotMatch(JSON.stringify(job), /rustc-threads|RUSTC_BOOTSTRAP|-Zthreads/, name);
    if (!/^(core-build-|core-tests-(macos|windows)$|mixdogd-(linux|windows)|core-lint$|core-real$)/.test(name))
      assert.doesNotMatch(JSON.stringify(job), /RUSTC_WORKSPACE_WRAPPER/, name);
  }
  for (const file of readdirSync(new URL('.github/workflows/', ROOT)).filter((name) => name !== 'release-gate.yml'))
    assert.doesNotMatch(read(`.github/workflows/${file}`), /rustc-threads|RUSTC_BOOTSTRAP/, file);
  // every run that builds an archive compiles the same selection on plain stable, on each system the archive is for,
  // with clippy-dispatch.rs linting the daemon graph in the same pass when the selection holds the daemon
  const lint = gate.jobs['core-lint'];
  assert.equal(lint.if, gate.jobs['core-build-linux'].if.replace('core_build', 'core'));
  assert.equal(lint.strategy.matrix, '${{ fromJSON(needs.changes.outputs.lint_matrix) }}');
  const plain = stepsOf(lint).find((step) => step.name === "Compile the archive's crates on plain stable");
  assert.match(
    plain.run,
    /cargo check --color never --manifest-path Cargo\.toml --locked --keep-going --all-targets \$ARCHIVE_ARGS "\$\{features\[@\]\}"/
  );
  // no separate cargo clippy pass that compiles the daemon graph a second time
  assert.doesNotMatch(runOf(lint), /\bcargo clippy\b/);
  // the one selection `changes` resolved, which the archive builds too
  const archive = steps[compile];
  assert.deepEqual(archive.env, {
    ARCHIVE_ARGS: '${{ needs.changes.outputs.core_build_args }}',
    FEATURES: '${{ needs.changes.outputs.core_build_features }}',
  });
  assert.deepEqual(plain.env, {
    ARCHIVE_ARGS: '${{ needs.changes.outputs.core_build_args }}',
    FEATURES: '${{ needs.changes.outputs.core_build_features }}',
    CORE_DAEMON: '${{ needs.changes.outputs.core_daemon }}',
  });
  assert.equal(plain.if, undefined);
  // A hosted runner keeps the workspace crates that passed a main run's check, keyed by the lint stamp, and puts them back with
  // their sources' checked times before the compile (scripts/ci/lint-check-cache.mjs; behaviour in its own test).
  const lintSteps = stepsOf(lint);
  const at = (predicate) => lintSteps.findIndex(predicate);
  const unitsRestore = lintSteps[at((step) => step.id === 'units')];
  const hosted = "runner.environment == 'github-hosted'";
  assert.equal(unitsRestore.if, hosted);
  assert.ok(unitsRestore.uses.startsWith('actions/cache/restore@'));
  const unitsPrefix =
    'core-lint-units-${{ matrix.os }}-${{ runner.arch }}-${{ steps.rust-pin.outputs.version }}-${{ steps.lint-stamp.outputs.stamp }}-';
  assert.equal(unitsRestore.with.key, `${unitsPrefix}\${{ inputs.ref || github.sha }}`);
  assert.equal(unitsRestore.with['restore-keys'].trim(), unitsPrefix);
  const putBack = at((step) => /lint-check-cache\.mjs restore /.test(step.run ?? ''));
  assert.equal(lintSteps[putBack].if, hosted);
  assert.match(
    lintSteps[putBack].run,
    /--target native\/core\/target --profile debug --stash "\$RUNNER_TEMP\/core-lint-units"/
  );
  assert.ok(at((step) => step.id === 'lint-stamp') < at((step) => step.id === 'units'));
  assert.ok(at((step) => step.id === 'deps') < putBack && at((step) => step.id === 'units') < putBack);
  assert.ok(putBack < lintSteps.indexOf(plain), 'the crates are back before the compile');
  assert.match(
    plain.run,
    /"\$\{features\[@\]\}" \\\n\s+--message-format json-render-diagnostics > "\$RUNNER_TEMP\/core-lint-messages\.jsonl"/
  );
  const stashAt = at((step) => step.id === 'units-stash');
  assert.match(
    lintSteps[stashAt].run,
    /lint-check-cache\.mjs stash --target native\/core\/target --profile debug --stash "\$RUNNER_TEMP\/core-lint-units" --messages "\$RUNNER_TEMP\/core-lint-messages\.jsonl" --warnings "\$RUNNER_TEMP\/clippy-warnings\.log" --manifest-path native\/core\/Cargo\.toml --features "\$FEATURES"$/
  );
  // the kept set is the graph of the check's own features, on the platform the check compiles for (no --target: the host)
  assert.equal(lintSteps[stashAt].env.FEATURES, plain.env.FEATURES);
  assert.doesNotMatch(plain.run, /--target\b/);
  assert.match(
    lintSteps[stashAt].if,
    /^always\(\) && !cancelled\(\) && steps\.compile\.outputs\.ended == 'true' && runner\.environment == 'github-hosted' && github\.ref == 'refs\/heads\/main' && inputs\.gate != 'release' && needs\.changes\.outputs\.core_scope == 'all'$/
  );
  const unitsSave = lintSteps[stashAt + 1];
  assert.ok(unitsSave.uses.startsWith('actions/cache/save@'));
  assert.equal(unitsSave.with.key, '${{ steps.units.outputs.cache-primary-key }}');
  assert.equal(unitsSave.with.path, unitsRestore.with.path);
  assert.match(
    unitsSave.if,
    /^always\(\) && !cancelled\(\) && steps\.units-stash\.outputs\.save == 'true' && steps\.units\.outputs\.cache-hit != 'true' /
  );
  assert.ok(lintSteps.indexOf(plain) < stashAt);
  assert.ok(
    stashAt < at((step) => /prune-core-target\.mjs/.test(step.run ?? '')),
    'kept before the dependencies are pruned'
  );
  assert.equal(gate.jobs.changes.outputs.core_daemon, "${{ steps.core.outputs.core_daemon || 'false' }}");
  // Behaviour check on core-lint's shell script: failing or empty `clippy-graph.mjs` / `rustup which clippy-driver`
  // must fail the step before cargo check runs (never silently lose clippy via `export VAR="$(...)"` exit-status masking).
  // Wrapper routing, plain-stable enforcement, warning detection and exit codes are tested in clippy-dispatch.test.mjs.
  const lintDir = mkdtempSync(join(tmpdir(), 'core-lint-guard-'));
  try {
    const slash = (p) => p.replaceAll('\\', '/');
    const binDir = join(lintDir, 'bin');
    mkdirSync(binDir, { recursive: true });
    mkdirSync(join(lintDir, 'native/core'), { recursive: true });
    mkdirSync(join(lintDir, 'scripts/ci'), { recursive: true });
    const cargoLog = join(lintDir, 'cargo.called');
    const stub = (name, body) => writeFileSync(join(binDir, name), `#!/bin/sh\n${body}\n`, { mode: 0o755 });
    stub('rustc', 'exit 0');
    stub('cargo', `echo called >> "${slash(cargoLog)}"\nexit 0`);
    stub('rustup', 'if [ "$FAKE_RUSTUP_FAIL" = 1 ]; then exit 1; fi\nprintf "%s\\n" "$FAKE_CLIPPY_DRIVER"');
    stub('node', 'if [ "$FAKE_GRAPH_FAIL" = 1 ]; then exit 1; fi\nprintf "%s\\n" "$FAKE_GRAPH_OUT"');
    const scriptPath = join(lintDir, 'lint.sh');
    writeFileSync(scriptPath, plain.run);
    const runLintGuard = (extraEnv) => {
      rmSync(cargoLog, { force: true });
      const res = spawnSync(bashPath(), [slash(scriptPath)], {
        cwd: lintDir,
        encoding: 'utf8',
        env: {
          ...process.env,
          PATH: `${binDir}${process.platform === 'win32' ? ';' : ':'}${process.env.PATH}`,
          GITHUB_WORKSPACE: slash(lintDir),
          RUNNER_TEMP: slash(lintDir),
          GITHUB_OUTPUT: slash(join(lintDir, 'compile.output')),
          RUNNER_OS: 'Linux',
          ARCHIVE_ARGS: '--workspace',
          FEATURES: '',
          CORE_DAEMON: 'true',
          FAKE_RUSTUP_FAIL: '0',
          FAKE_CLIPPY_DRIVER: '/fake/clippy-driver',
          FAKE_GRAPH_FAIL: '0',
          FAKE_GRAPH_OUT: 'crate-a,crate-b',
          ...extraEnv,
        },
      });
      return { status: res.status, cargoCalled: existsSync(cargoLog) };
    };
    for (const [label, extra] of [
      ['failing clippy-graph.mjs', { FAKE_GRAPH_FAIL: '1' }],
      ['empty clippy-graph.mjs output', { FAKE_GRAPH_OUT: '' }],
      ['failing rustup which clippy-driver', { FAKE_RUSTUP_FAIL: '1' }],
      ['empty rustup which clippy-driver output', { FAKE_CLIPPY_DRIVER: '' }],
    ]) {
      const outcome = runLintGuard(extra);
      assert.notEqual(outcome.status, 0, `${label} must fail the step`);
      assert.equal(outcome.cargoCalled, false, `${label} must stop before cargo check`);
    }
    const ok = runLintGuard({});
    assert.equal(ok.status, 0, 'valid clippy-driver and graph proceed to cargo check');
    assert.equal(ok.cargoCalled, true);

    // Incremental lint stamp: clean runs when .lint-passed is absent or mismatched, skips clean when stamp matches. A check
    // that ended writes .lint-passed, after a warning only once the crate that had it is cleaned; one that was cut off never.
    const cleanStep = stepsOf(lint).find(
      (step) =>
        step.name === "Keep only the third-party dependencies in the kept build folder (the project's own machine)"
    );
    assert.ok(cleanStep, 'core-lint has the conditional workspace clean step');
    const stampStep = stepsOf(lint).find((step) => step.id === 'lint-stamp');
    assert.equal(stampStep.if, undefined, 'every runner resolves the lint stamp (the hosted entry is keyed by it)');
    assert.ok(stepsOf(lint).indexOf(stampStep) < stepsOf(lint).indexOf(cleanStep));
    const cleanScriptPath = join(lintDir, 'clean.sh');
    writeFileSync(cleanScriptPath, cleanStep.run);
    const stampScriptPath = join(lintDir, 'stamp.sh');
    writeFileSync(stampScriptPath, stampStep.run);
    const targetDir = join(lintDir, 'kept-target');
    const cleanLog = join(lintDir, 'clean.called');
    const ghEnv = join(lintDir, 'github.env');
    const ghOutput = join(lintDir, 'github.output');
    mkdirSync(targetDir, { recursive: true });
    writeFileSync(join(lintDir, 'native/core/clippy.toml'), 'msrv = "1.80"\n');
    writeFileSync(join(lintDir, 'native/core/Cargo.toml'), '[workspace]\n');
    writeFileSync(join(lintDir, 'scripts/ci/clippy-dispatch.rs'), 'fn main() {}\n');
    stub(
      'cargo',
      `if [ "$1" = metadata ]; then echo '{"packages":[{"name":"crate-a"}]}'; exit 0; fi
if [ "$1" = clean ]; then echo "$*" >> "${slash(cleanLog)}"; exit \${FAKE_CLEAN_EXIT:-0}; fi
if [ -n "$FAKE_CARGO_EXIT" ]; then exit "$FAKE_CARGO_EXIT"; fi
if [ "$FAKE_CLIPPY_WARN" = 1 ]; then echo "crate-a (crate_a)" >> "$MIXDOG_CLIPPY_WARNINGS_FILE"; fi
echo called >> "${slash(cargoLog)}"
exit 0`
    );
    stub(
      'rustc',
      'if [ "$1" = --version ]; then echo "rustc 1.99.0"; exit 0; fi\nfor a in "$@"; do if [ "$prev" = -o ]; then printf "#!/bin/sh\\nexit 0\\n" > "$a"; chmod +x "$a"; fi; prev="$a"; done\nexit 0'
    );
    stub('clippy-driver', 'echo "clippy 0.1.99"');
    stub('rustup', `printf "%s\\n" "${slash(join(binDir, 'clippy-driver'))}"`);
    const realNode = process.execPath;
    stub(
      'node',
      `if [ "$1" = scripts/ci/clippy-graph.mjs ]; then printf "%s\\n" "crate-a,crate-b"; exit 0; fi\nexec "${slash(realNode)}" "$@"`
    );
    const runCleanStep = (daemon = 'true') => {
      rmSync(cleanLog, { force: true });
      writeFileSync(ghEnv, '');
      writeFileSync(ghOutput, '');
      const env = {
        ...process.env,
        PATH: `${binDir}${process.platform === 'win32' ? ';' : ':'}${process.env.PATH}`,
        GITHUB_ENV: slash(ghEnv),
        GITHUB_OUTPUT: slash(ghOutput),
        CORE_DAEMON: daemon,
      };
      const stamped = spawnSync(bashPath(), [slash(stampScriptPath)], { cwd: lintDir, encoding: 'utf8', env });
      assert.equal(stamped.status, 0, `stamp step failed: ${stamped.stderr}`);
      const envLine = readFileSync(ghEnv, 'utf8')
        .split(/\r?\n/)
        .find((l) => l.startsWith('MIXDOG_LINT_STAMP='));
      assert.ok(envLine, 'the stamp step exports MIXDOG_LINT_STAMP');
      const stamp = envLine.slice('MIXDOG_LINT_STAMP='.length);
      assert.ok(readFileSync(ghOutput, 'utf8').split(/\r?\n/).includes(`stamp=${stamp}`), 'and outputs it');
      const res = spawnSync(bashPath(), [slash(cleanScriptPath)], {
        cwd: lintDir,
        encoding: 'utf8',
        env: { ...env, CARGO_TARGET_DIR: slash(targetDir), MIXDOG_LINT_STAMP: stamp },
      });
      assert.equal(res.status, 0, `clean step failed: ${res.stderr}`);
      return { cleaned: existsSync(cleanLog), stamp };
    };
    const compileOutput = join(lintDir, 'compile.output');
    const runPlainWithStamp = (stamp, extra = {}) => {
      writeFileSync(compileOutput, '');
      return spawnSync(bashPath(), [slash(scriptPath)], {
        cwd: lintDir,
        encoding: 'utf8',
        env: {
          ...process.env,
          PATH: `${binDir}${process.platform === 'win32' ? ';' : ':'}${process.env.PATH}`,
          GITHUB_WORKSPACE: slash(lintDir),
          RUNNER_TEMP: slash(lintDir),
          GITHUB_OUTPUT: slash(compileOutput),
          RUNNER_OS: 'Linux',
          CARGO_TARGET_DIR: slash(targetDir),
          MIXDOG_LINT_STAMP: stamp,
          ARCHIVE_ARGS: '--workspace',
          FEATURES: '',
          CORE_DAEMON: 'true',
          ...extra,
        },
      });
    };
    // 1. Cold target (no .lint-passed): must clean.
    const first = runCleanStep();
    assert.equal(first.cleaned, true, 'missing .lint-passed must trigger cargo clean');
    const passed = join(targetDir, '.lint-passed');
    // 2. A check cut off by a signal, and a clean that failed, fail and leave no .lint-passed: the next run cleans all.
    assert.equal(runPlainWithStamp(first.stamp, { FAKE_CARGO_EXIT: '143' }).status, 143);
    assert.equal(readFileSync(compileOutput, 'utf8'), '', 'a check that did not end reports nothing');
    assert.equal(existsSync(passed), false, 'a check that did not end must not write .lint-passed');
    assert.notEqual(runPlainWithStamp(first.stamp, { FAKE_CLIPPY_WARN: '1', FAKE_CLEAN_EXIT: '1' }).status, 0);
    assert.equal(existsSync(passed), false, 'a warned crate left in the folder must not be vouched for');
    assert.equal(runCleanStep().cleaned, true, 'the next run cleans every workspace crate');
    // The entry of a key is never written again: a check with an error writes one of its own, once, and only one without an
    // error the entry a later run takes as an exact hit.
    assert.equal(plain.id, 'compile');
    for (const name of ['Keep only the third-party dependencies in the cache', 'Save the checked dependencies'])
      assert.match(
        stepsOf(lint).find((step) => step.name === name).if,
        /^always\(\) && !cancelled\(\) && .* && steps\.compile\.outputs\.ended == 'true' && \(steps\.compile\.outputs\.checked == 'true' \|\| !endsWith\(steps\.deps\.outputs\.cache-matched-key, format\('\{0\}-ended', steps\.cargo-key\.outputs\.key\)\)\)$/,
        name
      );
    // 3. A finding fails the step and keeps the crates without one: after a warning its crate alone is cleaned.
    rmSync(cleanLog, { force: true });
    assert.notEqual(runPlainWithStamp(first.stamp, { FAKE_CLIPPY_WARN: '1' }).status, 0);
    assert.equal(readFileSync(cleanLog, 'utf8').trim(), 'clean --locked -p crate-a');
    assert.equal(readFileSync(compileOutput, 'utf8'), 'checked=true\nended=true\n');
    assert.equal(readFileSync(passed, 'utf8'), first.stamp);
    rmSync(cleanLog, { force: true });
    assert.equal(runPlainWithStamp(first.stamp, { FAKE_CARGO_EXIT: '101' }).status, 101);
    assert.equal(existsSync(cleanLog), false, 'cargo finds no result of a crate with an error fresh');
    assert.equal(readFileSync(compileOutput, 'utf8'), 'ended=true\n', 'an error may leave a dependency unchecked');
    const afterWarn = runCleanStep();
    assert.equal(afterWarn.cleaned, false, 'the next run keeps the crates that passed');
    // 4. Clean zero-warning pass writes .lint-passed.
    assert.equal(runPlainWithStamp(afterWarn.stamp).status, 0);
    assert.equal(readFileSync(join(targetDir, '.lint-passed'), 'utf8'), afterWarn.stamp);
    // A check without the daemon compiles units of its own (no wrapper): it neither cleans, nor voids, nor writes the stamp.
    for (const exit of ['', '101', '143']) {
      const partial = runCleanStep('false');
      assert.equal(partial.cleaned, false);
      const ended = runPlainWithStamp(partial.stamp, { CORE_DAEMON: 'false', FAKE_CARGO_EXIT: exit });
      assert.equal(ended.status, Number(exit), ended.stderr);
      assert.equal(readFileSync(passed, 'utf8'), afterWarn.stamp);
    }
    // 5. Next run with unchanged inputs skips cargo clean (and removes .lint-passed before cargo check).
    const second = runCleanStep();
    assert.equal(second.cleaned, false, 'matching .lint-passed must skip cargo clean');
    assert.equal(existsSync(join(targetDir, '.lint-passed')), false, '.lint-passed is removed before cargo check');
    // 6. Changing root clippy.toml or adding a per-crate clippy.toml invalidates the stamp and forces clean.
    assert.equal(runPlainWithStamp(second.stamp).status, 0);
    writeFileSync(join(lintDir, 'native/core/clippy.toml'), 'msrv = "1.81"\n');
    const afterConfigChange = runCleanStep();
    assert.equal(afterConfigChange.cleaned, true, 'root clippy.toml change must invalidate stamp and trigger clean');
    assert.equal(runPlainWithStamp(afterConfigChange.stamp).status, 0);
    mkdirSync(join(lintDir, 'native/core/crates/crate-a'), { recursive: true });
    writeFileSync(join(lintDir, 'native/core/crates/crate-a/clippy.toml'), 'disallowed-methods = []\n');
    const afterCrateConfig = runCleanStep();
    assert.equal(afterCrateConfig.cleaned, true, 'new per-crate clippy.toml must invalidate stamp and trigger clean');
    // 7. Of the workspace manifest only its lint tables count: cargo rebuilds what any other edit changes.
    assert.equal(runPlainWithStamp(afterCrateConfig.stamp).status, 0);
    writeFileSync(join(lintDir, 'native/core/Cargo.toml'), '[workspace]\nmembers = ["crates/*"]\n');
    const afterManifest = runCleanStep();
    assert.equal(afterManifest.cleaned, false, 'a manifest edit outside [workspace.lints] keeps the workspace crates');
    assert.equal(runPlainWithStamp(afterManifest.stamp).status, 0);
    writeFileSync(
      join(lintDir, 'native/core/Cargo.toml'),
      '[workspace]\nmembers = ["crates/*"]\n\n[workspace.lints.clippy]\ndbg_macro = "deny"\n'
    );
    assert.equal(runCleanStep().cleaned, true, 'a [workspace.lints] edit must invalidate stamp and trigger clean');
  } finally {
    rmSync(lintDir, { recursive: true, force: true });
  }
  // the manifests' test features are checked once, on Linux, after the toolchain and before the compiles
  const drift = lintSteps.find((step) => /check-test-feature-drift\.mjs/.test(step.run ?? ''));
  assert.equal(drift.if, "matrix.os == 'linux'");
  assert.ok(
    lintSteps.findIndex((step) => step.uses?.startsWith('dtolnay/rust-toolchain@')) < lintSteps.indexOf(drift) &&
      lintSteps.indexOf(drift) < lintSteps.indexOf(plain)
  );
  const action = parse(read('.github/actions/rustc-threads/action.yml'));
  assert.match(action.runs.steps[0].run, /RUSTC_WORKSPACE_WRAPPER=/);
  assert.doesNotMatch(JSON.stringify(action), /RUSTC_BOOTSTRAP|RUSTFLAGS/, 'no flag or bootstrap for the whole build');
  // the unstable flag and RUSTC_BOOTSTRAP go to the one compiler process, never to a build script's probe, and a compiler crash
  // compiles again without them: the wrapper, built from its source, runs a compiler that logs what it is given
  const wrapperDir = mkdtempSync(join(tmpdir(), 'rustc-threads-'));
  try {
    const wrapper = join(wrapperDir, process.platform === 'win32' ? 'rustc-threads.exe' : 'rustc-threads');
    execFileSync(
      'rustc',
      ['--edition', '2021', '-o', wrapper, fileURLToPath(new URL('scripts/ci/rustc-threads.rs', ROOT))],
      {
        cwd: wrapperDir,
        stdio: 'pipe',
        env: { ...process.env, RUSTUP_TOOLCHAIN: process.env.RUSTUP_TOOLCHAIN ?? 'stable' },
      }
    );
    const log = join(wrapperDir, 'calls');
    const compiler = join(wrapperDir, 'compiler.mjs');
    writeFileSync(
      compiler,
      `import { appendFileSync } from 'node:fs';\nconst args = process.argv.slice(2);\nappendFileSync(${JSON.stringify(log)}, JSON.stringify({ args, bootstrap: process.env.RUSTC_BOOTSTRAP ?? null }) + '\\n');\nprocess.exit(process.env.CRASH && args.some((arg) => arg.startsWith('-Zthreads')) ? 101 : 0);\n`
    );
    const compile = (env = {}, kind = []) => {
      writeFileSync(log, '');
      const { RUSTC_BOOTSTRAP, CARGO_CFG_TARGET_OS, MIXDOG_RUSTC_THREADS, GITHUB_STEP_SUMMARY, ...base } = process.env;
      const run = spawnSync(wrapper, [process.execPath, compiler, '--crate-name', 'a', ...kind], {
        env: { ...base, ...env },
        encoding: 'utf8',
      });
      const calls = readFileSync(log, 'utf8').trim().split('\n').filter(Boolean);
      return { status: run.status, calls: calls.map((line) => JSON.parse(line)) };
    };
    const flagged = { args: ['--crate-name', 'a', '-Zthreads=4'], bootstrap: '1' };
    const plain = { args: ['--crate-name', 'a'], bootstrap: null };
    assert.deepEqual(compile(), { status: 0, calls: [flagged] });
    assert.deepEqual(
      compile({ CARGO_CFG_TARGET_OS: 'linux' }),
      { status: 0, calls: [plain] },
      'a probe compiles plain'
    );
    assert.deepEqual(compile({ CRASH: '1' }), { status: 0, calls: [flagged, plain] }, 'a crash compiles again plain');
    // on Linux, whose test archive travels, the programs carry no symbol table; a library is linked by no one here
    const strip = process.platform === 'linux' ? ['-C', 'strip=symbols'] : [];
    for (const kind of [['--test'], ['--crate-type', 'bin']])
      assert.deepEqual(compile({}, kind).calls[0].args, ['--crate-name', 'a', ...kind, ...strip, '-Zthreads=4']);
    assert.deepEqual(compile({}, ['--crate-type', 'lib']).calls[0].args, [
      '--crate-name',
      'a',
      '--crate-type',
      'lib',
      '-Zthreads=4',
    ]);
  } finally {
    rmSync(wrapperDir, { recursive: true, force: true });
  }
});

test('release-gate.yml: two runners of one Mac never keep core-real in the same build folder', () => {
  const step = stepsOf(gate.jobs['core-real']).find((entry) => entry.name?.startsWith('Keep the build folder outside'));
  const script = `${step.run.replaceAll('${{ matrix.os }}', 'macos').replaceAll(/\$\{\{[^}]*\}\}/g, '')}\ncat "$GITHUB_ENV"`;
  const folder = (runner) => {
    const run = spawnSync(bashPath(), ['-c', `GITHUB_ENV=$(mktemp)\n${script}\nrm "$GITHUB_ENV"`], {
      encoding: 'utf8',
      env: { ...process.env, RUNNER_OS: 'macOS', RUNNER_NAME: runner, MIXDOG_BUILD_ROOT: '/kept' },
    });
    assert.equal(run.status, 0, run.stderr);
    return run.stdout.trim();
  };
  // the folders already warm: the gate runner's, and the one the releases filled from mixdog-m4-build2
  assert.equal(folder('mixdog-m4-gate'), 'CARGO_TARGET_DIR=/kept/mixdog-core-real-build/target-macos');
  assert.equal(folder('mixdog-m4-build2'), 'CARGO_TARGET_DIR=/kept/mixdog-core-real-build/target-macos-release');
});

test('.github/actions/rustc-threads shares one wrapper path across self-hosted Windows runners, publishes atomically, and preserves hosted/Unix paths', async () => {
  const action = parse(read('.github/actions/rustc-threads/action.yml'));
  const dir = mkdtempSync(join(tmpdir(), 'rustc-threads-action-'));
  const slash = (p) => p.replaceAll('\\', '/');
  try {
    const bin = join(dir, 'bin');
    const workspace = join(dir, 'ws');
    const buildRoot = join(dir, 'build-root');
    const runnerTemp = join(dir, 'runner-temp');
    mkdirSync(bin, { recursive: true });
    mkdirSync(join(workspace, 'scripts/ci'), { recursive: true });
    mkdirSync(buildRoot, { recursive: true });
    mkdirSync(runnerTemp, { recursive: true });
    writeFileSync(join(workspace, 'scripts/ci/rustc-threads.rs'), 'fn main() {}\n');
    const compileLog = join(dir, 'compiles.log');
    writeFileSync(
      join(bin, 'rustc'),
      [
        '#!/bin/sh',
        'set -eu',
        'if [ "${1:-}" = "--version" ]; then',
        '  printf "%s\\n" "$FAKE_RUSTC_VERSION"',
        '  exit 0',
        'fi',
        'out=""',
        'while [ $# -gt 0 ]; do',
        '  if [ "$1" = "-o" ]; then out="$2"; shift 2; continue; fi',
        '  shift',
        'done',
        'printf "compile:%s\\n" "$RUNNER_NAME" >> "$COMPILE_LOG"',
        'printf "#!/bin/sh\\necho wrapped-%s\\n" "$FAKE_RUSTC_VERSION" > "$out"',
        'chmod +x "$out"',
      ].join('\n'),
      { mode: 0o755 }
    );
    if (process.platform !== 'win32') {
      writeFileSync(join(bin, 'cygpath'), '#!/bin/sh\nshift\nprintf "%s\\n" "$1"\n', { mode: 0o755 });
    }
    const scriptPath = join(dir, 'action.sh');
    writeFileSync(scriptPath, action.runs.steps[0].run);

    const runAction = (extraEnv) =>
      new Promise((resolve, reject) => {
        const envFile = join(dir, `env-${Math.random().toString(36).slice(2)}`);
        writeFileSync(envFile, '');
        const child = spawn(bashPath(), [slash(scriptPath)], {
          cwd: dir,
          env: {
            ...process.env,
            PATH: `${bin}${process.platform === 'win32' ? ';' : ':'}${process.env.PATH}`,
            GITHUB_WORKSPACE: slash(workspace),
            GITHUB_ENV: slash(envFile),
            RUNNER_TEMP: slash(runnerTemp),
            COMPILE_LOG: slash(compileLog),
            FAKE_RUSTC_VERSION: 'rustc 1.99.1 (abc)',
            ...extraEnv,
          },
          stdio: ['ignore', 'pipe', 'pipe'],
        });
        let stderr = '';
        child.stderr.on('data', (chunk) => {
          stderr += chunk;
        });
        child.on('error', reject);
        child.on('close', (code) => {
          if (code !== 0) return reject(new Error(`action exited ${code}: ${stderr}`));
          const lines = readFileSync(envFile, 'utf8').trim().split(/\r?\n/);
          const match = lines.find((line) => line.startsWith('RUSTC_WORKSPACE_WRAPPER='));
          resolve(match ? match.slice('RUSTC_WORKSPACE_WRAPPER='.length) : '');
        });
      });

    // Two self-hosted Windows runners starting together get the identical wrapper path and publish safely
    const [pc1, pc2] = await Promise.all([
      runAction({ RUNNER_OS: 'Windows', RUNNER_NAME: 'mixdog-pc', MIXDOG_BUILD_ROOT: slash(buildRoot) }),
      runAction({ RUNNER_OS: 'Windows', RUNNER_NAME: 'mixdog-pc2', MIXDOG_BUILD_ROOT: slash(buildRoot) }),
    ]);
    assert.equal(pc1, pc2, 'both Windows self-hosted runners export the exact same RUSTC_WORKSPACE_WRAPPER path');
    assert.doesNotMatch(pc1, /mixdog-pc/, 'wrapper path is not keyed by RUNNER_NAME');
    assert.match(pc1, /\/rustc-threads\/[0-9a-f]{16}\/rustc-threads\.exe$/);
    assert.equal(readFileSync(pc1, 'utf8'), '#!/bin/sh\necho wrapped-rustc 1.99.1 (abc)\n');
    const wrapperDir = dirname(pc1);
    assert.deepEqual(readdirSync(wrapperDir), ['rustc-threads.exe'], 'no leftover temp directory after publish');

    // A subsequent run on the same toolchain+source reuses the published wrapper without recompiling
    const compilesBeforeReuse = readFileSync(compileLog, 'utf8').trim().split(/\r?\n/).length;
    const pc2Again = await runAction({
      RUNNER_OS: 'Windows',
      RUNNER_NAME: 'mixdog-pc2',
      MIXDOG_BUILD_ROOT: slash(buildRoot),
    });
    assert.equal(pc2Again, pc1);
    assert.equal(readFileSync(compileLog, 'utf8').trim().split(/\r?\n/).length, compilesBeforeReuse);

    // A toolchain change gets a distinct key directory without touching the previous wrapper
    const nextToolchain = await runAction({
      RUNNER_OS: 'Windows',
      RUNNER_NAME: 'mixdog-pc',
      MIXDOG_BUILD_ROOT: slash(buildRoot),
      FAKE_RUSTC_VERSION: 'rustc 1.99.2 (def)',
    });
    assert.notEqual(nextToolchain, pc1);
    assert.equal(readFileSync(pc1, 'utf8'), '#!/bin/sh\necho wrapped-rustc 1.99.1 (abc)\n');
    assert.equal(readFileSync(nextToolchain, 'utf8'), '#!/bin/sh\necho wrapped-rustc 1.99.2 (def)\n');

    // Hosted Windows (no MIXDOG_BUILD_ROOT) and Linux/macOS keep using RUNNER_TEMP
    const hostedWin = await runAction({ RUNNER_OS: 'Windows', RUNNER_NAME: 'GitHub Actions 1', MIXDOG_BUILD_ROOT: '' });
    assert.equal(hostedWin, `${slash(runnerTemp)}/rustc-threads.exe`);
    const linux = await runAction({
      RUNNER_OS: 'Linux',
      RUNNER_NAME: 'mixdog-pc-linux',
      MIXDOG_BUILD_ROOT: slash(buildRoot),
    });
    assert.equal(linux, `${slash(runnerTemp)}/rustc-threads`);
    const macos = await runAction({
      RUNNER_OS: 'macOS',
      RUNNER_NAME: 'mixdog-m4-build',
      MIXDOG_BUILD_ROOT: slash(buildRoot),
    });
    assert.equal(macos, `${slash(runnerTemp)}/rustc-threads`);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('release-gate.yml: a push of shared inputs is a full run, any other push selects as a pull request does, and a pull request selects a rename by both of its paths', async () => {
  const paths = stepsOf(gate.jobs.changes).find((step) => step.id === 'paths');
  assert.deepEqual(gate.jobs.changes.permissions, { contents: 'read', actions: 'read' });
  const push = { eventName: 'push' };
  assert.equal(paths.env.FULL_GATE, "${{ github.event_name == 'workflow_dispatch' && inputs.full_gate }}");
  assert.match(paths.run, /if \[\[ "\$FULL_GATE" == true \]\]; then echo "full=true" >> "\$GITHUB_OUTPUT"/);
  const shared = [
    'native/core/Cargo.lock',
    'rust-toolchain.toml',
    '.github/workflows/release-gate.yml',
    '.github/actions/install-nextest/action.yml',
    'scripts/ci/core-select.mjs',
    'native/core/vendor/regress/src/lib.rs',
    'package-lock.json',
    'native/core/crates/mixdog-workspace-hack/Cargo.toml',
    'scripts/cargo-cache-key.mjs',
    'scripts/rust-core/lib/core-session.mjs',
  ];
  const css = ['apps/desktop/src/renderer/app.css'];
  const changed = [];
  await Promise.all([
    // a release commit whose base passed the full gate selects no lane, whatever it changed
    selects(['native/core/Cargo.toml', 'package.json'], [], { ...push, proven: 'true' }),
    ...shared.map(async (path) => assert.ok((await selected([path], push)).includes('full'), path)),
    selects(['docs/notes.md'], [], push),
    // core-real runs a Node test of scripts/rust-core; on its own it selects that job, not the full gate
    selects(['scripts/rust-core/process-tree.test.mjs'], ['core_scripts', 'runtime'], push),
    // a core source the desktop and the root lanes do not read selects neither; what they read selects them
    selects(['native/core/crates/mixdog-services/src/memory/tests/boot.rs'], ['rustfmt'], push),
    ...[
      ['native/core/crates/mixdog-browser-engine/assets/page/fill-ref.js', ['desktop', 'desktop_tests']],
      ['native/core/crates/mixdog-app-protocol/schema/methods.json', ['desktop', 'desktop_tests', 'runtime']],
      ['native/core/crates/mixdog-cli/src/main.rs', ['runtime']],
    ].map(async ([path, lanes]) => {
      const got = await selected([path], push);
      for (const lane of lanes)
        assert.ok(got.includes(lane), `${path} must select ${lane}; selected ${got.join(', ')}`);
    }),
    selected(['apps/desktop/src/renderer/app.tsx'], push).then((renderer) =>
      assert.ok(
        !renderer.includes('full') && renderer.includes('desktop') && !renderer.includes('rustfmt'),
        renderer.join()
      )
    ),
    selects(css, ['desktop', 'desktop_css_only'], push),
    selects(css, ['desktop', 'desktop_css_only'], { eventName: 'pull_request' }),
    selected([], {
      renames: [['native/core/crates/a/tests/moved.rs', 'native/core/crates/b/tests/moved.rs']],
      changedOut: changed,
    }),
  ]);
  assert.deepEqual(changed.sort(), ['native/core/crates/a/tests/moved.rs', 'native/core/crates/b/tests/moved.rs']);
});

test('release-gate.yml: a push selects by everything since the last green commit: what was red, skipped or cancelled runs again', async () => {
  const steps = stepsOf(gate.jobs.changes);
  const at = (find) => steps.findIndex(find);
  const green = steps[at((step) => step.id === 'green')];
  assert.equal(green.if, "github.event_name == 'push'");
  assert.equal(green.run, 'node scripts/ci/last-green.mjs || echo "base=" >> "$GITHUB_OUTPUT"');
  assert.ok(at((step) => step.id === 'green') < at((step) => step.id === 'paths'));
  const paths = steps[at((step) => step.id === 'paths')];
  assert.equal(paths.env.PUSH_BASE, '${{ steps.green.outputs.base }}');
  assert.doesNotMatch(gateText, /github\.event\.before/);
  // the runs a later push may start from say so in a step of their own, a generated release commit's empty run not
  const told = steps.find((step) => step.name === GREEN_STEP);
  assert.equal(told.if, "github.event_name == 'push' && steps.paths.outputs.release_commit != 'true'");

  const push = { eventName: 'push' };
  // Each history: what changed up to the red run, what the next push changed, and what that push runs. The green commit is before
  // both (last-green.test.mjs finds it).
  const histories = {
    // 50754960335 (red core tests on three systems), then 50758600610
    'a red full gate': [['scripts/ci/run-nextest.mjs'], ['native/core/crates/mixdog-scm/src/lib.rs'], ['full']],
    // 52013643351 (red desktop-slow), then 52027721393
    'a red desktop lane': [
      ['apps/desktop/src/renderer/app.tsx'],
      ['apps/relay/lib/x.mjs'],
      ['desktop', 'desktop_tests', 'relay'],
    ],
    // 52689265413 (red core tests on Windows), then 52713470923 and 52719540299
    'a red Windows leg of a full gate': [['.github/workflows/deploy.yml'], ['CHANGELOG.md'], ['full']],
    'a lane skipped behind a failure, or cancelled': [
      ['native/mixdog-graph/src/main.rs'],
      ['docs/notes.md'],
      ['graph', 'runtime'],
    ],
  };
  await Promise.all([
    ...Object.entries(histories).map(async ([name, [before, next, wanted]]) => {
      const got = await selected([...before, ...next], push);
      for (const lane of wanted)
        assert.ok(got.includes(lane), `${name}: ${lane} runs again; selected ${got.join(', ')}`);
    }),
    selected(['docs/notes.md', 'package.json'], { ...push, noBase: true }).then((got) =>
      assert.ok(got.includes('full'), 'without a green commit every check runs')
    ),
  ]);
});

test('release-gate.yml: a push tests the crates of its system-specific changes on macOS and Windows, and the full gate every crate', () => {
  const core = stepsOf(gate.jobs.changes).find((step) => step.id === 'core');
  assert.equal(core.env.BASE, '${{ steps.green.outputs.base }}');
  assert.match(
    core.run,
    /if \[\[ "\$EVENT_NAME" == push && -n "\$BASE" \]\]; then args\+=\(--system-base "\$BASE"\); fi/
  );
  const align = stepsOf(gate.jobs.changes).find((step) => step.id === 'align');
  assert.equal(align.env.FULL, core.env.FULL);
  const full = "needs.changes.outputs.full == 'true'";
  for (const name of ['core-tests-macos', 'core-tests-windows']) {
    const steps = stepsOf(gate.jobs[name]);
    const tests = steps.find((step) => step.id === 'ci');
    assert.equal(tests.env.FILTER, '${{ needs.changes.outputs.core_system_filter }}', name);
    assert.equal(tests.env.NO_TESTS, `\${{ ${full} && 'fail' || 'pass' }}`, name);
    assert.match(tests.run, /-- --no-tests="\$NO_TESTS"$/m, name);
    // the listings, and with them the PostgreSQL profiles and the hand-off, are the reconciliation's: a full gate's alone
    assert.equal(steps.find((step) => step.id === 'ignored-audit').if, full, name);
    assert.match(steps.find((step) => step.id === 'handoff').if, /steps\.ignored-audit\.outcome == 'success'/, name);
    // a build of some crates neither sweeps the kept programs nor writes the dependency cache
    const whole = steps.filter((step) =>
      /in the cache$|Save the compiled dependencies|test programs earlier/.test(step.name ?? '')
    );
    assert.equal(whole.length, 3, name);
    for (const step of whole) assert.ok(step.if.endsWith(` && ${full}`), `${name}: ${step.name}`);
  }
});

test('release-gate.yml: the desktop and root lane patterns cover every core path their tests read, and the gate checks it', async () => {
  const outputs = {};
  await selected(['docs/notes.md'], { outputsOut: outputs });
  const patterns = { DESKTOP_RE: new RegExp(outputs.desktop_re), RUNTIME_RE: new RegExp(outputs.runtime_re) };
  const tracked = execFileSync('git', ['ls-files', '-z'], { cwd: ROOT, encoding: 'utf8', maxBuffer: 1 << 28 })
    .split('\0')
    .filter(Boolean);
  assert.deepEqual(laneReadProblems(tracked, read, patterns), []);
  // an unlisted reader is named: a desktop test, by a string or by join() segments, and a module a root test imports
  const extra = {
    'apps/desktop/src/main/new-reader.test.mjs':
      "readFileSync(new URL('../../../../native/core/crates/mixdog-scm/src/desktop.rs', import.meta.url));\n" +
      "readdirSync(join(root, 'native', 'core', 'crates', 'mixdog-tools', 'src', 'exec'));\n" +
      '// native/core/crates/mixdog-mcp/src/lib.rs is prose\n',
    // resolved as the lanes' loaders resolve them: a side-effect import, an extensionless folder import, a `.js` written
    // for its TypeScript source, require()
    'apps/desktop/scripts/new-reader.test.mjs':
      "import './new-side-effect';\nimport { y } from './new-extless';\nimport { z } from './new-ts-source.js';\n",
    'apps/desktop/scripts/new-side-effect.ts': "readFileSync('native/core/crates/mixdog-cli/src/main.rs');\n",
    'apps/desktop/scripts/new-extless/index.ts': "export const y = 'native/core/crates/mixdog-relay/src/lib.rs';\n",
    'apps/desktop/scripts/new-ts-source.ts': "export const z = 'native/core/crates/mixdog-core-api/src/lib.rs';\n",
    'src/runtime/new-reader.test.mjs':
      "import { x } from './new-reader-lib.mjs';\nconst { w } = require('./new-required.cjs');\n",
    'src/runtime/new-reader-lib.mjs': "export const x = readFileSync('native/core/crates/mixdog-ai/src/lib.rs');\n",
    'src/runtime/new-required.cjs': "exports.w = 'native/core/crates/mixdog-services/src/lib.rs';\n",
  };
  const withExtra = [...tracked, ...Object.keys(extra)];
  const problems = laneReadProblems(withExtra, (path) => extra[path] ?? read(path), patterns);
  assert.deepEqual(problems.map((problem) => problem.split(', and ')[0]).sort(), [
    'apps/desktop/scripts/new-extless/index.ts reads native/core/crates/mixdog-relay/src/lib.rs',
    'apps/desktop/scripts/new-side-effect.ts reads native/core/crates/mixdog-cli/src/main.rs',
    'apps/desktop/scripts/new-ts-source.ts reads native/core/crates/mixdog-core-api/src/lib.rs',
    'apps/desktop/src/main/new-reader.test.mjs reads native/core/crates/mixdog-scm/src/desktop.rs',
    'apps/desktop/src/main/new-reader.test.mjs reads native/core/crates/mixdog-tools/src/exec',
    'src/runtime/new-reader-lib.mjs reads native/core/crates/mixdog-ai/src/lib.rs',
    'src/runtime/new-required.cjs reads native/core/crates/mixdog-services/src/lib.rs',
  ]);
  // the scripts the lanes run through npm count too: the desktop tests' pretest hook and the build's config
  const desktop = laneSources(tracked, read, LANES.DESKTOP_RE);
  for (const file of ['apps/desktop/scripts/build-test-native.mjs', 'apps/desktop/electron.vite.config.ts'])
    assert.ok(desktop.includes(file), file);
  const steps = stepsOf(gate.jobs.checks);
  const check = steps.find((step) => step.run === 'node scripts/ci/lane-core-reads.mjs');
  assert.deepEqual(check.env, {
    DESKTOP_RE: '${{ needs.changes.outputs.desktop_re }}',
    RUNTIME_RE: '${{ needs.changes.outputs.runtime_re }}',
  });
  for (const reader of WHOLE_CORE_READERS)
    assert.ok(
      steps.some((step) => step.run === `node --test ${reader}` && !/desktop_re/.test(step.if ?? '')),
      reader
    );
});

test('release-gate.yml: every file outside the crates that a Rust job runs or reads, with its imports, is a shared input of a push', () => {
  const run = stepsOf(gate.jobs.changes).find((step) => step.id === 'paths').run;
  const shared = new RegExp(/SHARED_RE='([^']+)'/.exec(run)[1]);
  const tracked = execFileSync('git', ['ls-files'], { cwd: fileURLToPath(ROOT), encoding: 'utf8', maxBuffer: 1 << 28 })
    .split('\n')
    .filter(Boolean);
  const known = new Set(tracked);
  const crate = (file) =>
    file.startsWith('native/core/crates/') && !file.startsWith('native/core/crates/mixdog-workspace-hack/');
  const seen = new Set();
  for (const job of Object.entries(gate.jobs).flatMap(([name, job]) => (/^(core|mixdogd)-/.test(name) ? [job] : []))) {
    for (const [, ref] of JSON.stringify(job).matchAll(
      /((?:scripts|\.github|native|benchmarks|apps|packages|src|bin)\/[\w./-]*[\w-])/g
    )) {
      // the core's own folder is a working directory; its files are classified by core-select.mjs
      if (ref === 'native/core') continue;
      for (const file of tracked) if ((file === ref || file.startsWith(`${ref}/`)) && !crate(file)) seen.add(file);
    }
  }
  const queue = [...seen];
  while (queue.length) {
    const file = queue.pop();
    if (!/\.(mjs|js)$/.test(file)) continue;
    for (const [, spec] of read(file).matchAll(/(?:from|import\()\s*['"](\.{1,2}\/[^'"]+)['"]/g)) {
      const target = posix.normalize(posix.join(posix.dirname(file), spec));
      if (known.has(target) && !crate(target) && !seen.has(target)) {
        seen.add(target);
        queue.push(target);
      }
    }
  }
  assert.ok(seen.has('scripts/cargo-cache-key.mjs'));
  assert.deepEqual([...seen].filter((file) => !shared.test(file)).sort(), []);
});

test('release-gate.yml: core-real-dev steps provide every program its smoke resolves (mixdogd and process-tree helper)', () => {
  const job = gate.jobs['core-real-dev'];
  const steps = stepsOf(job);
  const bootIndex = steps.findIndex((step) => /smoke-mixdogd\.mjs/.test(step.run ?? ''));
  const sessionStep = steps.find((step) => /core-session\.test\.mjs/.test(step.run ?? ''));
  assert.ok(bootIndex > 0 && sessionStep, 'core-real-dev runs smoke-mixdogd.mjs and core-session.test.mjs');
  const helper = stepsOf(gate.jobs['core-real']).find((step) => step.name === 'Build the process-tree helper');
  assert.ok(
    steps.slice(0, bootIndex).some((step) => step.run === helper.run),
    'build the same helper before the dev smoke'
  );

  // Index artifacts uploaded by ancestor jobs so download steps materialize the exact file basenames the workflow uploads.
  const ancestorsOf = ancestors(gate.jobs, 'core-real-dev');
  const uploadedFiles = new Map();
  for (const up of ancestorsOf) {
    for (const step of stepsOf(gate.jobs[up])) {
      if (!step.uses?.startsWith('actions/upload-artifact@')) continue;
      const files = String(step.with.path)
        .split(/\r?\n/)
        .map((line) => line.trim())
        .filter(Boolean)
        .map((file) => posix.basename(file.replace(/\$\{\{\s*matrix\.exe\s*\}\}/g, '')));
      uploadedFiles.set(step.with.name, files);
    }
  }

  const dir = mkdtempSync(join(tmpdir(), 'core-real-dev-progs-'));
  const envFile = join(dir, 'github-env');
  writeFileSync(envFile, '');
  const slash = (p) => p.replaceAll('\\', '/');
  try {
    writeFileSync(join(dir, 'rust-toolchain.toml'), read('rust-toolchain.toml'));
    writeFileSync(
      join(dir, 'cargo'),
      `#!/bin/sh
test "$*" = "build --release --locked --manifest-path scripts/rust-core/tree-helper/Cargo.toml" || exit 1
mkdir -p scripts/rust-core/tree-helper/target/release
touch scripts/rust-core/tree-helper/target/release/treerun
`,
      { mode: 0o755 }
    );
    // Replay every download and binary-prep step before the smoke in a clean directory with no prebuilt binaries.
    for (const step of steps.slice(0, bootIndex)) {
      if (step.uses?.startsWith('actions/download-artifact@')) {
        const files = uploadedFiles.get(step.with.name);
        assert.ok(files?.length, `core-real-dev downloads ${step.with.name}, which an ancestor job must upload`);
        const dest = join(dir, step.with.path);
        mkdirSync(dest, { recursive: true });
        for (const base of files) writeFileSync(join(dest, base), '#!/bin/sh\nexit 0\n', { mode: 0o644 });
      } else if (step.run && !/\bnpm ci\b/.test(step.run)) {
        const scriptPath = join(dir, 'prep.sh');
        writeFileSync(scriptPath, step.run);
        execFileSync(bashPath(), [slash(scriptPath)], {
          cwd: dir,
          encoding: 'utf8',
          stdio: 'pipe',
          env: {
            ...process.env,
            PATH: `${dir}${process.platform === 'win32' ? ';' : ':'}${process.env.PATH}`,
            CARGO_TARGET_DIR: '',
            GITHUB_ENV: slash(envFile),
            GITHUB_OUTPUT: slash(join(dir, 'github-output')),
          },
        });
      }
    }

    const exportedEnv = Object.fromEntries(
      readFileSync(envFile, 'utf8')
        .split(/\r?\n/)
        .filter(Boolean)
        .map((line) => {
          const eq = line.indexOf('=');
          return [line.slice(0, eq), line.slice(eq + 1)];
        })
    );

    // 1. Both smoke steps resolve a real materialized `mixdogd` binary.
    const mixdogdArg = /--mixdogd\s+(\S+)/.exec(steps[bootIndex].run)?.[1];
    assert.ok(mixdogdArg, 'smoke-mixdogd.mjs receives --mixdogd');
    assert.equal(existsSync(join(dir, mixdogdArg)), true, `smoke --mixdogd path ${mixdogdArg} is materialized`);
    assert.equal(
      existsSync(join(dir, sessionStep.env.MIXDOGD_BIN)),
      true,
      `core-session MIXDOGD_BIN ${sessionStep.env.MIXDOGD_BIN} is materialized`
    );

    // 2. Real `helperPath()` from scripts/rust-core/lib/process-tree.mjs resolves a materialized `treerun` binary
    //    under the exact env core-real-dev's steps export (and fails if that env were missing).
    const helperModuleUrl = new URL('../rust-core/lib/process-tree.mjs', import.meta.url).href;
    const probe = (extraEnv) =>
      spawnSync(
        process.execPath,
        ['-e', `import(${JSON.stringify(helperModuleUrl)}).then((m) => console.log(m.helperPath()))`],
        {
          cwd: dir,
          encoding: 'utf8',
          env: { ...process.env, MIXDOG_TREE_HELPER: '', ...extraEnv },
        }
      );
    const resolved = probe(exportedEnv);
    assert.equal(resolved.status, 0, `helperPath() must succeed with core-real-dev env: ${resolved.stderr}`);
    assert.equal(existsSync(resolved.stdout.trim()), true, 'resolved helperPath() binary exists');
    const withoutEnv = probe({ MIXDOG_TREE_HELPER: join(dir, 'missing-treerun') });
    assert.notEqual(withoutEnv.status, 0, 'helperPath() throws when treerun is absent');
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('release-gate.yml: the format check and the guards are a job beside the lanes, the format check follows its files on PRs and pushes, and fails on format drift', async () => {
  // Selection behaviour on pull_request and push: rustfmt follows its files on both events (unlike `flag` lanes).
  const push = { eventName: 'push' };
  await Promise.all([
    ...[
      'native/mixdog-browser-import/src/main.rs',
      'native/mixdog-window/src/lib.rs',
      'native/rustfmt.toml',
      'scripts/rust-core/tree-helper/src/main.rs',
    ].map(async (path) => assert.ok((await selected([path])).includes('rustfmt'), path)),
    selected(['native/mixdog-window/src/lib.rs'], push).then((got) =>
      assert.ok(got.includes('rustfmt'), 'push on Rust source selects rustfmt')
    ),
  ]);

  // A failure of the format check or of a guard hides nothing: they are a job no lane waits for, each step runs whatever the ones
  // before it ended, and only advice may fail without failing the job.
  const steps = stepsOf(gate.jobs.checks);
  const fmtStep = steps.find((step) => step.id === 'rustfmt');
  assert.match(fmtStep.if, /needs\.changes\.outputs\.rustfmt == 'true'/);
  assert.ok(steps.findIndex((step) => step.uses?.startsWith('dtolnay/rust-toolchain@')) < steps.indexOf(fmtStep));
  for (const step of steps.slice(2)) assert.match(step.if ?? '', /^\$\{\{ !cancelled\(\)/, step.name ?? step.uses);
  assert.deepEqual(
    steps.filter((step) => step['continue-on-error']).map((step) => step.run),
    ['node scripts/ci/check-clean-checkout.mjs --readers', 'node scripts/ci/scan-silent-returns.mjs']
  );
  for (const [name, job] of Object.entries(gate.jobs))
    assert.equal(needsOf(job).includes('checks'), name === 'complete', name);
  assert.doesNotMatch(runOf(gate.jobs.changes), /cargo fmt|check-machine-paths|check-voice-runtime|node --test/);

  // Execution behaviour: execute the step's script against a temp repo with stub cargo and rustfmt binaries.
  const dir = mkdtempSync(join(tmpdir(), 'rustfmt-step-'));
  const slash = (p) => p.replaceAll('\\', '/');
  try {
    const bin = join(dir, 'bin');
    const callsLog = join(dir, 'calls.log');
    mkdirSync(bin, { recursive: true });
    for (const file of [
      'native/core/Cargo.lock',
      'native/mixdog-spawn/Cargo.lock',
      'native/mixdog-browser-import/src/main.rs',
      'scripts/rust-core/tree-helper/Cargo.toml',
    ]) {
      mkdirSync(dirname(join(dir, file)), { recursive: true });
      writeFileSync(join(dir, file), '');
    }
    writeFileSync(
      join(bin, 'cargo'),
      `#!/bin/sh
if [ "$1" = "metadata" ]; then
  manifest=""
  prev=""
  for arg in "$@"; do
    if [ "$prev" = "--manifest-path" ]; then manifest="$arg"; fi
    prev="$arg"
  done
  case "$manifest" in
    native/core/Cargo.toml)
      printf '{"workspace_members":["a#0.1.0","b#0.1.0","c#0.1.0"],"packages":[{"id":"a#0.1.0","name":"crate-a","manifest_path":"${slash(dir)}/native/core/crates/crate-a/Cargo.toml","dependencies":[{"name":"regress","path":"${slash(dir)}/native/core/vendor/regress"}]},{"id":"b#0.1.0","name":"crate-b","manifest_path":"${slash(dir)}/native/core/crates/crate-b/Cargo.toml","dependencies":[]},{"id":"c#0.1.0","name":"crate-c","manifest_path":"${slash(dir)}/native/core/crates/crate-c/Cargo.toml","dependencies":[]}]}\\n'
      ;;
    native/mixdog-spawn/Cargo.toml)
      printf '{"workspace_members":["s#0.1.0"],"packages":[{"id":"s#0.1.0","name":"mixdog-spawn"}]}\\n'
      ;;
    scripts/rust-core/tree-helper/Cargo.toml)
      printf '{"workspace_members":["t#0.1.0"],"packages":[{"id":"t#0.1.0","name":"tree-helper"}]}\\n'
      ;;
    *)
      exit 1
      ;;
  esac
  exit 0
fi
echo "cargo $*" >> "${slash(callsLog)}"
if [ "$FAIL_CARGO" = 1 ]; then exit 1; fi
`,
      { mode: 0o755 }
    );
    writeFileSync(
      join(bin, 'rustfmt'),
      `#!/bin/sh\necho "rustfmt $*" >> "${slash(callsLog)}"\nif [ "$FAIL_RUSTFMT" = 1 ]; then exit 1; fi\n`,
      { mode: 0o755 }
    );
    const scriptPath = join(dir, 'fmt.sh');
    writeFileSync(scriptPath, fmtStep.run);
    const runFmt = (extraEnv = {}) => {
      rmSync(callsLog, { force: true });
      const res = spawnSync(bashPath(), [slash(scriptPath)], {
        cwd: dir,
        encoding: 'utf8',
        env: {
          ...process.env,
          PATH: `${bin}${process.platform === 'win32' ? ';' : ':'}${process.env.PATH}`,
          FAIL_CARGO: '0',
          FAIL_RUSTFMT: '0',
          ...extraEnv,
        },
      });
      const calls = existsSync(callsLog) ? readFileSync(callsLog, 'utf8').trim().split(/\r?\n/).filter(Boolean) : [];
      return { status: res.status, calls };
    };

    const ok = runFmt();
    assert.equal(ok.status, 0, 'clean workspace passes rustfmt step');
    const coreFmtCalls = ok.calls.filter((line) =>
      line.startsWith('cargo fmt --manifest-path native/core/Cargo.toml ')
    );
    assert.ok(coreFmtCalls.length >= 1, 'native/core workspace members are formatted');
    for (const member of ['crate-a', 'crate-b', 'crate-c']) {
      assert.ok(
        coreFmtCalls.some((line) => line.includes(`-p ${member}`) && line.endsWith('-- --check')),
        `native/core member ${member} is checked`
      );
    }
    assert.ok(
      ok.calls.some(
        (line) =>
          line.startsWith('cargo fmt --manifest-path ') &&
          line.replaceAll('\\', '/').includes('/native/core/vendor/regress/Cargo.toml -- --check')
      ),
      'non-member local path dependencies are also formatted'
    );
    assert.ok(ok.calls.includes('cargo fmt --manifest-path native/mixdog-spawn/Cargo.toml -p mixdog-spawn -- --check'));
    assert.ok(
      ok.calls.includes('cargo fmt --manifest-path scripts/rust-core/tree-helper/Cargo.toml -p tree-helper -- --check')
    );
    assert.ok(ok.calls.includes('rustfmt --check --edition 2021 native/mixdog-browser-import/src/main.rs'));

    assert.notEqual(runFmt({ FAIL_CARGO: '1' }).status, 0, 'cargo fmt mismatch fails the step');
    assert.notEqual(runFmt({ FAIL_RUSTFMT: '1' }).status, 0, 'standalone rustfmt mismatch fails the step');
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
  assert.doesNotMatch(runOf(gate.jobs['core-lint']), /cargo fmt|rustfmt --check/);
});

test('release-gate.yml: release/caller runs boot the shipping profile while pushes and manual runs (full_gate included) run dev verification, and the source inventory runs on every run', () => {
  assert.equal(gate.jobs['core-real'].env.SHIPPING, "${{ inputs.ref != '' }}");
  const devBuild = stepsOf(gate.jobs['core-real']).find((step) => step.name === 'Build mixdogd (dev, non-shipping)');
  assert.ok(devBuild, 'core-real builds a fast non-shipping dev mixdogd on regular pushes');
  assert.match(devBuild.if, /env\.SHIPPING != 'true'/);
  assert.match(devBuild.if, /env\.SHIPPED_BUILD != 'true'/);
  assert.doesNotMatch(devBuild.run, /--release/);
  assert.equal(gate.jobs.inventory.if, "needs.changes.outputs.source_inventory == 'true'");
  assert.equal(gate.jobs.changes.outputs.source_inventory, "${{ steps.paths.outputs.release_commit != 'true' }}");
});

test('release-gate.yml: the doctests are a leg of their own beside the build, not a step of a test partition', () => {
  const doc = gate.jobs['core-doctests'];
  assert.deepEqual(needsOf(doc), ['changes']);
  assert.equal(doc.if, "needs.changes.outputs.core_doctests != '[]'");
  for (const pkg of ['mixdog-core-api', 'mixdog-image-egress'])
    assert.ok(
      stepsOf(doc).some((step) => step.if === `contains(fromJSON(needs.changes.outputs.core_doctests), '${pkg}')`),
      `${pkg} runs when the selection holds it`
    );
  assert.equal(doc.env.MIXDOG_LEG, 'linux/core-doctests/1of1');
  const runs = stepsOf(doc)
    .map((step) => step.run ?? '')
    .join('\n');
  for (const pkg of ['mixdog-core-api', 'mixdog-image-egress'])
    assert.match(runs, new RegExp(`run-doctest\\.mjs -p ${pkg} `));
  assert.doesNotMatch(JSON.stringify(gate.jobs['core-tests-linux']), /run-doctest/);
  assert.match(stepsOf(gate.jobs.complete)[0].run, /gate core-doctests "\$SEL_CORE_DOCTESTS" "\$CORE_DOCTESTS"/);
});

test('release-gate.yml: `changes` resolves a partial selection against the whole build once, with core-align.mjs', () => {
  const steps = stepsOf(gate.jobs.changes);
  const align = steps.find((step) => step.id === 'align');
  assert.ok(steps.indexOf(align) > steps.findIndex((step) => step.id === 'core'));
  // a whole selection passes; a partial one is widened
  assert.match(
    align.run,
    /if \[\[ "\$SCOPE" != packages \]\]; then\s+printf 'packages=%s\\nfeatures=%s\\n' "\$SELECTION" "\$FEATURES"/
  );
  // the indented tree, uncoloured so its marks parse, which tells host builds from target builds, and rounds to a
  // fixed point rather than a count
  assert.match(align.run, /cargo tree --locked --color never --charset utf8 -f '\{p\} \{f\}' --workspace/);
  assert.equal(
    align.run.match(/cargo tree /g)?.length,
    align.run.match(/cargo tree --locked --color never /g)?.length,
    'every tree the step parses is uncoloured'
  );
  assert.doesNotMatch(align.run, /--prefix none|\$round/);
  assert.match(align.run, /while true; do/);
  assert.match(align.run, /if \[\[ "\$packages\|\$selection_features" == "\$last" \]\]; then[\s\S]*?exit 1/);
  assert.match(
    align.run,
    /if node \.\.\/\.\.\/scripts\/ci\/core-align\.mjs check --whole "\$RUNNER_TEMP\/tree-whole\.txt" --tree "\$RUNNER_TEMP\/tree-selection\.txt"; then break; fi/
  );
  assert.equal(gate.jobs.changes.outputs.core_build_args, '${{ steps.align.outputs.packages }}');
  assert.equal(gate.jobs.changes.outputs.core_build_features, '${{ steps.align.outputs.features }}');
  // the crates macOS and Windows test are resolved the same way, over the dependencies of every system
  assert.match(align.run, /resolve "\$SYSTEM_SELECTION" "\$SYSTEM_FEATURES" --target all\n\s+sed 's\/\^\/system_\/'/);
  assert.equal(gate.jobs.changes.outputs.core_system_build_args, '${{ steps.align.outputs.system_packages }}');
  assert.equal(gate.jobs.changes.outputs.core_system_build_features, '${{ steps.align.outputs.system_features }}');
  // no job builds part of an archive or merges one
  for (const name of Object.keys(gate.jobs)) assert.doesNotMatch(name, /merge|half/, name);
});

test('kept build folders survive lockfile changes, libvpx builds in parallel, macOS uploads its archive, core-lint keeps target outside checkout, and PC avoids drive D', () => {
  const mixdogdBuild = parse(read('.github/workflows/mixdogd-build.yml'));
  const linuxBuildScript = read('apps/desktop/scripts/linux-build-core-old-glibc.sh');

  // Kept build folder stamps must depend on compiler/image only (not Cargo.lock / cargo-cache-key.mjs)
  for (const [label, step] of [
    ['mixdogd-build.yml#build', stepsOf(mixdogdBuild.jobs.build).find((s) => /\.build-stamp/.test(s.run ?? ''))],
    [
      'release-gate.yml#core-build-linux',
      stepsOf(gate.jobs['core-build-linux']).find((s) => /\.build-stamp/.test(s.run ?? '')),
    ],
    [
      'release-gate.yml#mixdogd-linux',
      stepsOf(gate.jobs['mixdogd-linux']).find((s) => /\.build-stamp/.test(s.run ?? '')),
    ],
    [
      'release-gate.yml#mixdogd-windows',
      stepsOf(gate.jobs['mixdogd-windows']).find((s) => /\.build-stamp/.test(s.run ?? '')),
    ],
    [
      'release-gate.yml#core-tests-windows',
      stepsOf(gate.jobs['core-tests-windows']).find((s) => /\.build-stamp/.test(s.run ?? '')),
    ],
    ['release-gate.yml#core-lint', stepsOf(gate.jobs['core-lint']).find((s) => /\.build-stamp/.test(s.run ?? ''))],
  ]) {
    assert.ok(step, `${label} has a .build-stamp step`);
    assert.doesNotMatch(
      step.run,
      /cargo-cache-key|cargo-lock\.outputs\.key|Cargo\.lock/,
      `${label} stamp ignores Cargo.lock`
    );
    assert.match(step.run, /rustc\b.*--version/, `${label} stamp tracks compiler version`);
  }
  // Both Windows self-hosted kept target dirs in release-gate.yml share the shared-wrapper-v2 stamp epoch;
  // mixdogd-build.yml builds shipped binaries on plain stable without rustc-threads, so it must not use a shared-wrapper stamp.
  // Each caps its jobs on its own, and rav1e's build script would write that number into the library: one override for both.
  const rav1eJobs = ['mixdogd-windows', 'core-tests-windows'].map((jobName) => {
    const steps = stepsOf(gate.jobs[jobName]);
    const step = steps.find((s) => /\.build-stamp/.test(s.run ?? ''));
    assert.match(
      step.run,
      /stamp="\$\(rustc --version\)\|shared-wrapper-v2"/,
      `${jobName} uses shared-wrapper-v2 stamp`
    );
    const cap = steps.find((s) => s.name === 'Cap parallel compile jobs on self-hosted runners');
    return /BUILT_OVERRIDE_rav1e_NUM_JOBS=(\d+)\\n/.exec(cap.run)?.[1];
  });
  assert.ok(rav1eJobs[0], 'mixdogd-windows overrides the job count rav1e records');
  assert.equal(rav1eJobs[0], rav1eJobs[1], 'both Windows builds record the same job count in rav1e');
  const mixdogdStampStep = stepsOf(mixdogdBuild.jobs.build).find((s) => /\.build-stamp/.test(s.run ?? ''));
  assert.doesNotMatch(mixdogdStampStep.run, /shared-wrapper/, 'mixdogd-build.yml does not use a shared-wrapper stamp');
  // Evaluate mixdogd-build.yml's real `runners.if`, `build.if`, and `build['runs-on']` expressions under GitHub Actions
  // semantics (inside a called workflow `github.event_name` is the caller's trigger event, never `'workflow_call'`, and
  // an omitted input evaluates to `''`).
  const evalGha = (expr, ctx) => {
    const inner = String(expr ?? '')
      .trim()
      .replace(/^\$\{\{\s*([\s\S]*?)\s*\}\}$/, '$1');
    return new Function('github', 'inputs', 'needs', 'matrix', 'cancelled', 'contains', 'format', `return (${inner});`)(
      ctx.github ?? {},
      ctx.inputs ?? {},
      ctx.needs ?? {},
      ctx.matrix ?? {},
      () => Boolean(ctx.cancelled),
      (a, b) => String(a ?? '').includes(String(b ?? '')),
      (tpl, ...args) => tpl.replace(/\{(\d+)\}/g, (_, i) => String(args[Number(i)] ?? ''))
    );
  };
  const releaseWorkflow = parse(read('.github/workflows/release.yml'));
  const linuxVerifyWorkflow = parse(read('.github/workflows/linux-desktop-verify.yml'));
  assert.equal(releaseWorkflow.jobs.identity.outputs.own_runners, '${{ steps.own-runners.outputs.online }}');
  for (const call of ['mixdogd-linux-x64', 'mixdogd-macos-arm64', 'mixdogd-unix-extra', 'mixdogd-windows'])
    assert.equal(releaseWorkflow.jobs[call].with.online_runners, '${{ needs.identity.outputs.own_runners }}', call);
  // The programs people get know the statistics server (shared_stats/mod.rs); no other build does, or it would be counted.
  const released = Object.entries(releaseWorkflow.jobs).filter(([, job]) => job.with?.released === true);
  assert.deepEqual(
    released.map(([name]) => name),
    ['mixdogd-linux-x64', 'mixdogd-macos-arm64', 'mixdogd-unix-extra', 'mixdogd-windows']
  );
  assert.equal(linuxVerifyWorkflow.jobs.mixdogd.with.released, undefined);
  for (const [name, build] of Object.entries(mixdogdBuild.jobs).filter(([, job]) => job.strategy)) {
    assert.equal(build.env.MIXDOG_STATS_RELEASE, "${{ (inputs.released || inputs.warm) && '1' || '' }}", name);
    const container = build.steps.find((step) => /docker run --rm -e MIXDOG_GOOGLE/.test(step.run ?? ''));
    assert.match(container.run, / -e MIXDOG_STATS_RELEASE /, name);
  }
  const unix = ['aarch64-apple-darwin', 'aarch64-unknown-linux-gnu', 'x86_64-apple-darwin', 'x86_64-unknown-linux-gnu'];
  const all = [...unix, 'x86_64-pc-windows-msvc'].sort();
  for (const [platforms, expected] of [
    ['linux-x64', ['x86_64-unknown-linux-gnu']],
    ['macos-arm64', ['aarch64-apple-darwin']],
    ['macos-x64', ['x86_64-apple-darwin']],
    ['macos', ['aarch64-apple-darwin', 'x86_64-apple-darwin']],
    ['unix-extra', ['aarch64-unknown-linux-gnu', 'x86_64-apple-darwin']],
    ['unix', unix],
    ['windows', ['x86_64-pc-windows-msvc']],
    ['pc', ['aarch64-unknown-linux-gnu', 'x86_64-pc-windows-msvc', 'x86_64-unknown-linux-gnu']],
    ['all', all],
    ['', all],
  ]) {
    const ctx = { inputs: { platforms }, needs: { runners: { result: 'skipped' } } };
    const targets = Object.values(mixdogdBuild.jobs)
      .filter((job) => job.strategy && evalGha(job.if, ctx))
      .flatMap((job) => job.strategy.matrix.include.map((leg) => leg.target))
      .sort();
    assert.deepEqual(targets, expected, `build with ${platforms}`);
  }
  // The warm-up builds the legs of each of the project's machines, each on its own runner only, into the kept folders the release
  // reuses, and uploads nothing. A machine's starts only while all its runners are idle and no run that takes them is queued or
  // running, and it cancels itself when one is; its concurrency group is its own, so it never replaces or cancels another
  // workflow's run.
  const warmWorkflow = parse(read('.github/workflows/mixdogd-warm.yml'));
  const probeRun = warmWorkflow.jobs.probe.steps[0].run;
  assert.ok(
    probeRun.indexOf('--jq "$BUSY"') < probeRun.indexOf('machine mac '),
    'the probe reads the busy runs before it warms'
  );
  assert.match(probeRun, /\.status == "online" and \(\.busy \| not\)/);
  assert.match(probeRun, /if \[ "\$idle" -ne "\$3" \]; then .*return; fi/);
  for (const { job, output, own, platforms, legs, gateRunner } of [
    {
      job: 'warm',
      output: 'mac',
      own: 'M4',
      platforms: 'macos',
      legs: [
        ['aarch64-apple-darwin', 'mixdog-m4-build2'],
        ['x86_64-apple-darwin', 'mixdog-m4-build'],
      ],
      gateRunner: 'mixdog-m4-gate',
    },
    {
      job: 'warm-pc',
      output: 'pc',
      own: 'PC',
      platforms: 'pc',
      legs: [
        ['aarch64-unknown-linux-gnu', 'mixdog-pc-linux2'],
        ['x86_64-pc-windows-msvc', 'mixdog-pc2'],
        ['x86_64-unknown-linux-gnu', 'mixdog-pc-linux'],
      ],
      gateRunner: 'mixdog-pc',
    },
  ]) {
    const warm = warmWorkflow.jobs[job];
    assert.equal(warm.uses, './.github/workflows/mixdogd-build.yml');
    assert.equal(warm.if, `\${{ needs.probe.outputs.${output} == 'true' }}`);
    assert.equal(warm.with.warm, true);
    assert.equal(warm.with.platforms, platforms);
    assert.ok(warm.with.online_runners, "the build's own runners probe is skipped");
    assert.deepEqual(Object.keys(warm.secrets).sort(), [
      'MIXDOG_GOOGLE_OAUTH_CLIENT_ID',
      'MIXDOG_GOOGLE_OAUTH_CLIENT_SECRET',
    ]);
    const warmLegs = Object.values(mixdogdBuild.jobs).filter(
      (build) =>
        build.strategy && evalGha(build.if, { inputs: { platforms }, needs: { runners: { result: 'skipped' } } })
    );
    const owns = warmLegs.flatMap((build) => build.strategy.matrix.include.map((leg) => [leg.target, leg.own]));
    assert.deepEqual(owns.sort(), legs);
    const [, runners, count, targets, built] =
      new RegExp(`machine ${output} "\\$(\\w+)" (\\d) '([^']+)' (\\d) '`).exec(probeRun) ?? [];
    assert.equal(runners, own);
    assert.equal(
      Number(count),
      legs.length + 1,
      `the probe waits for every runner of ${own}: the legs' and the gate's`
    );
    assert.equal(Number(built), legs.length);
    const machine = new RegExp(warmWorkflow.env[own]);
    for (const [target, runner] of owns) {
      assert.equal(
        evalGha(warmLegs[0]['runs-on'], {
          inputs: { warm: true, online_runners: ',,' },
          needs: {},
          matrix: { own: runner, runner: 'hosted' },
        }),
        runner,
        `the warm leg of ${runner} never falls back to a hosted runner`
      );
      assert.match(runner, machine, `the probe waits for ${runner} to be idle`);
      assert.match(`mixdogd-${target}`, new RegExp(targets), `the probe finds the leg of ${target}`);
    }
    assert.match(gateRunner, machine, 'the probe waits for the gate runner on the same machine to be idle');
  }
  // Every workflow whose runs can put a job on one of these runners, directly or through the workflows it calls, keeps the
  // warm-up from starting and stops it; a workflow that is only called runs under its caller's name.
  const workflowTexts = Object.fromEntries(
    readdirSync(new URL('.github/workflows/', ROOT))
      .filter((name) => name.endsWith('.yml') && name !== 'mixdogd-warm.yml')
      .map((name) => [name, read(`.github/workflows/${name}`)])
  );
  const onOwn = new Set(
    Object.keys(workflowTexts).filter((name) =>
      /mixdog-(?:m4|pc)|macos_build|macos_side|windows_build/.test(workflowTexts[name])
    )
  );
  for (let grown = true; grown; ) {
    grown = false;
    for (const [name, text] of Object.entries(workflowTexts))
      if (!onOwn.has(name) && [...onOwn].some((callee) => text.includes(`uses: ./.github/workflows/${callee}`))) {
        onOwn.add(name);
        grown = true;
      }
  }
  const busyPattern = /test\("((?:[^"\\]|\\.)*)"\)/.exec(warmWorkflow.env.BUSY);
  assert.ok(busyPattern, 'BUSY selects the runs by their workflow path');
  const busy = new RegExp(JSON.parse(`"${busyPattern[1]}"`));
  for (const name of onOwn) {
    const triggers = Object.keys(parse(workflowTexts[name]).on ?? {});
    if (triggers.length === 1 && triggers[0] === 'workflow_call') continue;
    assert.match(`.github/workflows/${name}`, busy, `a run of ${name} keeps the warm-up off the machines`);
  }
  for (const name of ['release-gate.yml', 'deploy.yml', 'mixdogd-build.yml']) assert.ok(onOwn.has(name), name);
  // Its own group, which no other workflow or job names; no job of it enters another group.
  assert.deepEqual(warmWorkflow.concurrency, { group: 'mixdogd-warm', 'cancel-in-progress': true });
  for (const [name, job] of Object.entries(warmWorkflow.jobs)) assert.equal(job.concurrency, undefined, name);
  for (const [name, text] of Object.entries(workflowTexts)) {
    const doc = parse(text);
    for (const owner of [doc, ...Object.values(doc.jobs ?? {})]) {
      const group = typeof owner.concurrency === 'string' ? owner.concurrency : owner.concurrency?.group;
      assert.doesNotMatch(String(group ?? ''), /mixdogd-warm/i, name);
    }
  }
  // `yield` cancels its own run the moment the machines are wanted, and on any failure of its watch.
  const yieldJob = warmWorkflow.jobs.yield;
  assert.deepEqual(needsOf(yieldJob), ['probe']);
  assert.equal(yieldJob.if, "${{ needs.probe.outputs.mac == 'true' || needs.probe.outputs.pc == 'true' }}");
  const yieldRun = yieldJob.steps[0].run;
  assert.match(yieldRun, /trap '\[ "\$ended" = true \] \|\| gh run cancel "\$GITHUB_RUN_ID" -R "\$repo"' EXIT/);
  // A run started again keeps its old place in the list of runs: both reads ask by status, of queued and running ones.
  const asked =
    /busy=\$\(for status in queued in_progress; do gh api "[^"]*\/actions\/runs\?status=\$status&per_page=100" --jq "\$BUSY" \|\| exit 1; done\)\n\s*if \[ -n "\$busy" \]; then [^\n]*exit 0; fi/;
  assert.match(probeRun, asked);
  assert.match(yieldRun, asked);
  assert.match(yieldRun, /"\$MAC" = true \]; then want=\$\(\(want \+ 2\)\); own\+="\|\$M4"; fi/);
  assert.match(yieldRun, /"\$PC_WARMS" = true \]; then want=\$\(\(want \+ 3\)\); own\+="\|\$PC"; fi/);
  assert.match(yieldRun, /if \[ -n "\$other" \]; then [^\n]*exit 0; fi/);
  assert.match(yieldRun, /if \[ "\$ended_legs" -ge "\$want" \]; then ended=true; exit 0; fi\n/);
  // Cancelling a job leaves its container compiling: the build removes it.
  const containerEnd = stepsOf(mixdogdBuild.jobs.build).find((step) =>
    /^docker rm -f "\$CONTAINER"/.test(step.run ?? '')
  );
  assert.match(containerEnd.if, /^\$\{\{ cancelled\(\)/);
  assert.ok(yieldRun.search(asked) < yieldRun.indexOf('sleep '), 'the first read comes before the first wait');
  const uploads = stepsOf(mixdogdBuild.jobs.build).filter(
    (step) => step.uses?.startsWith('actions/upload-artifact@') || /relay-artifact\.mjs record/.test(step.run ?? '')
  );
  assert.equal(uploads.length, 5);
  for (const step of uploads) assert.match(step.if, /!inputs\.warm/, 'a warm build uploads nothing');
  assert.equal(linuxVerifyWorkflow.jobs.mixdogd.with.online_runners, undefined);
  assert.equal(
    releaseWorkflow.jobs['desktop-darwin-arm64-prepare'].with.runner,
    "${{ contains(needs.identity.outputs.own_runners, ',mixdog-m4-gate,') && 'mixdog-m4-gate' || 'macos-15' }}"
  );
  // Called from release.yml via workflow_dispatch with online runners -> probe skips and build routes directly.
  assert.equal(
    evalGha(mixdogdBuild.jobs.runners.if, {
      github: { event_name: 'workflow_dispatch' },
      inputs: { online_runners: ',mixdog-pc2,mixdog-m4-build,' },
    }),
    false
  );
  assert.equal(evalGha(mixdogdBuild.jobs.build.if, { needs: { runners: { result: 'skipped' } } }), true);
  assert.equal(
    evalGha(mixdogdBuild.jobs.build['runs-on'], {
      inputs: { online_runners: ',mixdog-pc2,mixdog-m4-build,' },
      needs: { runners: { outputs: {} } },
      matrix: { own: 'mixdog-pc2', runner: 'windows-2022' },
    }),
    'mixdog-pc2'
  );
  // Called from release.yml when no own runners are online (`,,`) -> probe still skips and build falls back to hosted.
  assert.equal(
    evalGha(mixdogdBuild.jobs.runners.if, {
      github: { event_name: 'workflow_dispatch' },
      inputs: { online_runners: ',,' },
    }),
    false
  );
  assert.equal(
    evalGha(mixdogdBuild.jobs.build['runs-on'], {
      inputs: { online_runners: ',,' },
      needs: { runners: { outputs: {} } },
      matrix: { own: 'mixdog-pc2', runner: 'windows-2022' },
    }),
    'windows-2022'
  );
  // Called without online_runners (linux-desktop-verify.yml on push, or manual workflow_dispatch) -> probe runs.
  for (const eventName of ['push', 'workflow_dispatch']) {
    assert.equal(
      evalGha(mixdogdBuild.jobs.runners.if, { github: { event_name: eventName }, inputs: { online_runners: '' } }),
      true,
      eventName
    );
  }
  assert.equal(evalGha(mixdogdBuild.jobs.build.if, { needs: { runners: { result: 'success' } } }), true);
  assert.equal(evalGha(mixdogdBuild.jobs.build.if, { needs: { runners: { result: 'failure' } } }), false);
  assert.equal(
    evalGha(mixdogdBuild.jobs.build.if, { cancelled: true, needs: { runners: { result: 'skipped' } } }),
    false
  );
  assert.equal(
    evalGha(mixdogdBuild.jobs.build['runs-on'], {
      inputs: { online_runners: '' },
      needs: { runners: { outputs: { online: ',mixdog-pc2,' } } },
      matrix: { own: 'mixdog-pc2', runner: 'windows-2022' },
    }),
    'mixdog-pc2'
  );
  // Shipping builds keep CARGO_BUILD_JOBS caps on self-hosted runners but never use rustc-threads / -Zthreads / MIXDOG_RUSTC_THREADS.
  const mixdogdCapStep = stepsOf(mixdogdBuild.jobs.build).find(
    (s) => s.name === 'Cap parallel compile jobs on self-hosted runners'
  );
  assert.ok(mixdogdCapStep, 'mixdogd-build.yml caps self-hosted compile jobs');
  assert.match(mixdogdCapStep.run, /CARGO_BUILD_JOBS=8/);
  assert.match(mixdogdCapStep.run, /elif \[ "\$RUNNER_OS" = macOS \]; then\s+echo "CARGO_BUILD_JOBS=5"/);
  const mixdogdSteps = stepsOf(mixdogdBuild.jobs.build);
  const mixdogdLinuxContainerStep = mixdogdSteps.find((s) => /linux-build-core-old-glibc\.sh/.test(s.run ?? ''));
  assert.match(mixdogdLinuxContainerStep.run, /jobs=\(-e CARGO_BUILD_JOBS=5\)/);
  assert.match(mixdogdLinuxContainerStep.run, /"\$\{jobs\[@\]\}"/);
  for (const [label, text] of [
    ['mixdogd-build.yml', read('.github/workflows/mixdogd-build.yml')],
    ['linux-build-core-old-glibc.sh', linuxBuildScript],
  ]) {
    assert.doesNotMatch(
      text,
      /rustc-threads|RUSTC_BOOTSTRAP|RUSTC_WORKSPACE_WRAPPER|-Zthreads|MIXDOG_RUSTC_THREADS/,
      label
    );
  }

  // graph-release.yml caches compiled third-party dependencies by version-neutral Cargo.lock (without sccache),
  // cleans only mixdog-graph in primary build, and keeps the comparison rebuild clean
  const graphRelease = parse(read('.github/workflows/graph-release.yml'));
  assert.doesNotMatch(JSON.stringify(graphRelease.jobs), /sccache/i);
  const graphBuildSteps = stepsOf(graphRelease.jobs.build);
  // Cargo reads the root ignore rules to list the package's files, from the index when the file is not checked out, and a
  // sparse checkout's clone holds no blob it did not check out.
  assert.ok(graphRelease.env.GRAPH_BUILD_INPUTS.split('\n').includes('/.gitignore'));
  for (const [job, inputs] of [
    ['build', "${{ runner.environment == 'github-hosted' && env.GRAPH_BUILD_INPUTS || '' }}"],
    ['rebuild', '${{ env.GRAPH_BUILD_INPUTS }}'],
  ]) {
    const checkout = stepsOf(graphRelease.jobs[job]).find((step) => step.uses?.startsWith('actions/checkout@'));
    assert.equal(checkout.with['sparse-checkout'], inputs, job);
  }
  const graphDepsRestore = graphBuildSteps.find((s) => s.id === 'deps-cache');
  const graphDepsSave = graphBuildSteps.find((s) => s.uses?.startsWith('actions/cache/save@'));
  assert.match(graphDepsRestore.with.path, /native\/mixdog-graph\/target/);
  assert.match(
    graphDepsRestore.with.key,
    /^graph-deps-v1-\$\{\{ matrix\.pkey \}\}-\$\{\{ env\.RUST_VERSION \}\}-\$\{\{ steps\.cargo-lock\.outputs\.key \}\}$/
  );
  assert.equal(
    graphDepsSave.if,
    "runner.environment == 'github-hosted' && steps.deps-cache.outputs.cache-hit != 'true'"
  );
  const graphPrimaryBuild = graphBuildSteps.find((s) => s.name === 'Build primary reproducible binary');
  assert.match(
    graphPrimaryBuild.run,
    /cargo clean --manifest-path native\/mixdog-graph\/Cargo\.toml --target "\$\{\{ matrix\.target \}\}" -p mixdog-graph/
  );
  const graphRebuildSteps = stepsOf(graphRelease.jobs.rebuild);
  assert.doesNotMatch(JSON.stringify(graphRebuildSteps), /graph-deps-v1-/);
  assert.match(
    graphRebuildSteps.find((s) => s.name === 'Build comparison reproducible binary').run,
    /cargo clean --manifest-path native\/mixdog-graph\/Cargo\.toml\n/
  );
  const lintCapStep = stepsOf(gate.jobs['core-lint']).find(
    (s) => s.name === 'Cap parallel compile jobs on self-hosted runners'
  );
  assert.ok(lintCapStep, 'core-lint caps self-hosted compile jobs');
  assert.equal(lintCapStep.if, "runner.environment == 'self-hosted'");
  assert.match(
    lintCapStep.run,
    /if \[\[ "\$\{\{ matrix\.os \}\}" == macos \]\]; then\s+echo "CARGO_BUILD_JOBS=2" >> "\$GITHUB_ENV"\s+elif \[\[ "\$\{\{ matrix\.os \}\}" == linux \]\]; then\s+echo "CARGO_BUILD_JOBS=3" >> "\$GITHUB_ENV"\s+else\s+echo "CARGO_BUILD_JOBS=4" >> "\$GITHUB_ENV"\s+fi/
  );
  const lintTargetStep = stepsOf(gate.jobs['core-lint']).find((s) => /CARGO_TARGET_DIR=/.test(s.run ?? ''));
  assert.ok(lintTargetStep, 'core-lint keeps its target folder outside the checkout on self-hosted runners');
  assert.equal(lintTargetStep.if, "runner.environment == 'self-hosted'");
  assert.match(lintTargetStep.run, /\$\{MIXDOG_BUILD_ROOT:-\$HOME\}\/mixdog-lint-build\/target-/);
  const winTestTargetStep = stepsOf(gate.jobs['core-tests-windows']).find((s) => /CARGO_TARGET_DIR=/.test(s.run ?? ''));
  assert.ok(
    winTestTargetStep,
    'core-tests-windows keeps its target folder under MIXDOG_BUILD_ROOT on self-hosted runners'
  );
  assert.equal(winTestTargetStep.if, "runner.environment == 'self-hosted'");
  assert.match(winTestTargetStep.run, /\$MIXDOG_BUILD_ROOT\/mixdog-core-tests-build\/target-/);
  const winProfileStep = stepsOf(gate.jobs['core-tests-windows']).find((s) =>
    /MIXDOG_ISOLATED_FROM_USERPROFILE=/.test(s.run ?? '')
  );
  assert.ok(winProfileStep, 'core-tests-windows records the isolated host USERPROFILE for run-nextest PATH compaction');
  assert.equal(winProfileStep.if, "runner.environment == 'self-hosted'");
  assert.match(winProfileStep.run, /MIXDOG_ISOLATED_FROM_USERPROFILE=%s.*cygpath -w "\$USERPROFILE"/);
  const winRunTestsStep = stepsOf(gate.jobs['core-tests-windows']).find((s) => s.id === 'ci');
  assert.ok(winRunTestsStep, 'core-tests-windows has the ci Run the tests step');
  assert.equal(winRunTestsStep.env?.RUNNER_ENV, '${{ runner.environment }}');
  assert.match(
    winRunTestsStep.run,
    /if \[\[ "\$RUNNER_ENV" == "self-hosted" \]\]; then\s+if \[\[ "\$FILTER" == "all\(\)" \]\]; then parallel=\(--parallel-partitions 4\); else parallel=\(--parallel-partitions 9\); fi\s+fi/
  );
  assert.match(
    winRunTestsStep.run,
    /run-nextest\.mjs --junit native\/core\/target\/nextest\/ci\/junit\.xml "\$\{parallel\[@\]\}" --/
  );
  const winTimes = stepsOf(gate.jobs['core-tests-windows']).find((s) => /^core-junit-/.test(s.with?.name ?? ''));
  assert.equal(winTimes.with.name, 'core-junit-${{ env.GATE_KEY }}-${{ matrix.os }}');
  assert.equal(winTimes.with.path, 'native/core/target/nextest/ci/junit.xml');
  assert.equal(winTimes.with['if-no-files-found'], 'ignore');
  assert.equal(winTimes.if, "${{ !cancelled() && (steps.ci.outcome == 'success' || steps.ci.outcome == 'failure') }}");
  assert.doesNotMatch(
    JSON.stringify(gate.jobs['core-tests-linux']),
    /--parallel-partitions/,
    'core-tests-linux stays on single-process nextest'
  );
  const macRunTestsStep = stepsOf(gate.jobs['core-tests-macos']).find((s) => s.id === 'ci');
  assert.ok(macRunTestsStep, 'core-tests-macos has the ci Run the tests step');
  assert.equal(macRunTestsStep.env?.RUNNER_ENV, '${{ runner.environment }}');
  assert.match(
    macRunTestsStep.run,
    /if \[\[ "\$RUNNER_ENV" == "self-hosted" \]\]; then parallel=\(--parallel-partitions 2\); fi/
  );
  const winHandoffStep = stepsOf(gate.jobs['core-tests-windows']).find((s) => s.id === 'handoff');
  assert.doesNotMatch(winHandoffStep?.run ?? '', /--parallel-partitions/, 'Windows handoff stays single-process');
  const linuxContainerStep = stepsOf(mixdogdBuild.jobs.build).find((s) =>
    /linux-build-core-old-glibc\.sh/.test(s.run ?? '')
  );
  assert.doesNotMatch(
    linuxContainerStep.run,
    /cargo-lock\.outputs\.key|cargo-cache-key/,
    'Linux container build stamp ignores Cargo.lock'
  );
  assert.match(linuxContainerStep.run, /MIXDOG_BUILD_STAMP=\$IMAGE/);
  assert.match(linuxContainerStep.run, /mixdog-build-\$\{\{ matrix\.target \}\}:/);
  assert.match(linuxContainerStep.run, /docker build --no-cache/);
  assert.match(linuxContainerStep.run, /rust-toolchain\.toml/);
  assert.match(linuxBuildScript, /stamp="\$MIXDOG_BUILD_STAMP \$\(rustc --version\)"/);
  assert.match(linuxBuildScript, /MIXDOG_PREPARED_TOOLCHAIN/);
  const crossDockerfile = read('apps/desktop/scripts/linux-cross-arm64.Dockerfile');
  assert.match(crossDockerfile, /ARG RUST_TOOLCHAIN/);
  assert.match(crossDockerfile, /MIXDOG_PREPARED_TOOLCHAIN="\$\{RUST_TOOLCHAIN\}"/);

  // x86_64 macOS libvpx source build caps make parallelism to avoid oversubscribing the 10-core M4 alongside the arm64 leg
  const nativeBuildStep = stepsOf(mixdogdBuild.jobs.build).find((s) => s.name === 'Build the programs');
  assert.match(nativeBuildStep.run, /export CHOST=x86_64-apple-darwin19\s+export MAKEFLAGS="-j4"/);

  // macOS builds and tests in one job (`core-tests-macos`), with no archive build or separate pg job
  assert.equal(gate.jobs['core-build-macos'], undefined);
  assert.equal(gate.jobs['core-pg-macos'], undefined);

  // Self-hosted PC never touches drive D
  for (const jobName of ['core-tests-windows', 'mixdogd-windows', 'core-lint']) {
    const driveDStep = stepsOf(gate.jobs[jobName]).find((s) => s.name === 'Put the Rust homes on drive D (Windows)');
    assert.ok(driveDStep, `${jobName} has drive D step`);
    assert.match(
      driveDStep.if,
      /runner\.environment == 'github-hosted'/,
      `${jobName} never sets drive D on self-hosted PC`
    );
  }

  // Only core-real (macos) can route to mixdog-m4-gate (via core_real_matrix); no static gate job targets it
  for (const [name, job] of Object.entries(gate.jobs))
    assert.doesNotMatch(String(job['runs-on'] ?? ''), /mixdog-m4-gate/, `${name} must not target mixdog-m4-gate`);

  // Behavioral check: the kept build folder stamp survives a Cargo.lock change and empties on a compiler change
  const stampStep = stepsOf(gate.jobs['core-build-linux']).find((s) => /\.build-stamp/.test(s.run ?? ''));
  const dir = mkdtempSync(join(tmpdir(), 'build-stamp-'));
  const slash = (p) => p.replaceAll('\\', '/');
  try {
    const bin = join(dir, 'bin');
    mkdirSync(bin, { recursive: true });
    mkdirSync(join(dir, 'native/core/target'), { recursive: true });
    writeFileSync(join(bin, 'rustc'), '#!/bin/sh\necho "$FAKE_RUSTC_VERSION"\n', { mode: 0o755 });
    const scriptPath = join(dir, 'stamp.sh');
    writeFileSync(scriptPath, stampStep.run);
    const runStamp = (version) =>
      execFileSync(bashPath(), [slash(scriptPath)], {
        cwd: dir,
        encoding: 'utf8',
        env: {
          ...process.env,
          PATH: `${bin}${process.platform === 'win32' ? ';' : ':'}${process.env.PATH}`,
          FAKE_RUSTC_VERSION: version,
        },
      });
    runStamp('rustc 1.99.1 (abc)');
    writeFileSync(join(dir, 'native/core/target/kept.rlib'), 'compiled');
    writeFileSync(join(dir, 'native/core/Cargo.lock'), 'changed-lockfile-with-memchr');
    runStamp('rustc 1.99.1 (abc)');
    assert.equal(existsSync(join(dir, 'native/core/target/kept.rlib')), true, 'lockfile change keeps compiled target');
    runStamp('rustc 1.99.2 (def)');
    assert.equal(existsSync(join(dir, 'native/core/target/kept.rlib')), false, 'compiler change empties target');
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('cache pruning runs only in isolated cache-prune.yml with actions: write, covers every cache writer, and core-real keeps a target folder on self-hosted runners', () => {
  const workflowsDir = new URL('.github/workflows/', ROOT);
  const actionsDir = new URL('.github/actions/', ROOT);
  const workflowFiles = readdirSync(workflowsDir).filter((f) => f.endsWith('.yml'));
  const workflows = Object.fromEntries(workflowFiles.map((f) => [f, parse(read(`.github/workflows/${f}`))]));

  // 1. Token exposure: ONLY cache-prune.yml#prune, mixdogd-warm.yml#yield and daily-gate.yml#start and #end may hold
  //    `actions: write`. The last three run on the default branch alone, never on a push or pull request, with no checkout, no
  //    action, and no command but gh; the only run the warm-up cancels is its own, and the daily gate's `end` the one `start` made.
  for (const [file, doc] of Object.entries(workflows)) {
    assert.notEqual(doc.permissions?.actions, 'write', `${file} must not request workflow-level actions: write`);
    for (const [jobName, job] of Object.entries(doc.jobs ?? {})) {
      if (file === 'mixdogd-warm.yml' && jobName === 'yield') {
        assert.deepEqual(job.permissions, { actions: 'write' });
        assert.deepEqual(Object.keys(doc.on).sort(), ['schedule', 'workflow_dispatch', 'workflow_run']);
        assert.match(doc.jobs.probe.if, /github\.ref == 'refs\/heads\/main'/);
        assert.deepEqual(needsOf(job), ['probe']);
        assert.equal(job.steps.length, 1);
        assert.equal(job.steps[0].uses, undefined);
        const commands = job.steps[0].run.match(/\bgh run \w+[^\n]*/g);
        assert.deepEqual(commands, ['gh run cancel "$GITHUB_RUN_ID" -R "$repo"\' EXIT']);
        continue;
      }
      if (file === 'daily-gate.yml' && ['start', 'end'].includes(jobName)) {
        assert.deepEqual(job.permissions, { actions: 'write' });
        assert.deepEqual(Object.keys(doc.on).sort(), ['schedule', 'workflow_dispatch']);
        assert.match(doc.jobs.look.if, /github\.ref == 'refs\/heads\/main'/);
        assert.deepEqual(needsOf(doc.jobs.start), ['look']);
        assert.equal(job.steps.length, 1);
        assert.equal(job.steps[0].uses, undefined);
        const commands = job.steps[0].run.match(/\bgh run \w+[^\n]*/g);
        assert.deepEqual(commands, jobName === 'end' ? ['gh run cancel "$RUN" -R "$GITHUB_REPOSITORY"'] : null);
        continue;
      }
      const allowed = file === 'cache-prune.yml' && jobName === 'prune';
      if (allowed) {
        assert.deepEqual(job.permissions, { contents: 'read', actions: 'write' });
      } else {
        assert.notEqual(job.permissions?.actions, 'write', `${file}#${jobName} must not hold actions: write`);
      }
    }
  }

  // 2. cache-prune.yml isolation: default branch checkout without persisted credentials, prune script only.
  const pruneDoc = workflows['cache-prune.yml'];
  assert.ok(pruneDoc, '.github/workflows/cache-prune.yml exists');
  assert.equal(pruneDoc.on?.pull_request, undefined, 'cache-prune.yml never triggers on pull_request');
  assert.equal(pruneDoc.on?.push, undefined, 'cache-prune.yml never triggers on push');
  const pruneJob = pruneDoc.jobs.prune;
  const pruneSteps = stepsOf(pruneJob);
  const checkout = pruneSteps.find((s) => s.uses?.startsWith('actions/checkout@'));
  assert.ok(checkout, 'cache-prune.yml checks out the prune script');
  assert.equal(checkout.with?.ref, '${{ github.event.repository.default_branch }}');
  assert.equal(checkout.with?.['persist-credentials'], false);
  const runSteps = pruneSteps.filter((s) => typeof s.run === 'string');
  assert.equal(runSteps.length, 1, 'cache-prune.yml runs only the prune script');
  assert.equal(runSteps[0].run.trim(), 'node scripts/ci/prune-predecessor-cache.mjs --sweep');
  // The retired families go when a run starts, before it saves the entries that take their room; the sweep waits for its end.
  assert.deepEqual(pruneDoc.on.workflow_run.types, ['requested', 'completed']);
  assert.equal(runSteps[0].env.RETIRED_ONLY, "${{ github.event.action == 'requested' }}");
  assert.match(pruneDoc.concurrency.group, /github\.event\.action/, 'a start replaces no queued sweep');

  // 3. Every workflow that saves caches (directly or via workflow_call / composite action) is covered by
  //    cache-prune.yml's workflow_run trigger, and every saved cache key resolves via familyOfKey().
  const sampleKey = (template, restoreStep) => {
    const raw = template.includes('cache-primary-key') && restoreStep?.with?.key ? restoreStep.with.key : template;
    const h = 'a'.repeat(64);
    return raw
      .replaceAll('${{ runner.os }}', 'Linux')
      .replaceAll('${{ runner.arch }}', 'X64')
      .replaceAll('${{ matrix.os }}', 'linux')
      .replaceAll('${{ matrix.arch }}', 'x64')
      .replaceAll('${{ matrix.pkey }}', 'linux-x64')
      .replaceAll('${{ matrix.image }}', 'manylinux_2_28')
      .replaceAll('${{ inputs.platform }}', 'win32')
      .replaceAll('${{ inputs.arch }}', 'x64')
      .replaceAll('${{ inputs.runner }}', 'windows-2022')
      .replaceAll('${{ env.RUST_TOOLCHAIN }}', '1.99.1')
      .replaceAll('${{ env.RUST_VERSION }}', '1.99.1')
      .replaceAll('${{ env.CARGO_AUDIT_VERSION }}', '0.23.0')
      .replaceAll('${{ steps.signing-module.outputs.month }}', '2026-12')
      .replaceAll('${{ steps.store-compression.outputs.flavor }}', 'zstd')
      .replace(/\$\{\{\s*steps\.apt-key\.outputs\.key\s*\}\}/g, `office-debs-v1-ARM64-${h.slice(0, 32)}`)
      .replace(/\$\{\{\s*[^}]*signer_pin[^}]*\}\}/g, '0123456789abcdef')
      .replace(/\$\{\{[^}]+\}\}/g, h);
  };
  const savingActions = new Set();
  for (const entry of readdirSync(actionsDir, { withFileTypes: true })) {
    if (!entry.isDirectory()) continue;
    const actionPath = `.github/actions/${entry.name}/action.yml`;
    if (!existsSync(new URL(actionPath, ROOT))) continue;
    const actionDoc = parse(read(actionPath));
    for (const step of actionDoc.runs?.steps ?? []) {
      if (step.uses?.startsWith('actions/cache@') || step.uses?.startsWith('actions/cache/save@')) {
        savingActions.add(`./.github/actions/${entry.name}`);
        const key = sampleKey(String(step.with?.key ?? ''), null);
        assert.ok(familyOfKey(key), `${actionPath} cache key ${JSON.stringify(key)} matches CACHE_FAMILIES`);
      }
    }
  }

  const directSavers = new Set();
  const callersOf = new Map();
  for (const [file, doc] of Object.entries(workflows)) {
    for (const [jobName, job] of Object.entries(doc.jobs ?? {})) {
      if (typeof job.uses === 'string' && job.uses.startsWith('./.github/workflows/')) {
        const callee = job.uses.slice('./.github/workflows/'.length);
        callersOf.set(callee, [...(callersOf.get(callee) ?? []), file]);
      }
      const steps = stepsOf(job);
      for (const step of steps) {
        if (savingActions.has(step.uses)) directSavers.add(file);
        if (!step.uses?.startsWith('actions/cache@') && !step.uses?.startsWith('actions/cache/save@')) continue;
        directSavers.add(file);
        const keyExpr = String(step.with?.key ?? '');
        const match = /steps\.([a-z0-9_-]+)\.outputs\.cache-primary-key/i.exec(keyExpr);
        const restore = match ? steps.find((s) => s.id === match[1]) : null;
        const key = sampleKey(keyExpr, restore);
        assert.ok(
          familyOfKey(key),
          `${file}#${jobName} save "${step.name}" key ${JSON.stringify(key)} matches CACHE_FAMILIES`
        );
      }
    }
  }

  const transitiveSavers = new Set(directSavers);
  const queue = [...directSavers];
  while (queue.length) {
    const cur = queue.pop();
    for (const caller of callersOf.get(cur) ?? []) {
      if (!transitiveSavers.has(caller)) {
        transitiveSavers.add(caller);
        queue.push(caller);
      }
    }
  }
  const watched = new Set(pruneDoc.on.workflow_run.workflows);
  for (const file of transitiveSavers) {
    const triggers = Object.keys(workflows[file].on ?? {});
    const isTopLevel = triggers.some((t) => t !== 'workflow_call');
    if (isTopLevel) {
      assert.ok(
        watched.has(workflows[file].name),
        `cache-prune.yml workflow_run must watch ${file} (${workflows[file].name})`
      );
    }
  }

  // 4. core-real keeps a target folder outside the checkout on self-hosted runners with compiler-stamp cleanup.
  const coreRealSteps = stepsOf(gate.jobs['core-real']);
  const keepIdx = coreRealSteps.findIndex((s) => /CARGO_TARGET_DIR=/.test(s.run ?? ''));
  const stampIdx = coreRealSteps.findIndex((s) => /\.build-stamp/.test(s.run ?? ''));
  const forgetIdx = coreRealSteps.findIndex((s) => /forget-kept-programs\.mjs/.test(s.run ?? ''));
  const buildIdx = coreRealSteps.findIndex((s) => s.name === 'Build mixdogd as it ships');
  const helperIdx = coreRealSteps.findIndex((s) => s.name === 'Build the process-tree helper');
  assert.ok(
    keepIdx >= 0 && stampIdx > keepIdx && forgetIdx > stampIdx && buildIdx > forgetIdx && helperIdx > forgetIdx
  );
  assert.equal(coreRealSteps[keepIdx].if, "runner.environment == 'self-hosted'");
  assert.equal(coreRealSteps[stampIdx].if, coreRealSteps[keepIdx].if);
  assert.equal(coreRealSteps[forgetIdx].if, coreRealSteps[keepIdx].if);
  const manifests = removedManifests(coreRealSteps[forgetIdx].run);
  assert.deepEqual([...manifests].sort(), ['native/core/Cargo.toml', 'scripts/rust-core/tree-helper/Cargo.toml']);
});

test('release-gate.yml: SPAWN_CORE_CRATES matches native/mixdog-spawn core path-dependency closure', () => {
  const rootPath = fileURLToPath(ROOT);
  const pathsRun = stepsOf(gate.jobs.changes).find((step) => step.id === 'paths').run;
  const match = /SPAWN_CORE_CRATES='mixdog-\(([^)]+)\)'/.exec(pathsRun);
  assert.ok(match, 'SPAWN_CORE_CRATES pattern present in changes.paths');
  const listed = match[1]
    .split('|')
    .map((suffix) => `mixdog-${suffix}`)
    .sort();

  process.env.RUSTUP_TOOLCHAIN ??= 'stable';
  const meta = JSON.parse(
    execFileSync(
      'cargo',
      [
        'metadata',
        '--locked',
        '--all-features',
        '--format-version',
        '1',
        '--manifest-path',
        join(rootPath, 'native/mixdog-spawn/Cargo.toml'),
      ],
      { cwd: join(rootPath, 'native/mixdog-spawn'), encoding: 'utf8', maxBuffer: 1 << 28 }
    )
  );
  const coreCratesDir = join(rootPath, 'native/core/crates').replaceAll('\\', '/').toLowerCase();
  const actual = [
    ...new Set(
      meta.packages
        .filter((pkg) => pkg.manifest_path.replaceAll('\\', '/').toLowerCase().startsWith(`${coreCratesDir}/`))
        .map((pkg) => pkg.name)
    ),
  ].sort();

  assert.deepEqual(listed, actual, 'SPAWN_CORE_CRATES must equal mixdog-spawn core crate closure');
});
