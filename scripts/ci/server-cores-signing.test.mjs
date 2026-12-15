// Apple's notary inspects the programs inside the macOS server bundles every macOS app carries, and every desktop
// package carries the same bundles: a release signs them once, with the app's Developer ID, before any package
// takes the run's `server-cores` artifact.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';

import { parse } from 'yaml';

const load = (name) => parse(readFileSync(new URL(`../../.github/workflows/${name}`, import.meta.url), 'utf8'));
const build = load('server-cores-build.yml');
const SECRETS = ['MAC_CERTIFICATE_P12_BASE64', 'MAC_CERTIFICATE_PASSWORD'];

/** An expression of `inputs` only (`${{ }}` optional, as in `if:`), as GitHub evaluates it. */
function evaluate(text, inputs) {
  const expression = String(text)
    .trim()
    .replace(/^\$\{\{([\s\S]*)\}\}$/, '$1');
  const js = expression.replace(/\binputs\.(\w+)/g, (_, name) => JSON.stringify(inputs[name] ?? null));
  const outsideStrings = js.replace(/'[^']*'|"(?:[^"\\]|\\.)*"/g, "''");
  assert.doesNotMatch(outsideStrings, /[^\w\s'&|!()=-]/, `unsupported expression: ${text}`);
  return new Function(`return (${js});`)();
}

const nameOf = (value, inputs) => (/^\$\{\{[\s\S]*\}\}$/.test(String(value)) ? evaluate(value, inputs) : value);

/** `with:` of a call of server-cores-build.yml over its input defaults. */
const inputsOf = (call) => ({
  ...Object.fromEntries(Object.entries(build.on.workflow_call.inputs).map(([name, input]) => [name, input.default])),
  ...call.with,
});

/** The jobs of server-cores-build.yml that run for `inputs` and upload the artifact `name`. */
function producersOf(name, inputs) {
  return Object.entries(build.jobs)
    .filter(([, job]) => job.if === undefined || evaluate(job.if, inputs))
    .filter(([, job]) =>
      (job.steps ?? []).some(
        (step) =>
          step.uses?.startsWith('actions/upload-artifact@') &&
          (step.if === undefined || evaluate(step.if, inputs)) &&
          nameOf(step.with?.name, inputs) === name
      )
    )
    .map(([job]) => job);
}

test('a release packages the macOS server bundles only as signed by the Developer ID, and only darwin bundles cross sign-darwin', () => {
  const call = load('release.yml').jobs['server-cores'];
  assert.equal(call.uses, './.github/workflows/server-cores-build.yml');
  for (const name of SECRETS) assert.equal(call.secrets?.[name], `\${{ secrets.${name} }}`);
  const inputs = inputsOf(call);
  const [producer, ...others] = producersOf('server-cores', inputs);
  assert.deepEqual(others, [], 'one job uploads the bundles the packages take');
  const assemble = build.jobs[producer];
  assert.ok([assemble.needs].flat().includes('server-cores'));
  assert.ok([assemble.needs].flat().includes('sign-darwin'));
  const assembleDownloads = assemble.steps
    .filter((step) => step.uses?.startsWith('actions/download-artifact@'))
    .map((step) => step.with.name);
  assert.equal(assembleDownloads.length, 2, 'assemble merges the Linux bundles and the signed darwin bundles');
  const linuxArtifact = assembleDownloads.find((name) => producersOf(name, inputs).includes('server-cores'));
  const darwinSignedArtifact = assembleDownloads.find((name) => producersOf(name, inputs).includes('sign-darwin'));
  assert.ok(linuxArtifact && darwinSignedArtifact, 'assemble takes Linux bundles from server-cores and signed darwin bundles from sign-darwin');
  const assembleUploads = assemble.steps.findIndex((step) => nameOf(step.with?.name, inputs) === 'server-cores');
  const assembleVerifies = assemble.steps.findIndex((step) => /servers\.json/.test(step.run ?? ''));
  assert.ok(assembleVerifies >= 0 && assembleVerifies < assembleUploads, 'the assembled set is verified against servers.json before upload');

  // sign-darwin signs only what server-cores uploaded for darwin (never Linux bundles).
  const signer = build.jobs['sign-darwin'];
  const signs = signer.steps.findIndex((step) => /sign-server-cores\.mjs (?!--start)/.test(step.run ?? ''));
  const signerUploads = signer.steps.findIndex((step) => nameOf(step.with?.name, inputs) === darwinSignedArtifact);
  assert.ok(signs >= 0 && signs < signerUploads, 'the uploaded darwin bundles are the signed ones');
  const takes = signer.steps.find((step) => step.uses?.startsWith('actions/download-artifact@'));
  assert.equal(takes.with.pattern, 'server-cores-darwin-unsigned-{arm64,x64}');
  assert.equal(takes.with['merge-multiple'], true);
  assert.equal(takes.with['digest-mismatch'], 'error');
  assert.ok([signer.needs].flat().includes('server-cores'));
  const darwinUploads = ['arm64', 'x64'].map((arch) => {
    const name = `server-cores-darwin-unsigned-${arch}`;
    assert.deepEqual(producersOf(name, inputs), ['server-cores']);
    return build.jobs['server-cores'].steps.find((step) => step.with?.name === name);
  });
  assert.deepEqual(
    darwinUploads.flatMap((step) => step.with.path.trim().split(/\r?\n/)).sort(),
    ['mixdog-server-darwin-arm64.tgz', 'mixdog-server-darwin-x64.tgz', 'servers.json'].map(
      (file) => `apps/desktop/.runtime/server-cores/${file}`
    )
  );
  const linuxUpload = build.jobs['server-cores'].steps.find(
    (step) => step.uses?.startsWith('actions/upload-artifact@') && nameOf(step.with?.name, inputs) === linuxArtifact
  );
  assert.match(linuxUpload.with.path, /mixdog-server-linux-\*\.tgz/);
  const darwinSignedUpload = signer.steps[signerUploads];
  const finalUpload = assemble.steps[assembleUploads];
  for (const [label, step] of [
    ['server-cores-linux', linuxUpload],
    ...darwinUploads.map((step) => [step.with.name, step]),
    ['server-cores-darwin-signed', darwinSignedUpload],
  ]) {
    assert.equal(
      step.with['retention-days'],
      finalUpload.with['retention-days'],
      `${label} keeps release retention so re-running signing or assembly can re-download it`
    );
  }
});

test('the Linux verification builds its bundles without the macOS signer', () => {
  const inputs = inputsOf(load('linux-desktop-verify.yml').jobs['server-cores']);
  assert.deepEqual(producersOf('server-cores', inputs), ['server-cores']);
  assert.equal(evaluate(build.jobs['sign-darwin'].if, inputs), false);
  assert.equal(evaluate(build.jobs['assemble-server-cores'].if, inputs), false);
});

// GitHub refuses to start a run in which a called workflow asks for more access than its caller has, whether or not
// the job would run: the Linux verification calls the build with read access.
test('no job of the bundle build asks for write access', () => {
  for (const [name, job] of Object.entries(build.jobs))
    for (const [scope, access] of Object.entries(job.permissions ?? {})) assert.notEqual(access, 'write', `${name} ${scope}`);
  for (const [scope, access] of Object.entries(build.permissions ?? {})) assert.notEqual(access, 'write', scope);
});

// The bundles leave the installers: the release's draft holds them, as the set every package took its manifest from, and
// publish refuses a draft that does not hold them with the bytes of that manifest.
test('a release uploads the signed set’s bundles to its draft after checking them, and publish holds the draft to their manifest', () => {
  const release = load('release.yml');
  const call = release.jobs['server-cores'];
  const inputs = inputsOf(call);
  const job = release.jobs['server-bundle-assets'];
  assert.ok([job.needs].flat().includes('prepare-github-release'));
  assert.equal(job.permissions.contents, 'write');
  assert.equal(producersOf('server-cores', inputs).length, 1);
  assert.ok([job.needs].flat().includes('server-cores'), 'it takes the set once the call that signs and uploads it is done');
  const takes = job.steps.find((step) => step.uses?.startsWith('actions/download-artifact@'));
  assert.equal(takes.with.name, 'server-cores');
  const at = (pattern) => job.steps.findIndex((step) => pattern.test(step.run ?? ''));
  const checks = at(/verify-staged-package\.mjs --server-set=server-cores-in/);
  const uploads = at(/upload-release-assets\.sh server-cores-in\/mixdog-server-\*\.tgz/);
  assert.ok(job.steps.indexOf(takes) < checks && checks >= 0 && checks < uploads, 'the bundles are checked before they are uploaded');
  // The packages carry the manifest alone, so the bundles are held to the run's own mixdogd builds here, once.
  const stages = job.steps.findIndex((step) => step.uses === './.github/actions/stage-mixdogd');
  const built = at(/stage-core\.mjs --servers-only --server-cores=server-cores-in/);
  assert.equal(job.steps[stages].with.pattern, 'mixdogd-*-{linux-gnu,apple-darwin}');
  assert.ok(
    stages >= 0 && stages < built && built < uploads,
    'each bundle is the mixdogd of this run before it is uploaded'
  );
  const pack = load('desktop-package.yml').jobs.package.steps;
  const manifest = pack.find(
    (step) => step.uses?.startsWith('actions/download-artifact@') && step.with.path === 'server-cores-in'
  );
  assert.deepEqual(
    producersOf(manifest.with.name, inputs),
    [producersOf('server-cores', inputs)[0]],
    'from the job that checked the set'
  );
  assert.ok(pack.some((step) => /stage-core\.mjs .*--server-manifest=server-cores-in/.test(step.run ?? '')));
  assert.equal(job.steps[uploads].env.RELEASE_ID, '${{ needs.prepare-github-release.outputs.release_id }}');
  assert.equal(job.outputs.manifest, '${{ steps.manifest.outputs.manifest }}');
  assert.match(job.steps.find((step) => step.id === 'manifest').run, /server-cores-in\/servers\.json/);
  // The packagers take the same set; the SSH install of the installers fetches what this job uploads.
  for (const name of ['desktop-windows', 'desktop-darwin-arm64', 'desktop-darwin-x64', 'desktop-linux-x64', 'desktop-linux-arm64'])
    assert.ok([release.jobs[name].needs].flat().includes('server-cores'), name);

  // seal-release verifies the draft before the refs move, publish verifies it again as it makes it public
  for (const [job, command] of [
    ['seal-release', 'verify-desktop'],
    ['publish', 'publish-desktop'],
  ]) {
    assert.ok([release.jobs[job].needs].flat().includes('server-bundle-assets'), job);
    const step = release.jobs[job].steps.find((candidate) => (candidate.run ?? '').includes(`release-assets.mjs ${command}`));
    assert.equal(step.env.SERVER_BUNDLES_MANIFEST, '${{ needs.server-bundle-assets.outputs.manifest }}', command);
  }
});

test('the Developer ID reaches only our macOS signing runner', () => {
  const holders = Object.entries(build.jobs).filter(([, job]) =>
    SECRETS.some((name) => JSON.stringify(job).includes(`secrets.${name}`))
  );
  assert.deepEqual(
    holders.map(([name]) => name),
    ['sign-darwin']
  );
  for (const [name, job] of holders) assert.equal(job['runs-on'], 'mixdog-m4-gate', name);
});

// mixdogd may come from the project's own build machines: a program of the bundles must never run beside the
// certificate, its password or the unlocked keychain they go into.
test('no step that runs a program of the bundles sees the Developer ID certificate or its keychain', () => {
  const job = build.jobs['sign-darwin'];
  const holds = (env) => SECRETS.some((name) => JSON.stringify(env ?? {}).includes(`secrets.${name}`));
  assert.equal(holds(job.env), false, 'the job environment holds no certificate secret');
  const importers = job.steps.filter((step) => holds(step.env));
  assert.equal(importers.length, 1, 'one step imports the certificate');
  // It touches no bundle and hands the secrets to no later step.
  assert.doesNotMatch(importers[0].run, /server-cores|apps\/|GITHUB_ENV/);
  const deletes = job.steps.filter(
    (step) => step.if === 'always()' && /security delete-keychain/.test(step.run ?? '')
  );
  const starts = job.steps.filter((step) => /sign-server-cores\.mjs --start/.test(step.run ?? ''));
  assert.equal(starts.length, 1, 'one step runs the signed core');
  const at = (step) => job.steps.indexOf(step);
  assert.ok(
    deletes.some((step) => at(importers[0]) < at(step) && at(step) < at(starts[0])),
    'the core starts once an always() step has deleted the keychain'
  );
});
