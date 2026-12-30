// Apple's notary inspects the programs inside the macOS server bundles every macOS app carries, and every desktop
// package carries the same bundles: a release signs them once, with the app's Developer ID, before any package
// takes the run's `server-cores` artifact.
// @test-input ../../.github/workflows/
// @test-input ../../.github/actions/
import assert from 'node:assert/strict';
import { readdirSync, readFileSync } from 'node:fs';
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

test('a release packages the macOS server bundles only as signed by the Developer ID, and checks the whole set before it uploads it', () => {
  const call = load('release.yml').jobs['server-cores'];
  assert.equal(call.uses, './.github/workflows/server-cores-build.yml');
  for (const name of SECRETS) assert.equal(call.secrets?.[name], `\${{ secrets.${name} }}`);
  const inputs = inputsOf(call);
  const [producer, ...others] = producersOf('server-cores', inputs);
  assert.deepEqual(others, [], 'one job uploads the bundles the packages take');
  assert.equal(producer, 'sign-darwin', 'the set the packages take is the one the signer wrote');
  assert.deepEqual(producersOf('server-cores-manifest', inputs), ['sign-darwin']);

  // sign-darwin takes the parts server-cores uploaded, signs the darwin bundles and passes the Linux ones through.
  const signer = build.jobs['sign-darwin'];
  assert.ok([signer.needs].flat().includes('server-cores'));
  const downloads = signer.steps.filter((step) => step.uses?.startsWith('actions/download-artifact@'));
  assert.equal(downloads.length, 1);
  const [takes] = downloads;
  assert.equal(takes.with.pattern, 'server-cores-{linux,darwin-unsigned-arm64,darwin-unsigned-x64}');
  assert.equal(takes.with['merge-multiple'], true);
  assert.equal(takes.with['digest-mismatch'], 'error');
  for (const name of ['server-cores-linux', 'server-cores-darwin-unsigned-arm64', 'server-cores-darwin-unsigned-x64'])
    assert.deepEqual(producersOf(name, inputs), ['server-cores'], name);
  const at = (pattern) => signer.steps.findIndex((step) => pattern.test(step.run ?? ''));
  const signs = at(/sign-server-cores\.mjs (?!--start)/);
  const verifies = at(/readFile\(join\(dir, 'servers\.json'\)/);
  const uploads = signer.steps.findIndex((step) => nameOf(step.with?.name, inputs) === 'server-cores');
  const manifestUploads = signer.steps.findIndex((step) => nameOf(step.with?.name, inputs) === 'server-cores-manifest');
  assert.ok(signs >= 0 && signs < verifies, 'the set checked is the signed one');
  assert.ok(verifies < uploads && verifies < manifestUploads, 'the set is verified against servers.json before upload');
  const signed = "${{ steps.certificate.outputs.signed == 'true' && 'server-cores-signed' || 'server-cores-in' }}";
  assert.equal(signer.steps[verifies].env.SERVER_SET, signed);
  assert.equal(signer.steps[uploads].with.path, signed);
  assert.equal(signer.steps[manifestUploads].with.path, `${signed}/servers.json`);

  const darwinUploads = ['arm64', 'x64'].map((arch) =>
    build.jobs['server-cores'].steps.find((step) => step.with?.name === `server-cores-darwin-unsigned-${arch}`)
  );
  assert.deepEqual(
    darwinUploads.flatMap((step) => step.with.path.trim().split(/\r?\n/)).sort(),
    ['mixdog-server-darwin-arm64.tgz', 'mixdog-server-darwin-x64.tgz', 'servers.json'].map(
      (file) => `apps/desktop/.runtime/server-cores/${file}`
    )
  );
  const linuxUpload = build.jobs['server-cores'].steps.find(
    (step) =>
      step.uses?.startsWith('actions/upload-artifact@') && nameOf(step.with?.name, inputs) === 'server-cores-linux'
  );
  assert.match(linuxUpload.with.path, /mixdog-server-linux-\*\.tgz/);
  const finalUpload = signer.steps[uploads];
  for (const [label, step] of [
    ['server-cores-linux', linuxUpload],
    ...darwinUploads.map((step) => [step.with.name, step]),
  ]) {
    assert.equal(
      step.with['retention-days'],
      finalUpload.with['retention-days'],
      `${label} keeps release retention so re-running signing can re-download it`
    );
  }
});

// The package on the project's own Mac takes the mixdogd that machine built only as the bytes of the run's artifact.
test('a package takes a kept mixdogd only when it has the digest of the run’s mixdogd, and downloads it otherwise', () => {
  const inputs = inputsOf(load('release.yml').jobs['server-cores']);
  assert.deepEqual(producersOf('mixdog-core-digests', inputs), ['server-cores']);
  const cores = build.jobs['server-cores'].steps;
  const stages = cores.findIndex((step) => step.uses === './.github/actions/stage-mixdogd');
  const records = cores.findIndex((step) =>
    /sha256sum -- \*\/release\/mixdogd \*\/release\/mixdog-askpass/.test(step.run ?? '')
  );
  const uploads = cores.findIndex((step) => step.with?.name === 'mixdog-core-digests');
  assert.ok(
    stages >= 0 && stages < records && records < uploads,
    'the digests are of the artifacts this run downloaded'
  );
  assert.equal(cores[uploads].if, undefined, 'every call records them');

  const pack = load('desktop-package.yml').jobs.package.steps;
  const takesDigests = pack.findIndex((step) => step.with?.name === 'mixdog-core-digests');
  const kept = pack.findIndex((step) => step.id === 'mixdogd-kept');
  const download = pack.findIndex((step) => step.uses === './.github/actions/stage-mixdogd');
  assert.ok(takesDigests >= 0 && takesDigests < kept && kept < download);
  assert.equal(pack[takesDigests].with['digest-mismatch'], 'error', 'the digests that decide trust arrive intact');
  for (const step of [pack[takesDigests], pack[kept]])
    assert.equal(step.if, "runner.environment == 'self-hosted' && runner.os == 'macOS'");
  assert.equal(pack[download].if, "steps.mixdogd-kept.outputs.taken != 'true'");
  const run = pack[kept].run;
  // The copy is hashed, so the bytes staged are the bytes that matched; a mismatch leaves nothing staged.
  assert.match(run, /cp "\$kept\/\$program" "\$staged\/\$program"\n\s+actual=\$\(shasum -a 256 "\$staged\/\$program"/);
  assert.match(run, /\[\[ ! "\$expected" =~ \^\[0-9a-f\]\{64\}\$ \]\] \|\| \[ "\$actual" != "\$expected" \]/);
  assert.match(run, /rm -f "\$staged\/mixdogd" "\$staged\/mixdog-askpass"\n\s+echo "taken=false"/);
  assert.match(run, /for program in mixdogd mixdog-askpass; do/);
});

// The action stages every artifact its pattern takes as a target.
test('the stage-mixdogd action takes the mixdogd-<target> artifacts and can match no other artifact', () => {
  const ANY = Symbol('any');
  const braces = (pattern) => {
    const group = /^(.*?)\{([^{}]*)\}(.*)$/.exec(pattern);
    return group ? group[2].split(',').flatMap((part) => braces(`${group[1]}${part}${group[3]}`)) : [pattern];
  };
  // What an expression can yield: the string literals it chooses between, the digits of a commit or of a run, or anything.
  const symbolsOf = (name, env) =>
    String(name)
      .split(/(\$\{\{.*?\}\})/)
      .reduce(
        (names, part) => {
          const expression = /^\$\{\{\s*(.*?)\s*\}\}$/.exec(part)?.[1];
          let yields = [[...part]];
          if (expression !== undefined) {
            const literals = /^[^']+ && '([^']*)' \|\| '([^']*)'$/.exec(expression);
            const variable = /^env\.(\w+)$/.exec(expression);
            if (variable && env[variable[1]] !== undefined) yields = symbolsOf(env[variable[1]], env);
            else if (literals) yields = [[...literals[1]], [...literals[2]]];
            else if (/^(inputs\.ref|github\.sha|inputs\.ref \|\| github\.sha)$/.test(expression))
              yields = [[...'0'.repeat(40)]];
            else if (/^github\.run_(id|attempt)$/.test(expression)) yields = [['1']];
            else yields = [[ANY]];
          }
          return names.flatMap((head) => yields.map((tail) => [...head, ...tail]));
        },
        [[]]
      );
  const overlaps = (a, b) => {
    if (!a.length && !b.length) return true;
    if (a[0] === ANY) return overlaps(a.slice(1), b) || (b.length > 0 && overlaps(a, b.slice(1)));
    if (b[0] === ANY) return overlaps(b, a);
    return a.length > 0 && a[0] === b[0] && overlaps(a.slice(1), b.slice(1));
  };
  const canMatch = (pattern, name, env = {}) =>
    braces(pattern).some((glob) => {
      const symbols = [...glob].map((char) => (char === '*' ? ANY : char));
      return symbolsOf(name, env).some((candidate) => overlaps(symbols, candidate));
    });
  assert.equal(canMatch('mixdogd-*', 'mixdogd-digests'), true);
  assert.equal(
    canMatch('mixdogd-*', 'mixdogd-dev-${{ env.KEY }}', { KEY: '${{ inputs.gate }}-${{ github.sha }}' }),
    true
  );
  assert.equal(canMatch('mixdogd-*-{linux-gnu,apple-darwin}', 'mixdogd-${{ matrix.kind }}'), true);
  assert.equal(canMatch('mixdogd-*', 'mixdog-entry-${{ matrix.target }}'), false);

  const github = new URL('../../.github/', import.meta.url);
  const read = (path) => parse(readFileSync(new URL(path, github), 'utf8'));
  const action = read('actions/stage-mixdogd/action.yml');
  const steps = [
    ...readdirSync(new URL('workflows/', github))
      .filter((file) => /\.ya?ml$/.test(file))
      .flatMap((file) => {
        const workflow = load(file);
        return Object.entries(workflow.jobs).flatMap(([job, body]) =>
          (body.steps ?? []).map((step) => ({
            at: `${file} ${job}`,
            step,
            env: { ...workflow.env, ...body.env, ...step.env },
          }))
        );
      }),
    ...readdirSync(new URL('actions/', github)).flatMap((name) =>
      (read(`actions/${name}/action.yml`).runs.steps ?? []).map((step) => ({ at: name, step, env: step.env ?? {} }))
    ),
  ];
  const uses = steps.filter(({ step }) => step.uses === './.github/actions/stage-mixdogd');
  const patterns = [
    ...new Set(
      uses
        .filter(({ step }) => !step.with?.target)
        .map(({ step }) => step.with?.pattern ?? action.inputs.pattern.default)
    ),
  ];
  assert.ok(patterns.includes(action.inputs.pattern.default) && patterns.length > 1, 'the uses were found');

  const targets = Object.values(load('mixdogd-build.yml').jobs).flatMap((job) =>
    (job.strategy?.matrix.include ?? []).map((leg) => leg.target)
  );
  const taken = (pattern) => targets.filter((target) => canMatch(pattern, `mixdogd-${target}`));
  assert.deepEqual(taken(action.inputs.pattern.default), targets, 'the default takes every target');
  for (const pattern of patterns)
    for (const target of targets.filter((name) => !name.includes('windows')))
      assert.ok(taken(pattern).includes(target), `${pattern} takes ${target}`);

  const uploads = steps.filter(({ step }) => step.uses?.startsWith('actions/upload-artifact@'));
  assert.ok(
    uploads.some(({ step }) => step.with.name === 'mixdog-core-digests'),
    'the uploads were found'
  );
  for (const { at, step, env } of uploads) {
    if (at.startsWith('mixdogd-build.yml ') && step.with.name === 'mixdogd-${{ matrix.target }}') continue;
    for (const pattern of patterns)
      assert.equal(
        canMatch(pattern, step.with?.name ?? 'artifact', env),
        false,
        `${at} uploads ${step.with?.name}, which ${pattern} can match`
      );
  }
});

test('the Linux verification builds its bundles without the macOS signer', () => {
  const inputs = inputsOf(load('linux-desktop-verify.yml').jobs['server-cores']);
  assert.deepEqual(producersOf('server-cores', inputs), ['server-cores']);
  assert.equal(evaluate(build.jobs['sign-darwin'].if, inputs), false);
});

// GitHub refuses to start a run in which a called workflow asks for more access than its caller has, whether or not
// the job would run: the Linux verification calls the build with read access.
test('no job of the bundle build asks for write access', () => {
  for (const [name, job] of Object.entries(build.jobs))
    for (const [scope, access] of Object.entries(job.permissions ?? {}))
      assert.notEqual(access, 'write', `${name} ${scope}`);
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
  assert.ok(
    [job.needs].flat().includes('server-cores'),
    'it takes the set once the call that signs and uploads it is done'
  );
  const takes = job.steps.find((step) => step.uses?.startsWith('actions/download-artifact@'));
  assert.equal(takes.with.name, 'server-cores');
  const at = (pattern) => job.steps.findIndex((step) => pattern.test(step.run ?? ''));
  const checks = at(/verify-staged-package\.mjs --server-set=server-cores-in/);
  const uploads = at(/upload-release-assets\.sh server-cores-in\/mixdog-server-\*\.tgz/);
  assert.ok(
    job.steps.indexOf(takes) < checks && checks >= 0 && checks < uploads,
    'the bundles are checked before they are uploaded'
  );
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
  for (const name of [
    'desktop-windows',
    'desktop-darwin-arm64',
    'desktop-darwin-x64',
    'desktop-linux-x64',
    'desktop-linux-arm64',
  ])
    assert.ok([release.jobs[name].needs].flat().includes('server-cores'), name);

  // seal-release verifies the draft before the refs move, publish verifies it again as it makes it public
  for (const [job, command] of [
    ['seal-release', 'verify-desktop'],
    ['publish', 'publish-desktop'],
  ]) {
    assert.ok([release.jobs[job].needs].flat().includes('server-bundle-assets'), job);
    const step = release.jobs[job].steps.find((candidate) =>
      (candidate.run ?? '').includes(`release-assets.mjs ${command}`)
    );
    assert.equal(step.env.SERVER_BUNDLES_MANIFEST, '${{ needs.server-bundle-assets.outputs.manifest }}', command);
  }
});

test('the Developer ID reaches only the signing job', () => {
  const holders = Object.entries(build.jobs).filter(([, job]) =>
    SECRETS.some((name) => JSON.stringify(job).includes(`secrets.${name}`))
  );
  assert.deepEqual(
    holders.map(([name]) => name),
    ['sign-darwin']
  );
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
  const deletes = job.steps.filter((step) => step.if === 'always()' && /security delete-keychain/.test(step.run ?? ''));
  const starts = job.steps.filter((step) => /sign-server-cores\.mjs --start/.test(step.run ?? ''));
  assert.equal(starts.length, 1, 'one step runs the signed core');
  const at = (step) => job.steps.indexOf(step);
  assert.ok(
    deletes.some((step) => at(importers[0]) < at(step) && at(step) < at(starts[0])),
    'the core starts once an always() step has deleted the keychain'
  );
});
