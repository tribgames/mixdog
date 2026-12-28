import { createHash } from 'node:crypto';
import { mkdir, readFile, readdir, stat, writeFile } from 'node:fs/promises';
import { dirname, join, posix, relative, resolve, sep } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { rendererDependencyFiles } from './renderer-dependencies.mjs';
import { mapPool } from './map-pool.mjs';

const relayDir = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const desktopDir = resolve(relayDir, '../desktop');
const repoRoot = resolve(relayDir, '../..');
const schemaVersion = 1;
const defaultStatePath = join(relayDir, '.cache', 'deploy-dev-state.json');
const defaultPlanPath = join(relayDir, '.cache', 'deploy-dev-plan.json');
const desktopPackageManifest = join(desktopDir, 'package.json');
const ignoredSource =
  /(?:^|[\\/])(?:node_modules|out|dist|target|\.cache|\.runtime)(?:[\\/]|$)|(?:^|[\\/]).*\.(?:test|spec)\.[^.]+$/i;

export const PRODUCTION_RELAY_DOMAIN = '192-255-139-161.sslip.io';
export const PRODUCTION_RELAY_PORT = 443;
export const PRODUCTION_RELAY_INSTALL_DIR = '/opt/mixdog-relay';
export const PRODUCTION_RELAY_DATA_DIR = '/var/lib/mixdog-relay';
export const PRODUCTION_RELAY_TLS_ROOT = '/etc/letsencrypt';
export const PRODUCTION_RELAY_SERVICE = 'mixdog-relay';
export const PRODUCTION_RELAY_LOCK_FILE = '/run/mixdog-relay-deploy.lock';

export const DEV_RELAY_TARGET = Object.freeze({
  domain: `dev.${PRODUCTION_RELAY_DOMAIN}`,
  port: 8443,
  origin: `https://dev.${PRODUCTION_RELAY_DOMAIN}:8443`,
  wsUrl: `wss://dev.${PRODUCTION_RELAY_DOMAIN}:8443`,
  installDir: '/opt/mixdog-relay-dev',
  dataDir: '/var/lib/mixdog-relay-dev',
  tlsDir: '/etc/mixdog-relay-dev/tls',
  serviceName: 'mixdog-relay-dev',
  serviceUser: 'mixdog-relay-dev',
  lockFile: '/run/mixdog-relay-dev-deploy.lock',
  uploadDir: '/root/relay-dev-upload',
  uploadArchive: '/root/relay-dev-upload.tgz',
  remoteTool: '/root/mixdog-relay-dev-tool',
  deployScript: 'deploy/deploy-dev-release.sh',
});

const DOMAIN_PATTERN = /^[A-Za-z0-9](?:[A-Za-z0-9-]*[A-Za-z0-9])?(?:\.[A-Za-z0-9](?:[A-Za-z0-9-]*[A-Za-z0-9])?)+$/;
const SERVICE_NAME_PATTERN = /^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$/;

function normalizeDomain(value) {
  return String(value || '')
    .trim()
    .toLowerCase()
    .replace(/\.+$/, '');
}

function normalizePosixPath(value, label) {
  const raw = String(value || '').trim();
  if (!raw.startsWith('/')) {
    throw new Error(`Dev relay ${label} must be an absolute Linux path (got "${raw}").`);
  }
  const normalized = posix.normalize(raw).replace(/\/+$/, '') || '/';
  if (normalized === '/') {
    throw new Error(`Dev relay ${label} must not be "/".`);
  }
  return normalized;
}

function sameOrInsidePosixPath(candidate, forbidden) {
  return candidate === forbidden || candidate.startsWith(`${forbidden}/`);
}

/**
 * Resolves and validates the development relay target for local deploys.
 * Refuses any target that resolves to the production relay domain, directories,
 * TLS store, lock file, or systemd service unit.
 */
export function resolveDevRelayTarget({
  productionDomain = PRODUCTION_RELAY_DOMAIN,
  extraProductionDomains = [],
  domain = DEV_RELAY_TARGET.domain,
  port = DEV_RELAY_TARGET.port,
  installDir = DEV_RELAY_TARGET.installDir,
  dataDir = DEV_RELAY_TARGET.dataDir,
  tlsDir = DEV_RELAY_TARGET.tlsDir,
  serviceName = DEV_RELAY_TARGET.serviceName,
  serviceUser = DEV_RELAY_TARGET.serviceUser,
  lockFile = DEV_RELAY_TARGET.lockFile,
  uploadDir = DEV_RELAY_TARGET.uploadDir,
  uploadArchive = DEV_RELAY_TARGET.uploadArchive,
  remoteTool = DEV_RELAY_TARGET.remoteTool,
  deployScript = DEV_RELAY_TARGET.deployScript,
} = {}) {
  const resolvedDomain = normalizeDomain(domain);
  if (!DOMAIN_PATTERN.test(resolvedDomain)) {
    throw new Error(`Dev relay domain "${domain}" is invalid.`);
  }
  const resolvedPort = Number(port);
  if (!Number.isInteger(resolvedPort) || resolvedPort < 1 || resolvedPort > 65535) {
    throw new Error(`Dev relay port "${port}" must be an integer in 1..65535.`);
  }
  if (resolvedPort === PRODUCTION_RELAY_PORT) {
    throw new Error(`Refusing production relay port ${PRODUCTION_RELAY_PORT} for a dev relay target.`);
  }
  if (resolvedPort < 1024) {
    throw new Error(`Dev relay port "${port}" must be an unprivileged port in 1024..65535.`);
  }

  const forbiddenDomains = new Set(
    [
      PRODUCTION_RELAY_DOMAIN,
      productionDomain,
      ...(Array.isArray(extraProductionDomains) ? extraProductionDomains : []),
    ]
      .map(normalizeDomain)
      .filter(Boolean)
  );
  if (forbiddenDomains.has(resolvedDomain)) {
    throw new Error(
      `Refusing to deploy locally to production relay domain "${resolvedDomain}". ` +
        'Production relay deployments are owned exclusively by release CI (.github/workflows/release.yml).'
    );
  }

  const resolvedInstallDir = normalizePosixPath(installDir, 'installDir');
  const resolvedDataDir = normalizePosixPath(dataDir, 'dataDir');
  const resolvedTlsDir = normalizePosixPath(tlsDir, 'tlsDir');
  const resolvedLockFile = normalizePosixPath(lockFile, 'lockFile');
  const resolvedUploadDir = normalizePosixPath(uploadDir, 'uploadDir');
  const resolvedUploadArchive = normalizePosixPath(uploadArchive, 'uploadArchive');
  const resolvedRemoteTool = normalizePosixPath(remoteTool, 'remoteTool');

  if (sameOrInsidePosixPath(resolvedInstallDir, PRODUCTION_RELAY_INSTALL_DIR)) {
    throw new Error(`Refusing to deploy locally to production relay install directory "${resolvedInstallDir}".`);
  }
  if (sameOrInsidePosixPath(resolvedDataDir, PRODUCTION_RELAY_DATA_DIR)) {
    throw new Error(`Refusing to deploy locally to production relay data directory "${resolvedDataDir}".`);
  }
  if (sameOrInsidePosixPath(resolvedTlsDir, PRODUCTION_RELAY_TLS_ROOT)) {
    throw new Error(`Refusing to share production certbot/TLS directory "${resolvedTlsDir}".`);
  }
  if (resolvedLockFile === PRODUCTION_RELAY_LOCK_FILE) {
    throw new Error(`Refusing to share production deploy lock file "${resolvedLockFile}".`);
  }
  if (
    sameOrInsidePosixPath(resolvedUploadDir, '/root/relay-upload') ||
    sameOrInsidePosixPath(resolvedUploadArchive, '/root/relay-upload.tgz') ||
    sameOrInsidePosixPath(resolvedRemoteTool, '/root/mixdog-relay-tool') ||
    sameOrInsidePosixPath(resolvedUploadDir, PRODUCTION_RELAY_INSTALL_DIR) ||
    sameOrInsidePosixPath(resolvedUploadDir, PRODUCTION_RELAY_DATA_DIR) ||
    sameOrInsidePosixPath(resolvedUploadArchive, PRODUCTION_RELAY_INSTALL_DIR) ||
    sameOrInsidePosixPath(resolvedUploadArchive, PRODUCTION_RELAY_DATA_DIR) ||
    sameOrInsidePosixPath(resolvedRemoteTool, PRODUCTION_RELAY_INSTALL_DIR) ||
    sameOrInsidePosixPath(resolvedRemoteTool, PRODUCTION_RELAY_DATA_DIR) ||
    sameOrInsidePosixPath(resolvedLockFile, PRODUCTION_RELAY_INSTALL_DIR) ||
    sameOrInsidePosixPath(resolvedLockFile, PRODUCTION_RELAY_DATA_DIR)
  ) {
    throw new Error('Refusing to reuse production staging or install paths for a dev relay deploy.');
  }

  const resolvedService = String(serviceName || '')
    .trim()
    .replace(/\.service$/i, '');
  if (!SERVICE_NAME_PATTERN.test(resolvedService)) {
    throw new Error(`Dev relay service name "${serviceName}" is invalid.`);
  }
  if (resolvedService === PRODUCTION_RELAY_SERVICE) {
    throw new Error(`Refusing to target production systemd unit "${PRODUCTION_RELAY_SERVICE}".`);
  }
  const resolvedUser = String(serviceUser || '').trim();
  if (!SERVICE_NAME_PATTERN.test(resolvedUser) || resolvedUser === PRODUCTION_RELAY_SERVICE) {
    throw new Error(`Dev relay service user "${serviceUser}" must be distinct from "${PRODUCTION_RELAY_SERVICE}".`);
  }
  const resolvedDeployScript = String(deployScript || '').trim();
  if (
    !resolvedDeployScript ||
    resolvedDeployScript.endsWith('/deploy-release.sh') ||
    resolvedDeployScript === 'deploy-release.sh'
  ) {
    throw new Error(`Refusing to invoke production deploy script "${resolvedDeployScript}" from local deploy.`);
  }

  const hostPort = `${resolvedDomain}:${resolvedPort}`;
  return {
    domain: resolvedDomain,
    port: resolvedPort,
    origin: `https://${hostPort}`,
    wsUrl: `wss://${hostPort}`,
    installDir: resolvedInstallDir,
    dataDir: resolvedDataDir,
    tlsDir: resolvedTlsDir,
    serviceName: resolvedService,
    serviceUser: resolvedUser,
    lockFile: resolvedLockFile,
    uploadDir: resolvedUploadDir,
    uploadArchive: resolvedUploadArchive,
    remoteTool: resolvedRemoteTool,
    deployScript: resolvedDeployScript,
  };
}

export const rendererInputs = [
  join(desktopDir, 'src', 'renderer'),
  join(desktopDir, 'src', 'shared'),
  join(desktopDir, 'vendor'),
  join(desktopDir, 'electron.vite.config.ts'),
  desktopPackageManifest,
  join(desktopDir, 'package-lock.json'),
  join(relayDir, 'scripts', 'stage-web.mjs'),
];

// What the relay binary is built from; scripts/deploy-remote.ps1 matches a CI build against the same list.
export const relayInputs = [
  join(repoRoot, 'rust-toolchain.toml'),
  ...['mixdog-relay', 'mixdog-js', 'mixdog-fsio', 'mixdog-rt', 'mixdog-workspace-hack'].map((crate) =>
    join(repoRoot, 'native', 'core', 'crates', crate)
  ),
  join(repoRoot, 'native', 'core', 'vendor', 'regress'),
  join(repoRoot, 'native', 'core', 'vendor', 'icu_collator'),
  join(repoRoot, 'native', 'core', 'vendor', 'tokio'),
  join(repoRoot, 'native', 'core', 'Cargo.toml'),
  join(repoRoot, 'native', 'core', 'Cargo.lock'),
  join(relayDir, 'deploy'),
];

function parseArgs(argv) {
  return Object.fromEntries(
    argv
      .map((entry) => {
        const match = /^--([^=]+)=(.*)$/s.exec(entry);
        return match ? [match[1], match[2]] : ['', ''];
      })
      .filter(([name]) => name)
  );
}

async function walkFiles(input, files = [], knownType = '') {
  if (ignoredSource.test(input)) return files;
  let type = knownType;
  if (!type) {
    try {
      const metadata = await stat(input);
      if (metadata.isDirectory()) type = 'directory';
      else type = metadata.isFile() ? 'file' : 'other';
    } catch (error) {
      if (error?.code === 'ENOENT') return files;
      throw error;
    }
  }
  if (type === 'file') {
    files.push(input);
    return files;
  }
  if (type !== 'directory') return files;
  const entries = await readdir(input, { withFileTypes: true });
  entries.sort((left, right) => left.name.localeCompare(right.name));
  for (const entry of entries) {
    const path = join(input, entry.name);
    if (entry.isFile() && !ignoredSource.test(path)) files.push(path);
    else if (entry.isDirectory()) await walkFiles(path, files, 'directory');
    else await walkFiles(path, files);
  }
  return files;
}

export function rendererManifestForFingerprint(manifest) {
  const normalized = structuredClone(manifest);
  delete normalized.scripts;
  // dev-fast-snapshot patches packageManager on the frozen copy so electron-builder traverses junctions;
  // ignore that synthetic field so snapshot and live deploys share the same renderer fingerprint.
  if (normalized.packageManager === 'traversal@0.0.0') delete normalized.packageManager;
  return normalized;
}

export async function fingerprint(inputs, { followImports = false } = {}) {
  const initial = [];
  for (const input of inputs) await walkFiles(input, initial);
  const files = followImports ? await rendererDependencyFiles(initial) : [...new Set(initial)];
  files.sort((left, right) => left.localeCompare(right));
  const details = new Array(files.length);
  await mapPool(files, 16, async (file, index) => {
    const [metadata, contents] = await Promise.all([stat(file), readFile(file)]);
    details[index] = {
      file,
      metadata,
      contents:
        resolve(file) === desktopPackageManifest
          ? Buffer.from(JSON.stringify(rendererManifestForFingerprint(JSON.parse(contents.toString('utf8')))))
          : contents,
    };
  });
  const hash = createHash('sha256');
  let newestMtimeMs = 0;
  for (const { file, metadata, contents } of details) {
    newestMtimeMs = Math.max(newestMtimeMs, metadata.mtimeMs);
    hash.update(relative(repoRoot, file).replaceAll(sep, '/'));
    hash.update('\0');
    hash.update(contents);
    hash.update('\0');
  }
  return { hash: hash.digest('hex'), newestMtimeMs, fileCount: files.length };
}

async function readJson(path) {
  try {
    return JSON.parse(await readFile(path, 'utf8'));
  } catch (error) {
    if (error?.code === 'ENOENT') return null;
    throw error;
  }
}

async function rendererOutputFresh(newestMtimeMs) {
  try {
    return (await stat(join(desktopDir, 'out', 'renderer', 'index.html'))).mtimeMs >= newestMtimeMs;
  } catch (error) {
    if (error?.code === 'ENOENT') return false;
    throw error;
  }
}

export function decideDeployPlan({ previous, renderer, relay, outputFresh, targetOrigin = '' }) {
  const currentState = previous?.schemaVersion === schemaVersion ? previous : null;
  const target = String(targetOrigin || '').trim();
  const targetChanged = Boolean(target) && (currentState?.targetOrigin || '') !== target;
  const rendererChanged = currentState?.rendererHash !== renderer.hash || targetChanged;
  const relayChanged = currentState?.relayHash !== relay.hash || targetChanged;
  return {
    rendererChanged,
    relayChanged,
    rendererBuild: rendererChanged && !outputFresh,
    stageRenderer: rendererChanged,
    fetchRelayBinary: relayChanged,
    deploy: rendererChanged || relayChanged,
  };
}

export function planRelayManualSteps({
  dirtyFiles = [],
  branch = '',
  headSha = '',
  headPushed = false,
  ghAvailable = true,
  deployCommand = 'npm run deploy:vps',
  rendererDeploying = false,
  fastDirect = false,
} = {}) {
  const cleanDirty = [...new Set(dirtyFiles.map((entry) => String(entry).trim()).filter(Boolean))];
  const pushTarget = branch && branch !== 'HEAD' ? `origin ${branch}` : 'origin HEAD';
  const shortSha = headSha ? headSha.slice(0, 8) : '<commit-sha>';
  const refArg = headSha || '<pushed-sha>';
  const localCmd = `pwsh -NoLogo -NoProfile -ExecutionPolicy Bypass -File scripts/deploy-remote.ps1 -LocalRelayBuild${fastDirect ? ' -FastDirect' : ''}`;

  let reason = 'missing-ci-artifact';
  let summary = '';
  const steps = [];

  if (!ghAvailable) {
    reason = 'gh-missing';
    summary =
      'GitHub CLI (`gh`) is unavailable, so no CI relay artifact can be queried or downloaded for the changed relay sources.';
    if (cleanDirty.length > 0) {
      steps.push(`Commit the changed relay sources (${cleanDirty.join(', ')})`);
    }
    if (cleanDirty.length > 0 || !headPushed) {
      steps.push(`Push the commit: git push ${pushTarget}`);
    }
    steps.push('Install/authenticate GitHub CLI (`gh auth login`) or trigger mixdogd-build.yml in GitHub Actions');
    steps.push(`Re-run the deploy once the workflow succeeds: ${deployCommand}`);
  } else if (cleanDirty.length > 0) {
    reason = 'uncommitted-relay-changes';
    summary = `Relay sources have uncommitted/untracked changes (${cleanDirty.join(', ')}); no CI build can match them.`;
    const quotedFiles = cleanDirty.map((file) => (/\s/.test(file) ? `"${file}"` : file)).join(' ');
    steps.push(`Commit the relay source changes:\n     git add -- ${quotedFiles}\n     git commit -m "update relay"`);
    steps.push(`Push the branch:\n     git push ${pushTarget}`);
    steps.push(
      'Dispatch the Linux relay CI build for the pushed commit:\n     gh workflow run mixdogd-build.yml -f ref=$(git rev-parse HEAD)'
    );
    steps.push('Wait for the workflow run to finish:\n     gh run watch');
    steps.push(`Re-run the deploy:\n     ${deployCommand}`);
  } else if (!headPushed) {
    reason = 'unpushed-relay-commit';
    summary = `Relay changes are committed in ${shortSha} but not pushed to origin; CI cannot build an unpushed commit.`;
    steps.push(`Push the commit:\n     git push ${pushTarget}`);
    steps.push(`Dispatch the Linux relay CI build:\n     gh workflow run mixdogd-build.yml -f ref=${refArg}`);
    steps.push('Wait for the workflow run to finish:\n     gh run watch');
    steps.push(`Re-run the deploy:\n     ${deployCommand}`);
  } else {
    reason = 'missing-ci-artifact';
    summary = `No successful CI run (mixdogd-build, deploy, or linux-desktop-verify) has a live relay artifact (2-day retention) matching ${shortSha}.`;
    steps.push(`Dispatch the Linux relay CI build:\n     gh workflow run mixdogd-build.yml -f ref=${refArg}`);
    steps.push('Wait for the workflow run to finish:\n     gh run watch');
    steps.push(`Re-run the deploy:\n     ${deployCommand}`);
  }

  const disposition = rendererDeploying
    ? 'Renderer changes will still be deployed; the relay binary on the VPS stays unchanged.'
    : 'No renderer changes to deploy; skipping the VPS deploy until the relay artifact is ready.';

  return {
    reason,
    summary,
    dirtyFiles: cleanDirty,
    steps,
    disposition,
    localAlternative: localCmd,
  };
}

export function formatRelayManualSteps(plan) {
  const lines = [
    `[relay] ${plan.summary}`,
    `[relay] ${plan.disposition}`,
    '[relay] Manual steps to ship the relay change (nothing was pushed or dispatched):',
    ...plan.steps.map((step, index) => `  ${index + 1}. ${step}`),
    `[relay] Local Docker alternative (no push/CI needed): ${plan.localAlternative}`,
  ];
  return lines.join('\n');
}

async function createPlan(statePath, planPath, targetOrigin = '') {
  const [renderer, relay, previous] = await Promise.all([
    fingerprint(rendererInputs, { followImports: true }),
    fingerprint(relayInputs),
    readJson(statePath),
  ]);
  const outputFresh = await rendererOutputFresh(renderer.newestMtimeMs);
  const plan = {
    schemaVersion,
    statePath: resolve(statePath),
    targetOrigin: String(targetOrigin || '').trim(),
    renderer,
    relay,
    outputFresh,
    ...decideDeployPlan({ previous, renderer, relay, outputFresh, targetOrigin }),
  };
  await mkdir(dirname(planPath), { recursive: true });
  await writeFile(planPath, `${JSON.stringify(plan, null, 2)}\n`);
  return plan;
}

async function commitPlan(statePath, planPath) {
  const plan = await readJson(planPath);
  if (!plan || plan.schemaVersion !== schemaVersion) {
    throw new Error('Live deploy plan is missing or incompatible.');
  }
  await mkdir(dirname(statePath), { recursive: true });
  await writeFile(
    statePath,
    `${JSON.stringify(
      {
        schemaVersion,
        rendererHash: plan.renderer.hash,
        relayHash: plan.relay.hash,
        ...(plan.targetOrigin ? { targetOrigin: plan.targetOrigin } : {}),
        deployedAt: new Date().toISOString(),
      },
      null,
      2
    )}\n`
  );
}

async function readStdinText() {
  const chunks = [];
  for await (const chunk of process.stdin) chunks.push(chunk);
  return Buffer.concat(chunks).toString('utf8');
}

async function main() {
  const args = parseArgs(process.argv.slice(2));
  const action = args.action || 'plan';
  if (action === 'dev-target') {
    const extraProductionDomains = [];
    if (process.env.RELAY_DOMAIN) extraProductionDomains.push(process.env.RELAY_DOMAIN);
    if (args['production-domain']) extraProductionDomains.push(args['production-domain']);
    const target = resolveDevRelayTarget({
      extraProductionDomains,
      ...(args.domain ? { domain: args.domain } : {}),
      ...(args.port ? { port: Number(args.port) } : {}),
      ...(args['install-dir'] ? { installDir: args['install-dir'] } : {}),
      ...(args['data-dir'] ? { dataDir: args['data-dir'] } : {}),
      ...(args['tls-dir'] ? { tlsDir: args['tls-dir'] } : {}),
      ...(args['service-name'] ? { serviceName: args['service-name'] } : {}),
      ...(args['lock-file'] ? { lockFile: args['lock-file'] } : {}),
    });
    process.stdout.write(`${JSON.stringify(target)}\n`);
    return;
  }
  if (action === 'relay-steps') {
    const raw = args.payloadFile
      ? await readFile(resolve(args.payloadFile), 'utf8')
      : args.payload || (await readStdinText());
    const cleaned = raw.replace(/^\uFEFF/, '').trim();
    const context = cleaned ? JSON.parse(cleaned) : {};
    const plan = planRelayManualSteps(context);
    if (args.format === 'json') {
      process.stdout.write(`${JSON.stringify(plan)}\n`);
    } else {
      process.stdout.write(`${formatRelayManualSteps(plan)}\n`);
    }
    return;
  }
  const statePath = resolve(args.state || defaultStatePath);
  const planPath = resolve(args.plan || defaultPlanPath);
  if (action === 'plan') {
    process.stdout.write(`${JSON.stringify(await createPlan(statePath, planPath, args['target-origin'] || ''))}\n`);
    return;
  }
  if (action === 'commit') {
    await commitPlan(statePath, planPath);
    return;
  }
  throw new Error(`Unknown deploy-plan action: ${action}`);
}

if (import.meta.url === pathToFileURL(process.argv[1] || '').href) {
  await main();
}
