import assert from 'node:assert/strict';
import { join, resolve } from 'node:path';
import test from 'node:test';
import { CLIENT_INPUT_SOURCES, findCargoGateScript, runProtocolCodegen } from './protocol-codegen.mjs';

test('findCargoGateScript locates cargo-gate.ps1 from env or Cargo rustc-wrapper on Windows', () => {
  const gate = resolve('C:/build/tools/cargo-gate.ps1');
  const cfg = resolve('C:/cargo/config.toml');
  const existing = new Set([gate, cfg]);
  const fileExists = (p) => existing.has(resolve(p));

  assert.equal(findCargoGateScript({ MIXDOG_CARGO_GATE: gate }, { platform: 'linux', fileExists }), null);
  assert.equal(findCargoGateScript({ MIXDOG_CARGO_GATE: gate }, { platform: 'win32', fileExists }), gate);
  assert.equal(
    findCargoGateScript(
      { MIXDOG_CARGO: `pwsh -File ${gate}` },
      { platform: 'win32', cargoHome: 'C:/none', fileExists }
    ),
    gate
  );
  assert.equal(
    findCargoGateScript(
      {},
      {
        platform: 'win32',
        cargoHome: 'C:/cargo',
        fileExists,
        readText: () => "[build]\nrustc-wrapper = 'C:/build/tools/rustc-slot.exe'\n",
      }
    ),
    gate
  );
});

test('runProtocolCodegen runs steps in order, includes collect-client-inputs when schemas change, and stops on failure', () => {
  const root = resolve('/repo');
  const gatePath = resolve('C:/build/tools/cargo-gate.ps1');
  let schemaBytes = Buffer.from('v1');
  const files = new Map(CLIENT_INPUT_SOURCES.map((rel) => [join(root, rel), Buffer.from('same')]));
  files.set(join(root, CLIENT_INPUT_SOURCES[0]), schemaBytes);

  const ran = [];
  const code = runProtocolCodegen({
    argv: [],
    root,
    env: {},
    platform: 'win32',
    gatePath,
    fileExists: () => true,
    readBytes: (p) => files.get(p),
    log: () => {},
    runStep: (step) => {
      ran.push(step);
      if (ran.length === 1) {
        schemaBytes = Buffer.from('v2');
        files.set(join(root, CLIENT_INPUT_SOURCES[0]), schemaBytes);
      }
      return 0;
    },
  });

  assert.equal(code, 0);
  assert.deepEqual(
    ran.map((s) => s.label),
    [
      'regenerate protocol goldens',
      'node scripts/gen-session-method-args.mjs',
      'node scripts/collect-client-inputs.mjs --write',
      'npm run typecheck:packages',
    ]
  );
  assert.equal(ran[0].env.MIXDOG_UPDATE_PROTOCOL_GOLDEN, '1');
  assert.ok(ran[0].args.includes(gatePath));
  assert.ok(ran[0].args.includes('test(/schema_and_typescript_goldens_match/)'));

  const stopped = [];
  const failCode = runProtocolCodegen({
    argv: ['--client-inputs'],
    root,
    env: {},
    platform: 'win32',
    gatePath,
    fileExists: () => true,
    readBytes: (p) => files.get(p),
    log: () => {},
    runStep: (step) => {
      stopped.push(step.label);
      return stopped.length === 2 ? 7 : 0;
    },
  });
  assert.equal(failCode, 7);
  assert.deepEqual(stopped, ['regenerate protocol goldens', 'node scripts/gen-session-method-args.mjs']);
});

test('runProtocolCodegen skips collect-client-inputs when client schemas and method args are unchanged', () => {
  const root = resolve('/repo');
  const files = new Map(CLIENT_INPUT_SOURCES.map((rel) => [join(root, rel), Buffer.from('unchanged')]));
  const ran = [];
  const code = runProtocolCodegen({
    argv: [],
    root,
    env: {},
    platform: 'linux',
    gatePath: null,
    fileExists: () => true,
    readBytes: (p) => files.get(p),
    log: () => {},
    runStep: (step) => {
      ran.push(step.label);
      return 0;
    },
  });
  assert.equal(code, 0);
  assert.deepEqual(ran, [
    'regenerate protocol goldens',
    'node scripts/gen-session-method-args.mjs',
    'npm run typecheck:packages',
  ]);
});
