import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import test from 'node:test';
import { mkdtemp, mkdir, writeFile, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { dirname, join, relative } from 'node:path';
import { fileURLToPath } from 'node:url';

import { clearLocalRelay, localRelayCurrent, recordLocalRelay } from './local-relay-marker.mjs';
import {
  DEV_RELAY_TARGET,
  PRODUCTION_RELAY_DATA_DIR,
  PRODUCTION_RELAY_DOMAIN,
  PRODUCTION_RELAY_INSTALL_DIR,
  PRODUCTION_RELAY_LOCK_FILE,
  PRODUCTION_RELAY_SERVICE,
  decideDeployPlan,
  fingerprint,
  formatRelayManualSteps,
  planRelayManualSteps,
  relayInputs,
  rendererInputs,
  rendererManifestForFingerprint,
  resolveDevRelayTarget,
} from './deploy-plan.mjs';

const deployPlanScript = join(dirname(fileURLToPath(import.meta.url)), 'deploy-plan.mjs');

const renderer = { hash: 'renderer-1' };
const relay = { hash: 'relay-1' };

test('an unchanged live deployment skips build, stage, and upload', () => {
  assert.deepEqual(
    decideDeployPlan({
      previous: { schemaVersion: 1, rendererHash: renderer.hash, relayHash: relay.hash },
      renderer,
      relay,
      outputFresh: false,
    }),
    {
      rendererChanged: false,
      relayChanged: false,
      rendererBuild: false,
      stageRenderer: false,
      fetchRelayBinary: false,
      deploy: false,
    }
  );
});

test('a relay-only change uploads no renderer and requests the relay binary', () => {
  const plan = decideDeployPlan({
    previous: { schemaVersion: 1, rendererHash: renderer.hash, relayHash: 'relay-old' },
    renderer,
    relay,
    outputFresh: false,
  });
  assert.equal(plan.rendererChanged, false);
  assert.equal(plan.relayChanged, true);
  assert.equal(plan.fetchRelayBinary, true);
  assert.equal(plan.stageRenderer, false);
  assert.equal(plan.deploy, true);
});

test('a renderer-only change skips CI relay binary lookup', () => {
  const plan = decideDeployPlan({
    previous: { schemaVersion: 1, rendererHash: 'renderer-old', relayHash: relay.hash },
    renderer,
    relay,
    outputFresh: false,
  });
  assert.equal(plan.rendererChanged, true);
  assert.equal(plan.relayChanged, false);
  assert.equal(plan.fetchRelayBinary, false);
  assert.equal(plan.rendererBuild, true);
  assert.equal(plan.stageRenderer, true);
  assert.equal(plan.deploy, true);
});

test('a fresh renderer artifact is reused when renderer inputs changed', () => {
  const plan = decideDeployPlan({
    previous: { schemaVersion: 1, rendererHash: 'renderer-old', relayHash: relay.hash },
    renderer,
    relay,
    outputFresh: true,
  });
  assert.equal(plan.rendererChanged, true);
  assert.equal(plan.rendererBuild, false);
  assert.equal(plan.stageRenderer, true);
});

test('desktop command edits and synthetic snapshot packageManager do not invalidate the live renderer', () => {
  const first = rendererManifestForFingerprint({
    scripts: { test: 'node --test one.test.mjs' },
    dependencies: { react: '^19.2.0' },
  });
  const second = rendererManifestForFingerprint({
    packageManager: 'traversal@0.0.0',
    scripts: { test: 'node --test one.test.mjs two.test.mjs' },
    dependencies: { react: '^19.2.0' },
  });
  assert.deepEqual(first, second);
});

test('the live renderer fingerprint includes the renderer source tree', async () => {
  const result = await fingerprint(rendererInputs, { followImports: true });
  assert.ok(result.fileCount > 200, `expected renderer sources, got ${result.fileCount}`);
});

test('transitive local codec changes invalidate the renderer, but unrelated tests do not', async () => {
  const root = await mkdtemp(join(tmpdir(), 'mixdog-renderer-inputs-'));
  try {
    const rendererDir = join(root, 'renderer');
    await mkdir(rendererDir);
    await writeFile(join(rendererDir, 'entry.ts'), 'export { codec } from "../bridge";');
    await writeFile(join(root, 'bridge.ts'), 'export { codec } from "./codec.mjs";');
    const codec = join(root, 'codec.mjs');
    await writeFile(codec, 'export const codec = 1;');
    const measure = () => fingerprint([rendererDir], { followImports: true });
    const before = await measure();
    await writeFile(codec, 'export const codec = 2;');
    const after = await measure();
    assert.notEqual(before.hash, after.hash);
    assert.equal(after.fileCount, 3);
    await writeFile(join(rendererDir, 'unused.test.mjs'), 'throw new Error("test only");');
    assert.equal((await measure()).hash, after.hash);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test('the relay fingerprint covers what the binary is built from and the deploy scripts', async () => {
  const names = relayInputs.map((input) =>
    relative(join(import.meta.dirname, '..', '..', '..'), input).replaceAll('\\', '/')
  );
  assert.deepEqual(names, [
    'native/core/crates/mixdog-relay',
    'native/core/crates/mixdog-js',
    'native/core/crates/mixdog-fsio',
    'native/core/crates/mixdog-rt',
    'native/core/crates/mixdog-workspace-hack',
    'native/core/vendor/regress',
    'native/core/vendor/icu_collator',
    'native/core/Cargo.toml',
    'native/core/Cargo.lock',
    'apps/relay/deploy',
  ]);
  const result = await fingerprint(relayInputs);
  assert.ok(result.fileCount > 50, `expected the relay crate sources, got ${result.fileCount}`);
});

test('a CI relay deploy clears the local-build marker, so returning to the local sources ships them again', async () => {
  const dir = await mkdtemp(join(tmpdir(), 'mixdog-local-marker-'));
  const marker = join(dir, 'relay-local-deploy.json');
  try {
    assert.equal(localRelayCurrent(marker, 'H1'), false);
    recordLocalRelay(marker, { relayHash: 'H1' });
    assert.equal(localRelayCurrent(marker, 'H1'), true, 'H1 is installed: nothing to ship');
    clearLocalRelay(marker); // the CI deploy of H2 replaced the relay
    assert.equal(
      localRelayCurrent(marker, 'H1'),
      false,
      'back on H1 with -LocalRelayBuild: the relay is shipped again'
    );
    recordLocalRelay(marker, { relayHash: 'H1' });
    assert.equal(localRelayCurrent(marker, 'H2'), false);
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
});

test('planRelayManualSteps detects uncommitted relay edits and prints commit, push, workflow dispatch, and re-deploy steps', () => {
  const plan = planRelayManualSteps({
    dirtyFiles: ['native/core/crates/mixdog-relay/src/main.rs'],
    branch: 'main',
    headSha: '0123456789abcdef0123456789abcdef01234567',
    headPushed: true,
    ghAvailable: true,
    deployCommand: 'npm run deploy:fast',
    rendererDeploying: true,
    fastDirect: true,
  });
  assert.equal(plan.reason, 'uncommitted-relay-changes');
  assert.equal(plan.steps.length, 5);
  assert.match(plan.steps[0], /git add -- native\/core\/crates\/mixdog-relay\/src\/main\.rs/);
  assert.match(plan.steps[1], /git push origin main/);
  assert.match(plan.steps[2], /gh workflow run mixdogd-build\.yml -f ref=\$\(git rev-parse HEAD\)/);
  assert.match(plan.steps[3], /gh run watch/);
  assert.match(plan.steps[4], /npm run deploy:fast/);
  const text = formatRelayManualSteps(plan);
  assert.match(text, /nothing was pushed or dispatched/);
  assert.match(text, /Renderer changes will still be deployed/);
  assert.match(text, /-LocalRelayBuild -FastDirect/);
});

test('planRelayManualSteps detects committed-but-unpushed relay changes and omits the commit step', () => {
  const sha = 'abcdef0123456789abcdef0123456789abcdef01';
  const plan = planRelayManualSteps({
    dirtyFiles: [],
    branch: 'main',
    headSha: sha,
    headPushed: false,
    ghAvailable: true,
    deployCommand: 'npm run deploy:vps',
    rendererDeploying: false,
    fastDirect: false,
  });
  assert.equal(plan.reason, 'unpushed-relay-commit');
  assert.equal(plan.steps.length, 4);
  assert.match(plan.steps[0], /git push origin main/);
  assert.match(plan.steps[1], new RegExp(`gh workflow run mixdogd-build\\.yml -f ref=${sha}`));
  assert.match(plan.steps[3], /npm run deploy:vps/);
  assert.match(plan.disposition, /skipping the VPS deploy/);
});

test('planRelayManualSteps detects pushed commits missing a CI artifact and starts at workflow dispatch', () => {
  const sha = 'fedcba9876543210fedcba9876543210fedcba98';
  const plan = planRelayManualSteps({
    dirtyFiles: [],
    branch: 'main',
    headSha: sha,
    headPushed: true,
    ghAvailable: true,
    deployCommand: 'npm run deploy:vps',
    rendererDeploying: true,
    fastDirect: false,
  });
  assert.equal(plan.reason, 'missing-ci-artifact');
  assert.equal(plan.steps.length, 3);
  assert.match(plan.steps[0], new RegExp(`gh workflow run mixdogd-build\\.yml -f ref=${sha}`));
  assert.match(plan.steps[1], /gh run watch/);
  assert.match(plan.steps[2], /npm run deploy:vps/);
});

test('resolveDevRelayTarget returns an isolated development relay target sharing nothing writable with production', () => {
  const target = resolveDevRelayTarget();
  assert.deepEqual(target, DEV_RELAY_TARGET);
  assert.notEqual(target.domain, PRODUCTION_RELAY_DOMAIN);
  assert.notEqual(target.installDir, PRODUCTION_RELAY_INSTALL_DIR);
  assert.notEqual(target.dataDir, PRODUCTION_RELAY_DATA_DIR);
  assert.notEqual(target.serviceName, PRODUCTION_RELAY_SERVICE);
  assert.notEqual(target.serviceUser, PRODUCTION_RELAY_SERVICE);
  assert.notEqual(target.lockFile, PRODUCTION_RELAY_LOCK_FILE);
  assert.equal(target.origin, 'https://dev.192-255-139-161.sslip.io:8443');
  assert.equal(target.wsUrl, 'wss://dev.192-255-139-161.sslip.io:8443');
  assert.equal(target.deployScript, 'deploy/deploy-dev-release.sh');
});

test('resolveDevRelayTarget refuses production relay domain, RELAY_DOMAIN env, directories, TLS, lock, service, and script', () => {
  assert.throws(
    () => resolveDevRelayTarget({ domain: PRODUCTION_RELAY_DOMAIN }),
    /Refusing to deploy locally to production relay domain/
  );
  assert.throws(
    () => resolveDevRelayTarget({ domain: '192-255-139-161.SSLIP.IO.' }),
    /Refusing to deploy locally to production relay domain/
  );
  assert.throws(
    () =>
      resolveDevRelayTarget({
        domain: 'custom-prod.example.com',
        extraProductionDomains: ['custom-prod.example.com'],
      }),
    /Refusing to deploy locally to production relay domain "custom-prod\.example\.com"/
  );
  assert.throws(
    () => resolveDevRelayTarget({ installDir: '/opt/mixdog-relay' }),
    /production relay install directory/
  );
  assert.throws(
    () => resolveDevRelayTarget({ installDir: '/opt/mixdog-relay/sub' }),
    /production relay install directory/
  );
  assert.throws(
    () => resolveDevRelayTarget({ dataDir: '/var/lib/mixdog-relay' }),
    /production relay data directory/
  );
  assert.throws(
    () => resolveDevRelayTarget({ port: 443 }),
    /Refusing production relay port 443/
  );
  assert.throws(
    () => resolveDevRelayTarget({ port: 80 }),
    /unprivileged port in 1024\.\.65535/
  );
  assert.throws(
    () => resolveDevRelayTarget({ tlsDir: `/etc/letsencrypt/live/${PRODUCTION_RELAY_DOMAIN}` }),
    /production certbot\/TLS directory/
  );
  assert.throws(
    () => resolveDevRelayTarget({ tlsDir: '/etc/letsencrypt/live/dev.192-255-139-161.sslip.io' }),
    /production certbot\/TLS directory/
  );
  assert.throws(
    () => resolveDevRelayTarget({ lockFile: '/run/mixdog-relay-deploy.lock' }),
    /production deploy lock file/
  );
  assert.throws(
    () => resolveDevRelayTarget({ serviceName: 'mixdog-relay' }),
    /production systemd unit/
  );
  assert.throws(
    () => resolveDevRelayTarget({ serviceName: 'mixdog-relay.service' }),
    /production systemd unit/
  );
  assert.throws(
    () => resolveDevRelayTarget({ serviceUser: 'mixdog-relay' }),
    /must be distinct from "mixdog-relay"/
  );
  assert.throws(
    () => resolveDevRelayTarget({ deployScript: 'deploy/deploy-release.sh' }),
    /production deploy script/
  );
  assert.throws(
    () => resolveDevRelayTarget({ uploadDir: '/root/relay-upload' }),
    /production staging or install paths/
  );
  assert.throws(
    () => resolveDevRelayTarget({ uploadDir: '/opt/mixdog-relay/upload' }),
    /production staging or install paths/
  );
});

test('deploy-plan CLI --action=dev-target resolves the dev target and refuses production targets including RELAY_DOMAIN', () => {
  const ok = JSON.parse(
    execFileSync(process.execPath, [deployPlanScript, '--action=dev-target'], {
      encoding: 'utf8',
      windowsHide: true,
    })
  );
  assert.equal(ok.domain, 'dev.192-255-139-161.sslip.io');
  assert.equal(ok.installDir, '/opt/mixdog-relay-dev');
  assert.equal(ok.serviceName, 'mixdog-relay-dev');

  assert.throws(
    () =>
      execFileSync(
        process.execPath,
        [deployPlanScript, '--action=dev-target', `--domain=${PRODUCTION_RELAY_DOMAIN}`],
        { encoding: 'utf8', windowsHide: true, stdio: 'pipe' }
      ),
    /Refusing to deploy locally to production relay domain/
  );

  assert.throws(
    () =>
      execFileSync(process.execPath, [deployPlanScript, '--action=dev-target', '--port=443'], {
        encoding: 'utf8',
        windowsHide: true,
        stdio: 'pipe',
      }),
    /Refusing production relay port 443/
  );

  assert.throws(
    () =>
      execFileSync(process.execPath, [deployPlanScript, '--action=dev-target'], {
        encoding: 'utf8',
        windowsHide: true,
        stdio: 'pipe',
        env: { ...process.env, RELAY_DOMAIN: 'dev.192-255-139-161.sslip.io' },
      }),
    /Refusing to deploy locally to production relay domain/
  );
});

test('changing targetOrigin invalidates a deploy state recorded for a different relay target', () => {
  const fromLegacyState = decideDeployPlan({
    previous: { schemaVersion: 1, rendererHash: renderer.hash, relayHash: relay.hash },
    renderer,
    relay,
    outputFresh: true,
    targetOrigin: DEV_RELAY_TARGET.origin,
  });
  assert.equal(fromLegacyState.rendererChanged, true);
  assert.equal(fromLegacyState.relayChanged, true);
  assert.equal(fromLegacyState.fetchRelayBinary, true);
  assert.equal(fromLegacyState.deploy, true);

  const matchingDev = decideDeployPlan({
    previous: {
      schemaVersion: 1,
      rendererHash: renderer.hash,
      relayHash: relay.hash,
      targetOrigin: DEV_RELAY_TARGET.origin,
    },
    renderer,
    relay,
    outputFresh: true,
    targetOrigin: DEV_RELAY_TARGET.origin,
  });
  assert.equal(matchingDev.rendererChanged, false);
  assert.equal(matchingDev.relayChanged, false);
  assert.equal(matchingDev.deploy, false);
});
