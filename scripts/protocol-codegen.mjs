#!/usr/bin/env node
// Regenerates protocol goldens, session method args, client input corpus (when its protocol inputs changed),
// and typechecks the protocol packages, stopping on the first failure.
//
// Usage: npm run protocol:codegen [-- --client-inputs | --no-client-inputs]
import { spawnSync } from 'node:child_process';
import { existsSync, readFileSync, realpathSync } from 'node:fs';
import { homedir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const CORE_DIR = join(ROOT, 'native', 'core');
const CLIENT_INPUTS_SCRIPT = 'scripts/collect-client-inputs.mjs';
const GOLDEN_ARGS = [
  'nextest',
  'run',
  '-p',
  'mixdog-app-protocol',
  '--test',
  'it',
  '-E',
  'test(/schema_and_typescript_goldens_match/)',
];

export const CLIENT_INPUT_SOURCES = [
  'native/core/crates/mixdog-app-protocol/schema/client_request.json',
  'native/core/crates/mixdog-app-protocol/schema/client_notification.json',
  'packages/protocol-client/src/actions/method-args.generated.mjs',
];

/** Locates cargo-gate.ps1 from explicit env or Cargo's `rustc-wrapper` config (no hard-coded machine paths). */
export function findCargoGateScript(
  env = process.env,
  {
    platform = process.platform,
    cargoHome = env.CARGO_HOME || join(homedir(), '.cargo'),
    fileExists = existsSync,
    readText = (p) => readFileSync(p, 'utf8'),
  } = {}
) {
  if (platform !== 'win32') return null;
  if (env.MIXDOG_CARGO_GATE && fileExists(env.MIXDOG_CARGO_GATE)) return resolve(env.MIXDOG_CARGO_GATE);
  if (env.MIXDOG_CARGO) {
    const match = /([A-Za-z]:[^"'\s]*cargo-gate\.ps1)/i.exec(env.MIXDOG_CARGO);
    if (match && fileExists(match[1])) return resolve(match[1]);
  }
  const cargoConfig = join(cargoHome, 'config.toml');
  if (fileExists(cargoConfig)) {
    try {
      const text = readText(cargoConfig);
      const match = /^\s*rustc-wrapper\s*=\s*['"]([^'"]+)['"]/m.exec(text);
      if (match) {
        const candidate = join(dirname(match[1]), 'cargo-gate.ps1');
        if (fileExists(candidate)) return resolve(candidate);
      }
    } catch {
      // Ignore unreadable cargo config.
    }
  }
  return null;
}

export function buildGoldenStep({
  root = ROOT,
  env = process.env,
  platform = process.platform,
  gatePath = findCargoGateScript(env, { platform }),
} = {}) {
  const stepEnv = { ...env, MIXDOG_UPDATE_PROTOCOL_GOLDEN: '1', __CARGO_TEMPORARY_BUILD_DIR_NEW_LAYOUT_OPT_OUT: '1' };
  const cwd = join(root, 'native', 'core');
  if (gatePath) {
    return {
      label: 'regenerate protocol goldens',
      command: 'pwsh',
      fallbackCommand: 'powershell',
      args: ['-NoLogo', '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', gatePath, ...GOLDEN_ARGS],
      cwd,
      env: stepEnv,
    };
  }
  return {
    label: 'regenerate protocol goldens',
    command: 'cargo',
    args: GOLDEN_ARGS,
    cwd,
    env: stepEnv,
  };
}

function snapshotFiles(root, relPaths, readBytes = (p) => readFileSync(p)) {
  const map = new Map();
  for (const rel of relPaths) {
    const full = join(root, rel);
    try {
      map.set(rel, readBytes(full));
    } catch {
      map.set(rel, null);
    }
  }
  return map;
}

function anyFileChanged(before, after) {
  for (const [rel, prev] of before) {
    const next = after.get(rel);
    if (prev === null && next === null) continue;
    if (prev === null || next === null || !prev.equals(next)) return true;
  }
  return false;
}

function defaultRunStep(step) {
  const options = {
    cwd: step.cwd,
    env: step.env ?? process.env,
    stdio: 'inherit',
    shell: step.shell ?? false,
    windowsHide: true,
  };
  let result = spawnSync(step.command, step.args, options);
  if (result.error?.code === 'ENOENT' && step.fallbackCommand) {
    result = spawnSync(step.fallbackCommand, step.args, options);
  }
  if (result.error) {
    console.error(`[protocol:codegen] failed to start ${step.label}: ${result.error.message}`);
    return 1;
  }
  return result.status ?? 1;
}

function npmStep(root, scriptName, env = process.env, platform = process.platform) {
  if (env.npm_execpath && existsSync(env.npm_execpath)) {
    return {
      label: `npm run ${scriptName}`,
      command: process.execPath,
      args: [env.npm_execpath, 'run', scriptName],
      cwd: root,
    };
  }
  return {
    label: `npm run ${scriptName}`,
    command: 'npm',
    args: ['run', scriptName],
    cwd: root,
    shell: platform === 'win32',
  };
}

export function runProtocolCodegen({
  argv = process.argv.slice(2),
  root = ROOT,
  env = process.env,
  platform = process.platform,
  gatePath = findCargoGateScript(env, { platform }),
  runStep = defaultRunStep,
  fileExists = existsSync,
  readBytes = (p) => readFileSync(p),
  log = console.log,
} = {}) {
  const forceClientInputs = argv.includes('--client-inputs');
  const skipClientInputs = argv.includes('--no-client-inputs');
  const before = snapshotFiles(root, CLIENT_INPUT_SOURCES, readBytes);

  const goldenStep = buildGoldenStep({ root, env, platform, gatePath });
  const initialSteps = [
    goldenStep,
    {
      label: 'node scripts/gen-session-method-args.mjs',
      command: process.execPath,
      args: [join(root, 'scripts', 'gen-session-method-args.mjs')],
      cwd: root,
    },
  ];

  for (const step of initialSteps) {
    log(`[protocol:codegen] ${step.label}`);
    const code = runStep(step);
    if (code !== 0) return code;
  }

  const after = snapshotFiles(root, CLIENT_INPUT_SOURCES, readBytes);
  const clientInputsChanged = anyFileChanged(before, after);
  const hasCollector = fileExists(join(root, CLIENT_INPUTS_SCRIPT));
  if (!skipClientInputs && hasCollector && (forceClientInputs || clientInputsChanged)) {
    const step = {
      label: 'node scripts/collect-client-inputs.mjs --write',
      command: process.execPath,
      args: [join(root, CLIENT_INPUTS_SCRIPT), '--write'],
      cwd: root,
    };
    log(`[protocol:codegen] ${step.label}`);
    const code = runStep(step);
    if (code !== 0) return code;
  } else if (!skipClientInputs && hasCollector) {
    log(
      '[protocol:codegen] skip collect-client-inputs.mjs --write (client request/notification schemas and session method args unchanged; pass --client-inputs to force)'
    );
  }

  const typecheckStep = npmStep(root, 'typecheck:packages', env, platform);
  log(`[protocol:codegen] ${typecheckStep.label}`);
  return runStep(typecheckStep);
}

function isFileEntry(entry) {
  if (!entry || entry === '-') return false;
  try {
    return import.meta.url === pathToFileURL(realpathSync(entry)).href;
  } catch {
    return false;
  }
}

if (import.meta.main ?? isFileEntry(process.argv[1])) {
  if (!existsSync(CORE_DIR)) {
    console.error(`[protocol:codegen] missing ${CORE_DIR}`);
    process.exit(1);
  }
  process.exit(runProtocolCodegen());
}
