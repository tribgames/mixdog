// The npm package and its release assets (release.yml: seal-release, publish, publish-npm), in this order:
//   node scripts/ci/publish-npm.mjs upload-runtime <staged>
//     uploads the runtime archives the package's manifest names (<staged>/npm-runtime) to the hidden draft
//     (scripts/ci/release-assets.mjs uploadAssets) and exports their records as NPM_RUNTIME_ASSETS for the rest of the job
//     ($GITHUB_ENV): they are part of the asset set the draft is verified and published with.
//   node scripts/ci/publish-npm.mjs verify-public <staged>
//     once the release is public: downloads each archive from its public URL with the launcher's own client and no
//     credential, and requires the manifest's bytes. The package is never published pointing at an asset that is not there.
//   node scripts/ci/publish-npm.mjs publish <staged> <version>
//     publishes <staged>/npm-tarballs/mixdog-<version>.tgz; that version already published with these bytes counts as done.
//     It does not wait for the registry to serve the version: it hands the tarball's integrity to $GITHUB_OUTPUT, and
//   node scripts/ci/publish-npm.mjs confirm <version> <integrity>
//     (deploy.yml confirm-npm, beside the checks after the release) waits until the registry serves mixdog@<version> with
//     that integrity, and fails on other bytes or when its job's timeout ends the wait.
//   node scripts/ci/publish-npm.mjs dry-run <staged> <version>
//     a release rehearsal's: the same registry lookup, then `npm publish --dry-run`, which writes nothing (and no provenance).
import { spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import { appendFileSync, createReadStream, mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

import { download } from '../../bin/download.mjs';
import { assetUrl, extractArchive, verifyArchive } from '../../bin/runtime.mjs';
import { findTarball, readTarball, runtimeManifestOf } from '../check-npm-packages.mjs';
import { platformOf } from '../npm-platforms.mjs';

const registry = 'https://registry.npmjs.org';
const defaultSleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

/** The runtime manifest inside the staged package: the bytes npm publishes are the truth of what the assets must be. */
export const stagedManifest = (staged) => runtimeManifestOf(readTarball(findTarball(join(staged, 'npm-tarballs'))));

/**
 * Uploads the archives of `manifest` from `runtimeDir` with `upload` (release-assets.mjs uploadAssets) and returns their
 * records once each is the manifest's length and SHA-256. Refuses a manifest of another repository or tag.
 */
export async function uploadRuntime({ manifest, runtimeDir, repository, tag, upload }) {
  if (manifest.repository !== repository || manifest.tag !== tag)
    throw new Error(
      `the package points at ${manifest.repository} ${manifest.tag}, not at this release, ${repository} ${tag}`
    );
  const entries = Object.values(manifest.targets);
  const records = await upload(entries.map((entry) => join(runtimeDir, entry.asset)));
  for (const entry of entries) {
    const record = records.find((candidate) => candidate.name === entry.asset);
    if (record?.size !== entry.length || record.digest !== `sha256:${entry.sha256}`)
      throw new Error(`the uploaded ${entry.asset} is not the archive the package names`);
  }
  return records;
}

/**
 * Downloads every archive of `manifest` from its public URL (`urlOf`) and requires its bytes and layout. Publication reaches
 * the download hosts a little after the release turns public, so a failed attempt is tried again after 5, 10, 20 and 40 s.
 */
export async function verifyPublic({
  manifest,
  fetchArchive = download,
  urlOf = assetUrl,
  env = {},
  sleep = defaultSleep,
  delays = [5000, 10000, 20000, 40000],
}) {
  const scratch = mkdtempSync(join(tmpdir(), 'mixdog-runtime-public-'));
  try {
    await Promise.all(
      Object.entries(manifest.targets).map(async ([key, entry]) => {
        for (let attempt = 0; ; attempt += 1) {
          const file = join(scratch, `${key}-${attempt}`);
          const folder = join(scratch, `${key}-${attempt}.d`);
          try {
            await fetchArchive({
              url: urlOf(manifest, entry),
              file,
              length: entry.length,
              env,
              userAgent: 'mixdog-release-check',
            });
            await verifyArchive(file, entry);
            await extractArchive(file, folder, entry.files, platformOf(key).platform);
            return;
          } catch (error) {
            if (attempt >= delays.length)
              throw new Error(`${entry.asset} is not publicly downloadable as the package names it: ${error.message}`);
            await sleep(delays[attempt]);
          } finally {
            rmSync(file, { force: true });
            rmSync(folder, { recursive: true, force: true });
          }
        }
      })
    );
  } finally {
    rmSync(scratch, { recursive: true, force: true });
  }
}

async function integrityOf(file) {
  const hash = createHash('sha512');
  for await (const chunk of createReadStream(file)) hash.update(chunk);
  return `sha512-${hash.digest('base64')}`;
}

function transientRegistryError(message, options) {
  return Object.assign(new Error(message, options), { transient: true });
}

function isTransientFetchError(error) {
  if (error?.name === 'TimeoutError') return true;
  return error instanceof TypeError && error.cause?.message !== 'unexpected redirect';
}

export async function alreadyPublished({ name, version, integrity }, fetchImpl = fetch) {
  let response;
  try {
    response = await fetchImpl(`${registry}/${name}/${version}`, {
      headers: { 'Cache-Control': 'no-cache' },
      redirect: 'error',
      signal: AbortSignal.timeout(30_000),
    });
  } catch (error) {
    if (isTransientFetchError(error)) {
      throw transientRegistryError(`Cannot check ${name}@${version}: ${error.message}`, { cause: error });
    }
    throw error;
  }
  if (response.status === 404) return false;
  if (response.status === 408 || response.status === 429 || response.status >= 500) {
    throw transientRegistryError(`Cannot check ${name}@${version}: HTTP ${response.status}`);
  }
  if (!response.ok) throw new Error(`Cannot check ${name}@${version}: HTTP ${response.status}`);
  const metadata = await response.json();
  const sri = metadata.dist?.integrity;
  const matches =
    typeof sri === 'string' &&
    sri
      .trim()
      .split(/\s+/)
      .some((token) => token.split('?')[0] === integrity);
  if (metadata.name !== name || metadata.version !== version || !matches) {
    throw new Error(`${name}@${version} is occupied without the verified tarball's SHA-512 integrity`);
  }
  return true;
}

function publishNpmPackage(pkg, dryRun) {
  return new Promise((resolvePublish, reject) => {
    const child = spawn(
      'npm',
      [
        'publish',
        resolve(pkg.file),
        dryRun ? '--dry-run' : '--provenance',
        '--access',
        'public',
        '--ignore-scripts',
        '--registry',
        registry,
      ],
      { stdio: 'inherit' }
    );
    child.on('error', reject);
    child.on('close', (code) =>
      code === 0 ? resolvePublish() : reject(new Error(`npm publish ${pkg.name} exited ${code}`))
    );
  });
}

async function publish(staged, version, dryRun) {
  requireVersion(version);
  const file = join(staged, 'npm-tarballs', `mixdog-${version}.tgz`);
  const pkg = { name: 'mixdog', version, file, integrity: await integrityOf(file) };
  if (await alreadyPublished(pkg)) {
    console.log(`mixdog@${version} already contains the verified bytes`);
  } else {
    await publishNpmPackage(pkg, dryRun);
  }
  if (!dryRun && process.env.GITHUB_OUTPUT) appendFileSync(process.env.GITHUB_OUTPUT, `integrity=${pkg.integrity}\n`);
}

function requireVersion(version) {
  if (!/^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$/.test(version ?? ''))
    throw new Error('Expected the release version');
}

/**
 * npm accepts a publish before the registry serves the version ("being processed and may take a few minutes"; 1.5.0 took
 * about four): `check` is asked again every 15 s until the version is there, transient registry failures keep polling,
 * and a version there with other bytes (or another non-transient error) is its error. The job's timeout is the limit.
 */
export async function untilPublished(check, sleep = defaultSleep) {
  for (;;) {
    try {
      if (await check()) return;
    } catch (error) {
      if (!error?.transient) throw error;
      console.warn(`Transient registry error while confirming publish: ${error.message}`);
    }
    await sleep(15_000);
  }
}

/** `confirm`: the registry serves mixdog@`version` with `integrity`, the published tarball's (see `untilPublished`). */
export async function confirmPublished(version, integrity, check = alreadyPublished, sleep = defaultSleep) {
  requireVersion(version);
  if (!/^sha512-[A-Za-z0-9+/]+=*$/.test(integrity ?? ''))
    throw new Error("Expected the published tarball's sha512 integrity");
  await untilPublished(() => check({ name: 'mixdog', version, integrity }), sleep);
}

if (process.argv[1] && pathToFileURL(resolve(process.argv[1])).href === import.meta.url) {
  const [command, staged, version] = process.argv.slice(2);
  if (command === 'confirm') {
    const [, confirmVersion, integrity] = process.argv.slice(2);
    await confirmPublished(confirmVersion, integrity);
    console.log(`mixdog@${confirmVersion} is served by the registry with the published bytes`);
  } else if (!staged) {
    throw new Error('Expected the staged npm folder');
  } else if (command === 'upload-runtime') {
    const { uploadAssets } = await import('./release-assets.mjs');
    const records = await uploadRuntime({
      manifest: stagedManifest(staged),
      runtimeDir: join(staged, 'npm-runtime'),
      repository: process.env.GITHUB_REPOSITORY,
      tag: process.env.RELEASE_TAG,
      upload: uploadAssets,
    });
    appendFileSync(process.env.GITHUB_ENV, `NPM_RUNTIME_ASSETS=${JSON.stringify(records)}\n`);
  } else if (command === 'verify-public') {
    await verifyPublic({ manifest: stagedManifest(staged) });
  } else if (command === 'publish' || command === 'dry-run') {
    await publish(staged, version, command === 'dry-run');
  } else {
    throw new Error(`Unknown command ${command}: upload-runtime, verify-public, publish, confirm or dry-run`);
  }
}
