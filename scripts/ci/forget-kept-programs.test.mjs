import assert from 'node:assert/strict';
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  realpathSync,
  rmSync,
  symlinkSync,
  utimesSync,
  writeFileSync,
} from 'node:fs';
import { tmpdir } from 'node:os';
import { basename, dirname, join } from 'node:path';
import test from 'node:test';
import { pathToFileURL } from 'node:url';

import {
  clearTestScratch,
  forgetPrograms,
  keptTarget,
  lockedPathPackages,
  pathPackagesOutside,
  profileFoldersOf,
  programsOf,
  targetOf,
} from './forget-kept-programs.mjs';

const HASH = '0123456789abcdef';
const PROGRAMS = [
  { name: 'mixdog', kind: 'bin' },
  { name: 'mixdogd', kind: 'bin' },
  { name: 'mixdog-askpass', kind: 'bin' },
  { name: 'replay-probe', kind: 'example' },
];

/** A checkout with a manifest and its target folder. */
function kept(t) {
  const root = mkdtempSync(join(tmpdir(), 'kept-target-'));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const target = join(root, 'target');
  const manifest = join(root, 'Cargo.toml');
  return {
    root,
    target,
    manifest,
    metadata: { target_directory: target, build_directory: target, workspace_root: root },
  };
}

const write = (target, files) => {
  for (const file of files) {
    mkdirSync(dirname(join(target, file)), { recursive: true });
    writeFileSync(join(target, file), file);
  }
};

const forget = (target, options = {}) =>
  forgetPrograms({ target, folders: profileFoldersOf(target), programs: PROGRAMS, ...options });

// The Windows build folder of the project's machine as run 46204864593 found it: the programs of the 1.5.1 build of the day
// before, under the names cargo gives an MSVC executable whatever build made it, beside what every build names by its own hash.
// Among them those of a build whose target its configuration selected (CARGO_BUILD_TARGET, build.target: the triple's folder
// even for the host's own), which no step names.
test('a kept build folder keeps no program of an earlier build in any profile folder, and keeps everything a later build reuses', (t) => {
  const { target } = kept(t);
  const fingerprints = ['debug', 'release', 'x86_64-pc-windows-msvc/debug', 'x86_64-pc-windows-msvc/release'].map(
    (folder) => `${folder}/.fingerprint/mixdog-entry-${HASH}/bin-mixdog`
  );
  const programs = [
    'debug/deps/mixdog.exe',
    'debug/mixdog.exe',
    'debug/deps/mixdogd.exe',
    'debug/mixdogd.exe',
    'x86_64-pc-windows-msvc/debug/deps/mixdog.exe',
    'x86_64-pc-windows-msvc/debug/mixdog.exe',
    'x86_64-pc-windows-msvc/release/deps/mixdog_askpass.exe',
    'x86_64-pc-windows-msvc/release/mixdog-askpass.exe',
    'debug/examples/replay_probe.exe',
    // a Unix build's copy of its program
    'release/mixdogd',
  ];
  const reused = [
    '.build-stamp',
    ...fingerprints,
    `debug/deps/mixdog-${HASH}.exe`,
    `debug/deps/node_free-${HASH}.exe`,
    `debug/deps/libmixdog_core-${HASH}.rlib`,
    `debug/deps/serde_derive-${HASH}.dll`,
    `debug/build/mixdog-cli-${HASH}/output`,
    `release/deps/mixdogd-${HASH}`,
    'debug/deps/mixdog.pdb',
    // no fingerprints: nothing a build writes or calls fresh
    'other/mixdogd.exe',
    'nextest/mixdog.exe',
  ];
  write(target, [...programs, ...reused]);

  assert.deepEqual(
    profileFoldersOf(target)
      .map((folder) => folder.slice(target.length + 1).replaceAll('\\', '/'))
      .sort(),
    ['debug', 'release', 'x86_64-pc-windows-msvc/debug', 'x86_64-pc-windows-msvc/release']
  );
  assert.equal(forget(target), programs.length);

  for (const file of programs)
    assert.equal(existsSync(join(target, file)), false, `${file} stays for the next build to take as its own`);
  for (const file of reused) assert.equal(existsSync(join(target, file)), true, `${file} was removed`);
  assert.equal(forget(target), 0, 'a folder already without them');
  assert.deepEqual(profileFoldersOf(join(target, 'none')), [], 'a folder no build has made yet');
});

// The core-tests folder of the Windows machine: each build writes deps/<name>.exe over the last one's, and leaves a fingerprint per
// version of the package. Times in seconds.
test('with keepRecorded a program stays only beside the fingerprint of the build that wrote it', (t) => {
  const { root, target } = kept(t);
  const at = (time, ...files) => {
    write(target, files);
    for (const file of files) utimesSync(join(target, file), time, time);
  };
  const record = (pkg, hash, name) => `debug/.fingerprint/${pkg}-${hash.repeat(16)}/bin-${name}`;
  const stays = (file, message) => assert.equal(existsSync(join(target, file)), true, message ?? file);
  const gone = (file, message) => assert.equal(existsSync(join(target, file)), false, message ?? file);
  // run 46204864593: 1.5.1 (b) wrote the program after 1.5.0 (a), whose fingerprint would hand that file to a build of 1.5.0
  const [of150, of151] = [record('mixdog-entry', 'a', 'mixdog'), record('mixdog-entry', 'b', 'mixdog')];
  at(100, of150, `${of150}.json`);
  at(200, 'debug/deps/mixdog.exe', 'debug/mixdog.exe');
  at(201, of151);
  // a build of another version was stopped while it wrote the program: it left no fingerprint, and the one there is older
  const before = record('mixdog-cli', 'c', 'mixdogd');
  at(100, before);
  at(300, 'debug/deps/mixdogd.exe', `debug/.fingerprint/mixdog-cli-${'d'.repeat(16)}/invoked.timestamp`);
  // no build of it is on record, and the fingerprint of its test build is another file's
  at(100, 'debug/deps/mixdog_askpass.exe');
  at(200, `debug/.fingerprint/mixdog-askpass-${'e'.repeat(16)}/test-bin-mixdog-askpass`);

  const keep = (options) => forget(target, { keepRecorded: true, ...options });
  assert.equal(keep(), 5);
  stays('debug/deps/mixdog.exe');
  stays(of151);
  gone(of150, 'a build of 1.5.0 takes the program of 1.5.1 as its own');
  gone('debug/mixdog.exe', 'the copy is placed again by every build');
  gone('debug/deps/mixdogd.exe', 'a program cut short');
  gone(before);
  gone('debug/deps/mixdog_askpass.exe');

  assert.equal(keep(), 0, 'nothing left to remove');
  stays('debug/deps/mixdog.exe');
  assert.equal(forget(target), 1, 'without the option the program goes too');
  gone('debug/deps/mixdog.exe');

  at(400, of150, 'debug/deps/mixdog.exe');
  at(300, of151);
  assert.throws(() => keep({ remove: () => {} }), /bin-mixdog stays after its removal/);
  mkdirSync(join(root, 'elsewhere'));
  symlinkSync(
    join(root, 'elsewhere'),
    join(target, 'debug', '.fingerprint', `mixdog-entry-${'f'.repeat(16)}`),
    'junction'
  );
  assert.throws(() => keep(), /is a link: the fingerprints behind it are not read/);
});

test('what the tests of a killed run left is removed before the build, and an entry that is held is named and stays', (t) => {
  const { root, target } = kept(t);
  assert.deepEqual(clearTestScratch(target), { removed: 0, held: [] }, 'a folder no test has made yet');
  write(target, [
    'tmp/node-free-daemon-1/mixdogd',
    'tmp/pty-install-2/js-runtime.json',
    'tmp/loose',
    'debug/.fingerprint/x',
  ]);
  write(root, ['outside/file']);
  symlinkSync(join(root, 'outside'), join(target, 'tmp', 'pty-install-2', 'linked'), 'junction');
  const busy = (path) => {
    if (path.endsWith('daemon-1')) throw Object.assign(new Error('resource busy or locked'), { code: 'EBUSY' });
    rmSync(path, { recursive: true });
  };
  assert.deepEqual(clearTestScratch(target, busy), {
    removed: 2,
    held: [`${join(target, 'tmp', 'node-free-daemon-1')} (EBUSY)`],
  });
  assert.deepEqual(readdirSync(join(target, 'tmp')), ['node-free-daemon-1']);
  assert.deepEqual(clearTestScratch(target), { removed: 1, held: [] });
  assert.deepEqual(readdirSync(join(target, 'tmp')), []);
  assert.equal(existsSync(join(root, 'outside', 'file')), true, 'a link among them is removed, not followed');
  assert.equal(existsSync(join(target, 'debug', '.fingerprint', 'x')), true);
  rmSync(join(target, 'tmp'), { recursive: true });
  symlinkSync(join(root, 'outside'), join(target, 'tmp'), 'junction');
  assert.throws(() => clearTestScratch(target), /link or junction refused/);
});

test("the kept folder is the one of this job's own checkout or its CARGO_TARGET_DIR, and no other", (t) => {
  const { root: found } = kept(t);
  const root = realpathSync(found);
  const [manifest, target] = [join(root, 'native', 'Cargo.toml'), join(root, 'native', 'target')];
  mkdirSync(target, { recursive: true });
  const at = (folder, env) =>
    keptTarget(manifest, {
      cargo: () => JSON.stringify({ target_directory: folder }),
      env: { GITHUB_ACTIONS: 'true', GITHUB_WORKSPACE: root, ...env },
    }).target;
  assert.equal(at(target), target);
  const outside = join(root, 'machine');
  assert.equal(at(outside, { CARGO_TARGET_DIR: outside }), outside);
  assert.throws(() => at(outside), /not the target folder beside it/);
  assert.throws(() => at(target, { GITHUB_WORKSPACE: join(root, 'other') }), /is not a folder inside the checkout/);
  assert.throws(() => at(target, { GITHUB_ACTIONS: undefined }), /those of GitHub Actions workspaces/);
  assert.throws(() => at(target, { CARGO_TARGET_DIR: 'target' }), /is not an absolute path/);
  rmSync(target, { recursive: true });
  mkdirSync(outside);
  symlinkSync(outside, target, 'junction');
  assert.throws(() => at(target), /link or junction refused/);
});

test('a layout the removal does not know fails the step instead of leaving a program in place', (t) => {
  const { root, target, manifest, metadata } = kept(t);
  assert.equal(targetOf({ metadata, manifest }), target);
  assert.throws(
    () => targetOf({ metadata: { ...metadata, build_directory: join(root, 'build') }, manifest }),
    /has a build directory of its own/
  );
  assert.throws(
    () => targetOf({ metadata: { ...metadata, target_directory: join(root, 'elsewhere') }, manifest }),
    /not the target folder beside it/
  );
  // a machine's folder outside the checkout (CARGO_TARGET_DIR) is the target folder where cargo reports it, and only there
  const outside = join(root, 'kept');
  assert.equal(
    targetOf({
      metadata: { ...metadata, target_directory: outside, build_directory: outside },
      manifest,
      kept: outside,
    }),
    outside
  );
  assert.throws(() => targetOf({ metadata, manifest, kept: outside }), /not CARGO_TARGET_DIR/);

  // a cdylib or dylib of a path package keeps one file name whatever build made it, on every platform: a member's, or the library
  // of a path package outside the workspace, which cargo builds in every crate type it declares
  const pkg = (name, kind) => ({ id: name, name, targets: [{ name, kind: [kind], crate_types: [kind] }] });
  for (const kind of ['cdylib', 'dylib', 'wasm-thing'])
    assert.throws(() => programsOf([pkg('p', kind)]), new RegExp(`p target p is ${kind}`));
  for (const kind of ['cdylib', 'dylib'])
    assert.throws(() => programsOf([], [pkg('vendored', kind)]), new RegExp(`vendored target vendored is ${kind}`));
  assert.deepEqual(
    programsOf(
      [
        {
          name: 'mixdog-entry',
          targets: [
            { name: 'mixdog_entry', kind: ['lib'], crate_types: ['lib'] },
            { name: 'mixdog', kind: ['bin'], crate_types: ['bin'] },
            { name: 'handoff', kind: ['test'], crate_types: ['bin'] },
            { name: 'build-script-build', kind: ['custom-build'], crate_types: ['bin'] },
            { name: 'probe', kind: ['example'], crate_types: ['bin'] },
          ],
        },
      ],
      // cargo builds no program of a dependency
      [pkg('spawn-tool', 'bin'), pkg('vendored', 'rlib')]
    ),
    [
      { name: 'mixdog', kind: 'bin' },
      { name: 'probe', kind: 'example' },
    ]
  );

  write(target, ['debug/.fingerprint/x', 'debug/deps/mixdog.exe/inner']);
  assert.throws(() => forget(target), /mixdog\.exe is not a file where cargo writes mixdog/);
  rmSync(join(target, 'debug', 'deps', 'mixdog.exe'), { recursive: true });
  mkdirSync(join(root, 'elsewhere'));
  symlinkSync(join(root, 'elsewhere'), join(target, 'debug', 'mixdogd.exe'), 'junction');
  assert.throws(() => forget(target), /mixdogd\.exe is a link where cargo writes mixdogd/);
  // a link to a profile folder, and one to the folder of a triple whose profile folder holds a program of an earlier build: refused
  // without a look behind it, so nothing there is removed through it
  for (const [linked, to] of [
    ['debug', 'debug'],
    [join('aarch64-apple-darwin', 'debug'), 'debug'],
    ['x86_64-pc-windows-msvc', '.'],
  ]) {
    const { root: other, target: through } = kept(t);
    write(other, ['outside/debug/.fingerprint/x', 'outside/debug/deps/mixdog.exe']);
    mkdirSync(dirname(join(through, linked)), { recursive: true });
    symlinkSync(join(other, 'outside', to), join(through, linked), 'junction');
    assert.throws(
      () => profileFoldersOf(through),
      (error) => error.message.startsWith(`${join(through, linked)} is a link:`),
      linked
    );
    assert.equal(existsSync(join(other, 'outside', 'debug', 'deps', 'mixdog.exe')), true, linked);
  }
});

// native/core's lock: its members, the packages of a registry, and path packages outside the workspace (a vendored [patch] and an
// excluded crate) that only the lock and their own manifests name, read without the network.
test("the libraries of the lock's path packages outside the workspace are read from their own manifests", (t) => {
  const { root, manifest, metadata } = kept(t);
  writeFileSync(
    join(root, 'Cargo.lock'),
    [
      '# This file is automatically @generated by Cargo.',
      'version = 4',
      '',
      '[[package]]',
      'name = "mixdog-entry"',
      'version = "1.5.0"',
      'dependencies = [',
      ' "regress",',
      ']',
      '',
      '[[package]]',
      'name = "regress"',
      'version = "0.10.5"',
      '',
      '[[package]]',
      'name = "serde"',
      'version = "1.0.228"',
      'source = "registry+https://github.com/rust-lang/crates.io-index"',
      'checksum = "00"',
      '',
      '[[package]]',
      'name = "mixdog-spawn"',
      'version = "0.1.12"',
      '',
    ].join('\r\n')
  );
  const members = [{ name: 'mixdog-entry', version: '1.5.0', targets: [] }];
  assert.deepEqual(lockedPathPackages(readFileSync(join(root, 'Cargo.lock'), 'utf8'), members), [
    { name: 'regress', version: '0.10.5' },
    { name: 'mixdog-spawn', version: '0.1.12' },
  ]);
  const ids = { 'regress@0.10.5': 'vendor/regress#0.10.5', 'mixdog-spawn@0.1.12': 'crates/mixdog-spawn#0.1.12' };
  const at = (relativeId) =>
    `path+${pathToFileURL(join(root, relativeId.split('#')[0])).href}#${relativeId.split('#')[1]}`;
  const libraries = { regress: 'rlib', 'mixdog-spawn': 'rlib' };
  const cargo = (words) => {
    if (words[0] === 'pkgid') return `${at(ids[words.at(-1)])}\n`;
    assert.deepEqual(
      words.slice(0, 5),
      ['metadata', '--offline', '--no-deps', '--format-version', '1'],
      'nothing over the network'
    );
    const name = basename(dirname(words.at(-1)));
    return JSON.stringify({
      packages: [
        {
          id: at(ids[Object.keys(ids).find((key) => key.startsWith(`${name}@`))]),
          name,
          targets: [{ name, kind: [libraries[name]], crate_types: [libraries[name]] }],
        },
      ],
    });
  };
  const outside = pathPackagesOutside({ ...metadata, packages: members }, manifest, cargo);
  assert.deepEqual(
    outside.map(({ name }) => name),
    ['regress', 'mixdog-spawn']
  );
  assert.deepEqual(programsOf(members, outside), []);
  libraries['mixdog-spawn'] = 'cdylib';
  assert.throws(
    () => programsOf(members, pathPackagesOutside({ ...metadata, packages: members }, manifest, cargo)),
    /mixdog-spawn target mixdog-spawn is cdylib/
  );
  ids['regress@0.10.5'] = 'registry+https://github.com/rust-lang/crates.io-index#regress@0.10.5';
  assert.throws(
    () =>
      pathPackagesOutside({ ...metadata, packages: members }, manifest, (words) =>
        words[0] === 'pkgid' ? ids[words.at(-1)] : cargo(words)
      ),
    /not a path package/
  );
});

test('a program the step cannot remove stops the build, naming the file and what runs it', (t) => {
  const { target } = kept(t);
  write(target, ['debug/.fingerprint/x', 'debug/deps/mixdog.exe']);
  const busy = () => {
    throw Object.assign(new Error('resource busy or locked'), { code: 'EBUSY' });
  };
  assert.throws(
    () => forget(target, { remove: busy, holders: () => ['4242 "D:\\a\\target\\debug\\deps\\mixdog.exe" exec'] }),
    (error) =>
      error.message.includes(join(target, 'debug', 'deps', 'mixdog.exe')) && /EBUSY\): run by 4242 /.test(error.message)
  );
  assert.throws(() => forget(target, { remove: () => {} }), /mixdog\.exe stays after its removal/);
});
