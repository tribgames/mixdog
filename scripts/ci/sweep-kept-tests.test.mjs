import assert from 'node:assert/strict';
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  realpathSync,
  renameSync,
  rmSync,
  symlinkSync,
  utimesSync,
  writeFileSync,
} from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import test from 'node:test';

import { sweepKeptTests } from './sweep-kept-tests.mjs';

const LISTED_AT = 200; // seconds
const MADE = ['mixdog_js-1111111111111111', 'it-2222222222222222.exe', 'mixdogd-3333333333333333'];
const EARLIER = ['mixdog_js-aaaaaaaaaaaaaaaa', 'it-bbbbbbbbbbbbbbbb.exe'];

/** A checkout whose target folder holds the test programs of the build that just ended (MADE) and of earlier ones (EARLIER). */
function checkout(t) {
  const root = realpathSync(mkdtempSync(join(tmpdir(), 'kept-tests-')));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const target = join(root, 'target');
  const deps = join(target, 'debug', 'deps');
  const write = (path, { at = 100, bytes = 10 } = {}) => {
    mkdirSync(dirname(path), { recursive: true });
    writeFileSync(path, 'x'.repeat(bytes));
    utimesSync(path, at, at);
  };
  write(join(target, 'debug', '.fingerprint', 'mixdog-js-1111111111111111', 'test-lib-mixdog_js'));
  for (const name of [...MADE, ...EARLIER]) write(join(deps, name));
  const binary = (name) => ({ 'binary-path': join(deps, name) });
  const targets = [
    { name: 'mixdog_js', kind: ['lib'], test: true },
    { name: 'it', kind: ['test'], test: true },
    { name: 'mixdogd', kind: ['bin'], test: true },
    { name: 'probe', kind: ['bin'], test: false },
    { name: 'live', kind: ['test'], test: true, 'required-features': ['live'] },
  ];
  return {
    root,
    target,
    deps,
    write,
    metadata: { workspace_members: ['js'], packages: [{ id: 'js', name: 'mixdog-js', targets }] },
    listing: {
      'rust-binaries': {
        'mixdog-js': binary(MADE[0]),
        'mixdog-js::it': binary(MADE[1]),
        'mixdog-js::bin/mixdogd': binary(MADE[2]),
      },
      'rust-build-meta': {
        'target-directory': target,
        'non-test-binaries': { js: [{ name: 'skill-run-probe', kind: 'bin-exe', path: 'debug/skill-run-probe' }] },
      },
    },
  };
}

/** The log lines of a sweep by `listing`, or by a listing file of `text`. */
function sweep({ root, target, metadata, listing, text = JSON.stringify(listing), remove }) {
  const file = join(root, 'binaries-metadata.json');
  writeFileSync(file, text);
  utimesSync(file, LISTED_AT, LISTED_AT);
  return sweepKeptTests({ target, metadata, file, remove });
}

/** The listing is refused for `why` by a warning alone, which leaves the step's exit code 0, and every file of `folder` stays. */
function refused(build, why, folder = build.deps) {
  const before = readdirSync(folder).sort();
  const lines = sweep(build);
  assert.equal(lines.length, 1);
  assert.match(lines[0], /^::warning::\[sweep-kept-tests\] the listing is refused and nothing is removed: .+$/);
  assert.match(lines[0], why);
  assert.deepEqual(readdirSync(folder).sort(), before);
}

test('the hashed programs the build did not make go, and what it placed or cargo names otherwise stays', (t) => {
  const build = checkout(t);
  const { target, deps, write } = build;
  write(join(target, 'debug', 'skill-run-probe'), { bytes: 80 });
  // a Unix build's own program, and that of an earlier build of it
  write(join(deps, 'skill_run_probe-4444444444444444'), { bytes: 80 });
  write(join(deps, 'skill_run_probe-cccccccccccccccc'), { bytes: 70 });
  const others = ['libmixdog_js-dddddddddddddddd.rlib', `${EARLIER[0]}.d`, 'mixdogd.exe'];
  for (const name of others) write(join(deps, name));
  mkdirSync(join(deps, 'folder-eeeeeeeeeeeeeeee'));
  assert.deepEqual(sweep(build), [`[sweep-kept-tests] ${target}: removed 3 test programs of earlier builds, 0.0 GB`]);
  assert.deepEqual(
    readdirSync(deps).sort(),
    [...MADE, ...others, 'skill_run_probe-4444444444444444', 'folder-eeeeeeeeeeeeeeee'].sort()
  );
  assert.deepEqual(sweep(build), [`[sweep-kept-tests] ${target}: removed 0 test programs of earlier builds, 0.0 GB`]);
});

test("a listing of another checkout's or runner's build removes nothing, there or here", (t) => {
  const [here, there] = [checkout(t), checkout(t)];
  refused({ ...here, listing: there.listing }, /it is of a build in .*, not in /, there.deps);
  refused({ ...here, listing: there.listing }, /it is of a build in /);
  // one that names this target folder, and programs of the other
  const mixed = { ...there.listing, 'rust-build-meta': here.listing['rust-build-meta'] };
  refused({ ...here, listing: mixed }, /is not in the deps folder of a profile of /, there.deps);
});

test('an empty listing and one of a selection of the crates are refused', (t) => {
  const build = checkout(t);
  refused({ ...build, listing: {} }, /it names no test program/);
  refused({ ...build, listing: { ...build.listing, 'rust-binaries': {} } }, /it names no test program/);
  const { 'mixdog-js::it': _, ...selection } = build.listing['rust-binaries'];
  refused(
    { ...build, listing: { ...build.listing, 'rust-binaries': selection } },
    /not of a build of every crate: 1 .* missing, the first mixdog-js::it/
  );
});

test("a listing older than the folder's programs, and one whose programs are not there, are refused", (t) => {
  const build = checkout(t);
  const later = join(build.deps, 'it-ffffffffffffffff.exe');
  build.write(later, { at: LISTED_AT + 1 });
  refused(build, /it-ffffffffffffffff\.exe was written after it, by a later build/);
  rmSync(later);
  rmSync(join(build.deps, MADE[2]));
  refused(build, /mixdogd-3333333333333333 is not there/);
});

test('a listing that cannot be read is refused, its reason on one line', (t) => {
  const build = checkout(t);
  refused({ ...build, text: '' }, /JSON/);
  refused({ ...build, text: 'cargo:\nerror 100%' }, /JSON/);
  refused({ ...build, listing: { ...build.listing, 'rust-binaries': { 'mixdog-js': {} } } }, /./);
});

test('a program that cannot be removed is named and stays, and the others go', (t) => {
  const build = checkout(t);
  const remove = (path) => {
    if (path.endsWith(EARLIER[0])) throw Object.assign(new Error('resource busy or locked'), { code: 'EBUSY' });
    rmSync(path);
  };
  const [summary, ...warnings] = sweep({ ...build, remove });
  assert.match(summary, /removed 1 test programs/);
  assert.deepEqual(warnings.length, 1);
  assert.match(warnings[0], /^::warning::.*mixdog_js-aaaaaaaaaaaaaaaa cannot be removed \(EBUSY\)/);
  assert.deepEqual(readdirSync(build.deps).sort(), [...MADE, EARLIER[0]].sort());
});

test('nothing is removed through a link', (t) => {
  const build = checkout(t);
  const { root, deps } = build;
  const outside = join(root, 'outside');
  renameSync(deps, outside);
  symlinkSync(outside, deps, 'junction');
  refused(build, /link or junction refused/, outside);
  rmSync(deps);
  renameSync(outside, deps);
  // a link among the programs is no program: neither it nor what it names goes
  build.write(join(outside, 'kept'));
  symlinkSync(outside, join(deps, 'it-9999999999999999'), 'junction');
  assert.match(sweep(build)[0], /removed 2 test programs/);
  assert.equal(existsSync(join(deps, 'it-9999999999999999', 'kept')), true);
});
