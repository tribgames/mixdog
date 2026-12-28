import assert from 'node:assert/strict';
import test from 'node:test';
import { mkdtemp, mkdir, writeFile, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, relative } from 'node:path';

import {
  DEV_RELAY_TARGET,
  PRODUCTION_RELAY_DATA_DIR,
  PRODUCTION_RELAY_DOMAIN,
  PRODUCTION_RELAY_INSTALL_DIR,
  PRODUCTION_RELAY_LOCK_FILE,
  PRODUCTION_RELAY_SERVICE,
  decideDeployPlan,
  fingerprint,
  relayInputs,
  resolveDevRelayTarget,
} from './deploy-plan.mjs';

const renderer = { hash: 'renderer-1' };
const relay = { hash: 'relay-1' };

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
    'rust-toolchain.toml',
    'native/core/crates/mixdog-relay',
    'native/core/crates/mixdog-js',
    'native/core/crates/mixdog-fsio',
    'native/core/crates/mixdog-rt',
    'native/core/crates/mixdog-workspace-hack',
    'native/core/vendor/regress',
    'native/core/vendor/icu_collator',
    'native/core/vendor/tokio',
    'native/core/Cargo.toml',
    'native/core/Cargo.lock',
    'apps/relay/deploy',
  ]);
  const result = await fingerprint(relayInputs);
  assert.ok(result.fileCount > 50, `expected the relay crate sources, got ${result.fileCount}`);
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
  assert.throws(() => resolveDevRelayTarget({ installDir: '/opt/mixdog-relay' }), /production relay install directory/);
  assert.throws(
    () => resolveDevRelayTarget({ installDir: '/opt/mixdog-relay/sub' }),
    /production relay install directory/
  );
  assert.throws(() => resolveDevRelayTarget({ dataDir: '/var/lib/mixdog-relay' }), /production relay data directory/);
  assert.throws(() => resolveDevRelayTarget({ port: 443 }), /Refusing production relay port 443/);
  assert.throws(() => resolveDevRelayTarget({ port: 80 }), /unprivileged port in 1024\.\.65535/);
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
  assert.throws(() => resolveDevRelayTarget({ serviceName: 'mixdog-relay' }), /production systemd unit/);
  assert.throws(() => resolveDevRelayTarget({ serviceName: 'mixdog-relay.service' }), /production systemd unit/);
  assert.throws(() => resolveDevRelayTarget({ serviceUser: 'mixdog-relay' }), /must be distinct from "mixdog-relay"/);
  assert.throws(() => resolveDevRelayTarget({ deployScript: 'deploy/deploy-release.sh' }), /production deploy script/);
  assert.throws(
    () => resolveDevRelayTarget({ uploadDir: '/root/relay-upload' }),
    /production staging or install paths/
  );
  assert.throws(
    () => resolveDevRelayTarget({ uploadDir: '/opt/mixdog-relay/upload' }),
    /production staging or install paths/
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
