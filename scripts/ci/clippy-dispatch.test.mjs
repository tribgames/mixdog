import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

const ROOT = resolve(fileURLToPath(new URL('../..', import.meta.url)));
const DISPATCH_SRC = join(ROOT, 'scripts/ci/clippy-dispatch.rs');
const EXE = process.platform === 'win32' ? '.exe' : '';

// Tiny stub binary used in place of both `rustc` and `clippy-driver`: prints a JSON record of its role, args and whether
// RUSTC_BOOTSTRAP was set to stdout, emits STUB_STDERR to stderr, and exits with STUB_EXIT.
const STUB_SRC = `
use std::env;
use std::io::{self, Write};
use std::process::exit;

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\\\\""),
            '\\\\' => out.push_str("\\\\\\\\"),
            '\\n' => out.push_str("\\\\n"),
            '\\r' => out.push_str("\\\\r"),
            '\\t' => out.push_str("\\\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn main() {
    let role = env::var("STUB_ROLE").unwrap_or_else(|_| {
        let exe = env::args().next().unwrap_or_default();
        let file = std::path::Path::new(&exe)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("");
        if file.contains("clippy") { "clippy".into() } else { "rustc".into() }
    });
    let args: Vec<String> = env::args().skip(1).map(|a| json_escape(&a)).collect();
    let bootstrap = env::var_os("RUSTC_BOOTSTRAP").is_some();
    println!(
        "{{\\"role\\":{},\\"bootstrap\\":{},\\"args\\":[{}]}}",
        json_escape(&role),
        bootstrap,
        args.join(",")
    );
    if let Ok(text) = env::var("STUB_STDERR") {
        if !text.is_empty() {
            let mut err = io::stderr().lock();
            let _ = err.write_all(text.as_bytes());
            let _ = err.flush();
        }
    }
    let code = env::var("STUB_EXIT")
        .ok()
        .and_then(|v| v.parse::<i32>().ok())
        .unwrap_or(0);
    exit(code);
}
`;

let workDir;
let wrapperBin;
let rustcStub;
let clippyStub;

test.before(() => {
  workDir = mkdtempSync(join(tmpdir(), 'clippy-dispatch-'));
  wrapperBin = join(workDir, `clippy-dispatch${EXE}`);
  rustcStub = join(workDir, `fake-rustc${EXE}`);
  clippyStub = join(workDir, `fake-clippy-driver${EXE}`);
  const stubFile = join(workDir, 'stub.rs');
  writeFileSync(stubFile, STUB_SRC);
  // Run rustc with cwd outside the repository so rust-toolchain.toml is not consulted and no download occurs.
  execFileSync('rustc', ['--edition', '2021', '-O', DISPATCH_SRC, '-o', wrapperBin], { cwd: workDir, stdio: 'pipe' });
  execFileSync('rustc', ['--edition', '2021', stubFile, '-o', rustcStub], { cwd: workDir, stdio: 'pipe' });
  execFileSync('rustc', ['--edition', '2021', stubFile, '-o', clippyStub], { cwd: workDir, stdio: 'pipe' });
});

test.after(() => {
  if (workDir) rmSync(workDir, { recursive: true, force: true });
});

function runWrapper(args, envOverrides = {}) {
  const env = { ...process.env };
  delete env.CARGO_CFG_TARGET_OS;
  delete env.CARGO_PKG_NAME;
  delete env.RUSTC_BOOTSTRAP;
  delete env.MIXDOG_CLIPPY_DRIVER;
  delete env.MIXDOG_CLIPPY_ALL_TARGETS;
  delete env.MIXDOG_CLIPPY_LIB_TARGETS;
  delete env.MIXDOG_CLIPPY_WARNINGS_FILE;
  delete env.STUB_STDERR;
  delete env.STUB_EXIT;
  delete env.STUB_ROLE;
  Object.assign(env, envOverrides);
  for (const [k, v] of Object.entries(envOverrides)) {
    if (v === undefined) delete env[k];
  }
  const result = spawnSync(wrapperBin, args, { env, encoding: 'utf8' });
  let record = null;
  if (result.stdout?.trim().startsWith('{')) {
    record = JSON.parse(result.stdout.trim());
  }
  return { ...result, record };
}

function baseEnv(warnFile, extra = {}) {
  return {
    MIXDOG_CLIPPY_DRIVER: clippyStub,
    MIXDOG_CLIPPY_ALL_TARGETS: 'pkg-daemon',
    MIXDOG_CLIPPY_LIB_TARGETS: 'pkg-dep, pkg-macro',
    MIXDOG_CLIPPY_WARNINGS_FILE: warnFile,
    ...extra,
  };
}

test('probes and build-script environment checks bypass clippy-driver and stay plain stable', () => {
  const warnFile = join(workDir, 'probe-warnings.log');
  rmSync(warnFile, { force: true });
  for (const [label, args, extraEnv] of [
    ['-vV', [rustcStub, '-vV'], { CARGO_PKG_NAME: 'pkg-daemon' }],
    ['--version', [rustcStub, '--version'], { CARGO_PKG_NAME: 'pkg-daemon' }],
    ['--print', [rustcStub, '--print=cfg'], { CARGO_PKG_NAME: 'pkg-daemon' }],
    ['stdin -', [rustcStub, '--crate-name', '___', '-'], { CARGO_PKG_NAME: 'pkg-daemon' }],
    [
      'CARGO_CFG_TARGET_OS build-script probe',
      [rustcStub, '--crate-name', 'pkg_daemon', '--crate-type', 'lib', 'src/lib.rs'],
      { CARGO_PKG_NAME: 'pkg-daemon', CARGO_CFG_TARGET_OS: 'linux' },
    ],
  ]) {
    const res = runWrapper(args, baseEnv(warnFile, extraEnv));
    assert.equal(res.status, 0, label);
    assert.equal(res.record?.role, 'rustc', `${label} must run plain rustc`);
    assert.equal(res.record?.bootstrap, false, `${label} must never set RUSTC_BOOTSTRAP`);
    assert.ok(
      res.record.args.every((a) => !a.startsWith('-Z')),
      `${label} must never pass -Z flags`
    );
  }
  assert.equal(existsSync(warnFile), false);
});

test('routes ALL_TARGETS to clippy-driver on every target and LIB_TARGETS on lib/proc-macro/build-script only', () => {
  const warnFile = join(workDir, 'route-warnings.log');
  rmSync(warnFile, { force: true });
  const cases = [
    // pkg-daemon (ALL_TARGETS): every target goes to clippy-driver
    ['daemon lib', 'pkg-daemon', ['--crate-name', 'pkg_daemon', '--crate-type', 'lib', 'src/lib.rs'], 'clippy'],
    ['daemon bin', 'pkg-daemon', ['--crate-name', 'mixdogd', '--crate-type', 'bin', 'src/main.rs'], 'clippy'],
    ['daemon --test', 'pkg-daemon', ['--crate-name', 'daemon_it', '--test', 'tests/it.rs'], 'clippy'],
    [
      'daemon build script',
      'pkg-daemon',
      ['--crate-name', 'build_script_build', '--crate-type', 'bin', 'build.rs'],
      'clippy',
    ],
    // pkg-dep / pkg-macro (LIB_TARGETS): lib, proc-macro, build script -> clippy; --test and bin -> plain rustc
    ['dep lib', 'pkg-dep', ['--crate-name', 'pkg_dep', '--crate-type', 'lib', 'src/lib.rs'], 'clippy'],
    ['dep rlib=', 'pkg-dep', ['--crate-name=pkg_dep', '--crate-type=rlib', 'src/lib.rs'], 'clippy'],
    ['macro proc-macro', 'pkg-macro', ['--crate-name', 'pkg_macro', '--crate-type', 'proc-macro', 'src/lib.rs'], 'clippy'],
    [
      'dep build script',
      'pkg-dep',
      ['--crate-name', 'build_script_build', '--crate-type', 'bin', 'build.rs'],
      'clippy',
    ],
    ['dep --test', 'pkg-dep', ['--crate-name', 'dep_it', '--test', 'tests/it.rs'], 'rustc'],
    ['dep bin', 'pkg-dep', ['--crate-name', 'dep_cli', '--crate-type', 'bin', 'src/main.rs'], 'rustc'],
    // outside package / unset CARGO_PKG_NAME -> plain rustc
    ['outside lib', 'pkg-outside', ['--crate-name', 'pkg_outside', '--crate-type', 'lib', 'src/lib.rs'], 'rustc'],
    ['unset pkg', undefined, ['--crate-name', 'unknown', '--crate-type', 'lib', 'src/lib.rs'], 'rustc'],
  ];

  for (const [label, pkg, targetArgs, expectedRole] of cases) {
    const res = runWrapper([rustcStub, ...targetArgs], baseEnv(warnFile, { CARGO_PKG_NAME: pkg }));
    assert.equal(res.status, 0, `${label}: ${res.stderr}`);
    assert.equal(res.record?.role, expectedRole, label);
    assert.equal(res.record?.bootstrap, false, `${label}: never sets RUSTC_BOOTSTRAP`);
    assert.ok(
      res.record.args.every((a) => !a.startsWith('-Z')),
      `${label}: never injects -Z flags`
    );
    if (expectedRole === 'clippy') {
      assert.equal(res.record.args[0], rustcStub, `${label}: clippy-driver receives rustc as first arg`);
      assert.deepEqual(res.record.args.slice(1), targetArgs, label);
    } else {
      assert.deepEqual(res.record.args, targetArgs, label);
    }
  }
  assert.equal(existsSync(warnFile), false);
});

test('forwards stderr verbatim and records JSON and plain-text clippy warnings while ignoring non-warnings', () => {
  const warnFile = join(workDir, 'detect-warnings.log');
  rmSync(warnFile, { force: true });

  // Non-warning JSON (artifact + error + note) must not create the warnings file
  const nonWarnStderr = [
    '{"$message_type":"artifact","artifact":"target/lib.rmeta","emit":"metadata"}',
    '{"$message_type":"diagnostic","message":"nested {\\"level\\":\\"warning\\"}","level":"note"}',
    'note: some plain note',
  ].join('\n') + '\n';
  const clean = runWrapper(
    [rustcStub, '--crate-name', 'pkg_dep', '--crate-type', 'lib', 'src/lib.rs'],
    baseEnv(warnFile, { CARGO_PKG_NAME: 'pkg-dep', STUB_STDERR: nonWarnStderr })
  );
  assert.equal(clean.status, 0);
  assert.equal(clean.stderr, nonWarnStderr);
  assert.equal(existsSync(warnFile), false);

  // JSON diagnostic warning -> forwarded verbatim, exit 0, recorded in warnings file
  const jsonWarn =
    '{"$message_type":"diagnostic","message":"length comparison to zero","level":"warning","spans":[]}\n';
  const withJsonWarn = runWrapper(
    [rustcStub, '--crate-name', 'daemon_it', '--test', 'tests/it.rs'],
    baseEnv(warnFile, { CARGO_PKG_NAME: 'pkg-daemon', STUB_STDERR: jsonWarn })
  );
  assert.equal(withJsonWarn.status, 0);
  assert.equal(withJsonWarn.stderr, jsonWarn);
  assert.equal(readFileSync(warnFile, 'utf8').trim(), 'pkg-daemon (daemon_it)');

  // Plain text warning -> forwarded verbatim and appended
  const plainWarn = 'warning: unused variable: `x`\n';
  const withPlainWarn = runWrapper(
    [rustcStub, '--crate-name', 'build_script_build', '--crate-type', 'bin', 'build.rs'],
    baseEnv(warnFile, { CARGO_PKG_NAME: 'pkg-dep', STUB_STDERR: plainWarn })
  );
  assert.equal(withPlainWarn.status, 0);
  assert.equal(withPlainWarn.stderr, plainWarn);
  assert.deepEqual(readFileSync(warnFile, 'utf8').trim().split(/\r?\n/), [
    'pkg-daemon (daemon_it)',
    'pkg-dep (build_script_build)',
  ]);
});

test('propagates compiler exit codes and fails on missing arguments or driver', () => {
  const warnFile = join(workDir, 'exit-warnings.log');
  rmSync(warnFile, { force: true });

  const noArgs = runWrapper([], baseEnv(warnFile));
  assert.equal(noArgs.status, 2);
  assert.match(noArgs.stderr, /no compiler given/);

  const noDriver = runWrapper(
    [rustcStub, '--crate-name', 'pkg_daemon', '--crate-type', 'lib', 'src/lib.rs'],
    baseEnv(warnFile, { CARGO_PKG_NAME: 'pkg-daemon', MIXDOG_CLIPPY_DRIVER: '' })
  );
  assert.equal(noDriver.status, 2);
  assert.match(noDriver.stderr, /MIXDOG_CLIPPY_DRIVER is not set/);

  const clippyFail = runWrapper(
    [rustcStub, '--crate-name', 'pkg_daemon', '--crate-type', 'lib', 'src/lib.rs'],
    baseEnv(warnFile, { CARGO_PKG_NAME: 'pkg-daemon', STUB_EXIT: '101' })
  );
  assert.equal(clippyFail.status, 101);

  const rustcFail = runWrapper(
    [rustcStub, '--crate-name', 'pkg_outside', '--crate-type', 'lib', 'src/lib.rs'],
    baseEnv(warnFile, { CARGO_PKG_NAME: 'pkg-outside', STUB_EXIT: '42' })
  );
  assert.equal(rustcFail.status, 42);
});

test('fails the compile when a warning is emitted and MIXDOG_CLIPPY_WARNINGS_FILE cannot be opened or is unset', () => {
  const jsonWarn = '{"$message_type":"diagnostic","message":"warn","level":"warning"}\n';

  // Non-existent parent directory -> OpenOptions::open fails -> must exit non-zero, never drop warning
  const missingDirFile = join(workDir, 'no-such-parent-dir', 'warnings.log');
  const badPath = runWrapper(
    [rustcStub, '--crate-name', 'pkg_daemon', '--crate-type', 'lib', 'src/lib.rs'],
    baseEnv(missingDirFile, { CARGO_PKG_NAME: 'pkg-daemon', STUB_STDERR: jsonWarn })
  );
  assert.notEqual(badPath.status, 0, 'unwritable warnings file must fail the compile');
  assert.match(badPath.stderr, /cannot record warning/);

  // Existing directory path -> OpenOptions::open fails -> must exit non-zero
  const dirPath = join(workDir, 'is-a-directory');
  mkdirSync(dirPath, { recursive: true });
  const isDir = runWrapper(
    [rustcStub, '--crate-name', 'pkg_daemon', '--crate-type', 'lib', 'src/lib.rs'],
    baseEnv(dirPath, { CARGO_PKG_NAME: 'pkg-daemon', STUB_STDERR: jsonWarn })
  );
  assert.notEqual(isDir.status, 0, 'directory as warnings file must fail the compile');
  assert.match(isDir.stderr, /cannot record warning/);

  // Unset MIXDOG_CLIPPY_WARNINGS_FILE when warning emitted -> must exit non-zero
  const unsetPath = runWrapper(
    [rustcStub, '--crate-name', 'pkg_daemon', '--crate-type', 'lib', 'src/lib.rs'],
    baseEnv(undefined, { CARGO_PKG_NAME: 'pkg-daemon', STUB_STDERR: jsonWarn })
  );
  assert.notEqual(unsetPath.status, 0, 'unset warnings file must fail the compile on warning');
  assert.match(unsetPath.stderr, /MIXDOG_CLIPPY_WARNINGS_FILE is not set/);
});
