// @test-input ../../.github/workflows/build-runtime.yml
// @test-input ../../.github/workflows/deploy.yml
// @test-input ../../.github/workflows/refresh-runtime-manifest.yml
// @test-input ../../.github/workflows/desktop-package.yml
// @test-input ../build-runtime-windows.ps1
// @test-input ../lib/stage-postgres-runtime-windows.ps1
// @test-input ../sign-runtime-windows.ps1
// @test-input ../smoke-runtime-negative.ps1
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';

import { parse } from 'yaml';

const AZURE_SECRETS = ['AZURE_TENANT_ID', 'AZURE_CLIENT_ID', 'AZURE_CLIENT_SECRET'];
const SIGNING_ACTION = 'azure/artifact-signing-action@060bd64444f20b44a416ec642dfcc1e6a862fae3';
const EXCLUDED_CREDENTIALS = [
  'exclude-workload-identity-credential',
  'exclude-managed-identity-credential',
  'exclude-shared-token-cache-credential',
  'exclude-visual-studio-credential',
  'exclude-visual-studio-code-credential',
  'exclude-azure-cli-credential',
  'exclude-azure-powershell-credential',
  'exclude-azure-developer-cli-credential',
  'exclude-interactive-browser-credential',
];
const WIN_ASSET = 'mixdog-runtime-win32-x64-pg16.4-pgvector0.8.2.tar.gz';

const readText = (rel) => readFileSync(new URL(rel, import.meta.url), 'utf8');
const loadWorkflow = (name) => parse(readText(`../../.github/workflows/${name}`));
const hasAzureSecretRef = (value) =>
  /secrets\.AZURE_/i.test(typeof value === 'string' ? value : JSON.stringify(value ?? {}));
const pathLines = (value) =>
  String(value ?? '')
    .trim()
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter(Boolean);
const extractRequired = (text, pattern, label) => {
  const match = pattern.exec(text);
  assert.ok(match, `Missing ${label}`);
  return match[1];
};
const normalizeExpr = (value) =>
  String(value ?? '')
    .replace(/\s+/g, ' ')
    .replace(/\(\s+/g, '(')
    .replace(/\s+\)/g, ')')
    .trim();

test('callers forward only Azure signing secrets and isolate them to sign-windows', () => {
  const buildRuntime = loadWorkflow('build-runtime.yml');
  const deploy = loadWorkflow('deploy.yml');
  const refresh = loadWorkflow('refresh-runtime-manifest.yml');

  assert.deepEqual(Object.keys(buildRuntime.on), ['workflow_call']);
  for (const secret of AZURE_SECRETS) {
    assert.ok(Object.hasOwn(buildRuntime.on.workflow_call.secrets ?? {}, secret), secret);
  }
  for (const [label, call] of [
    ['deploy.yml#runtime', deploy.jobs.runtime],
    ['refresh-runtime-manifest.yml#refresh', refresh.jobs.refresh],
  ]) {
    assert.equal(call.uses, './.github/workflows/build-runtime.yml', label);
    assert.notEqual(call.secrets, 'inherit', label);
    assert.deepEqual(Object.keys(call.secrets ?? {}).sort(), [...AZURE_SECRETS].sort(), label);
    for (const secret of AZURE_SECRETS) {
      assert.equal(call.secrets[secret], `\${{ secrets.${secret} }}`, `${label} -> ${secret}`);
    }
  }
  assert.equal(deploy.jobs.runtime.if, "${{ !inputs.rehearsal && needs.plan.outputs.runtime_needed == 'true' }}");
  const planRun = deploy.jobs.plan.steps.find((s) => s.id === 'plan')?.run ?? '';
  assert.match(planRun, /'scripts\/sign-runtime-windows\.ps1'/);
  assert.match(planRun, /'scripts\/lib\/stage-postgres-runtime-windows\.ps1'/);

  assert.equal(hasAzureSecretRef(buildRuntime.env), false);
  for (const [name, job] of Object.entries(buildRuntime.jobs)) {
    assert.notEqual(job['continue-on-error'], true, name);
    assert.equal(hasAzureSecretRef(job.env), false, `${name} job env`);
    if (name !== 'sign-windows') assert.equal(hasAzureSecretRef(job), false, name);
    for (const step of job.steps ?? []) {
      assert.notEqual(step['continue-on-error'], true, `${name}/${step.name ?? step.uses}`);
      if (step.uses && !step.uses.startsWith('./')) {
        assert.match(step.uses, /@[0-9a-f]{40}\b/, `${name}: ${step.uses}`);
        assert.ok(!step.uses.startsWith('actions/cache@') && !step.uses.startsWith('actions/cache/save@'), name);
      }
      if (step.uses?.startsWith('actions/checkout@')) {
        assert.equal(step.with?.ref, '${{ inputs.sha }}', name);
        assert.equal(step.with?.['persist-credentials'], false, name);
      }
    }
  }
});

test('Windows release build skips caches, builds fresh, and transfers a staged directory', () => {
  const { build } = loadWorkflow('build-runtime.yml').jobs;
  assert.equal(build.strategy['fail-fast'], false);
  assert.deepEqual(build.strategy.matrix.include.map((e) => `${e.os}-${e.arch}`).sort(), [
    'darwin-arm64',
    'darwin-x64',
    'linux-arm64',
    'linux-x64',
    'win32-x64',
  ]);
  assert.ok(build.steps[0]?.uses?.startsWith('actions/checkout@'));

  for (const step of build.steps.filter((s) => s.uses?.startsWith('actions/cache/restore@'))) {
    assert.match(step.if ?? '', /runner\.os != 'Windows'/, step.name);
    assert.doesNotMatch(String(step.with?.path ?? ''), /PostgreSQL/i, step.name);
  }
  const winBuild = build.steps.find((s) => s.name === 'Build (windows)');
  assert.equal(winBuild?.if, "runner.os == 'Windows' && needs.gate.outputs.mode == 'build'");
  assert.match(winBuild?.run ?? '', /\.\\\$\{\{ matrix\.script \}\} -Fresh\b/);

  const winExistingSmoke = build.steps.find((s) => /smoke-runtime-negative\.ps1/.test(s.run ?? ''));
  assert.equal(winExistingSmoke?.if, "runner.os == 'Windows' && needs.gate.outputs.mode != 'build'");

  const unsignedUp = build.steps.find((s) => s.with?.name?.startsWith('runtime-unsigned-'));
  assert.equal(unsignedUp?.if, "runner.os == 'Windows' && needs.gate.outputs.mode == 'build'");
  assert.equal(unsignedUp?.with?.['if-no-files-found'], 'error');
  assert.equal(unsignedUp?.with?.path, 'build/runtime-${{ matrix.os }}-${{ matrix.arch }}/runtime/');

  const smokedUp = build.steps.find((s) => s.with?.name?.startsWith('runtime-smoked-'));
  assert.equal(smokedUp?.if, "runner.os != 'Windows' || needs.gate.outputs.mode != 'build'");
});

test('sign-windows, smoke-windows, and aggregate enforce isolated signing and the five-platform gate', () => {
  const { 'sign-windows': signWin, 'smoke-windows': smokeWin, aggregate } = loadWorkflow('build-runtime.yml').jobs;
  const desktop = loadWorkflow('desktop-package.yml');

  assert.deepEqual([signWin.needs].flat(), ['gate', 'build']);
  assert.equal(signWin.if, "needs.gate.outputs.mode == 'build'");
  assert.equal(signWin['runs-on'], 'windows-2022');
  assert.deepEqual(signWin.permissions, { contents: 'read' });
  assert.equal(signWin.steps[1]?.uses, './.github/actions/assert-sha');
  assert.equal(signWin.steps[1]?.with?.expected, '${{ inputs.sha }}');
  assert.doesNotMatch(
    signWin.steps.map((s) => s.run ?? '').join('\n'),
    /smoke-runtime-negative\.ps1|build-runtime-windows\.ps1|postgres\.exe|initdb\.exe|pg_ctl\.exe|psql\.exe/
  );

  const preflightIdx = signWin.steps.findIndex((s) => hasAzureSecretRef(s.env));
  const dlIdx = signWin.steps.findIndex((s) => s.uses?.startsWith('actions/download-artifact@'));
  const prepIdx = signWin.steps.findIndex((s) => /sign-runtime-windows\.ps1\s+-Mode\s+Prepare\b/.test(s.run ?? ''));
  const signIdx = signWin.steps.findIndex((s) => s.uses === SIGNING_ACTION);
  const packIdx = signWin.steps.findIndex((s) => /sign-runtime-windows\.ps1\s+-Mode\s+Pack\b/.test(s.run ?? ''));
  const cleanIdx = signWin.steps.findIndex((s) => s.if === 'always()' && /Remove-Item/.test(s.run ?? ''));
  const upIdx = signWin.steps.findIndex((s) => s.uses?.startsWith('actions/upload-artifact@'));
  assert.ok(preflightIdx >= 0 && preflightIdx < dlIdx && dlIdx < prepIdx && prepIdx < signIdx);
  assert.ok(signIdx < packIdx && packIdx < upIdx && cleanIdx > signIdx);
  assert.deepEqual(
    signWin.steps.filter((s) => hasAzureSecretRef(s)).map((s) => signWin.steps.indexOf(s)),
    [preflightIdx, signIdx]
  );
  const preflightRun = signWin.steps[preflightIdx].run ?? '';
  assert.doesNotMatch(preflightRun, /\$env:AZURE_|GITHUB_ENV|GITHUB_OUTPUT|GITHUB_PATH/);
  for (const secret of AZURE_SECRETS) {
    assert.equal(signWin.steps[preflightIdx].env[secret], `\${{ secrets.${secret} }}`);
    assert.ok(preflightRun.includes(`'${secret}'`));
  }

  assert.equal(
    signWin.steps[dlIdx].with.name,
    'runtime-unsigned-${{ needs.gate.outputs.tag }}-${{ inputs.sha }}-win32-x64'
  );
  assert.equal(signWin.steps[dlIdx].with.path, '${{ runner.temp }}\\runtime-sign\\stage');
  assert.equal(signWin.steps[dlIdx].with['digest-mismatch'], 'error');

  const desktopRun = desktop.jobs.package.steps.find((s) => s.id === 'windows-package')?.run ?? '';
  const signWith = signWin.steps[signIdx].with;
  assert.equal(signWith['azure-tenant-id'], '${{ secrets.AZURE_TENANT_ID }}');
  assert.equal(signWith['azure-client-id'], '${{ secrets.AZURE_CLIENT_ID }}');
  assert.equal(signWith['azure-client-secret'], '${{ secrets.AZURE_CLIENT_SECRET }}');
  assert.equal(signWith.endpoint, extractRequired(desktopRun, /-c\.win\.azureSignOptions\.endpoint=([^\s']+)/, 'ep'));
  assert.equal(
    signWith['signing-account-name'],
    extractRequired(desktopRun, /-c\.win\.azureSignOptions\.codeSigningAccountName=([^\s']+)/, 'account')
  );
  assert.equal(signWith['trusted-signing-account-name'], undefined);
  assert.equal(
    signWith['certificate-profile-name'],
    extractRequired(desktopRun, /-c\.win\.azureSignOptions\.certificateProfileName=([^\s']+)/, 'profile')
  );
  assert.equal(signWith.files, '${{ runner.temp }}\\runtime-sign\\target\\vector.dll');
  assert.equal(signWith['files-folder'], undefined);
  assert.equal(signWith['files-catalog'], undefined);
  assert.equal(signWith['file-digest'], 'SHA256');
  assert.equal(signWith['timestamp-rfc3161'], 'http://timestamp.acs.microsoft.com');
  assert.equal(signWith['timestamp-digest'], 'SHA256');
  assert.equal(signWith['cache-dependencies'], 'false');
  assert.equal(signWith.trace, 'false');
  assert.equal(signWith['exclude-environment-credential'], 'false');
  for (const key of EXCLUDED_CREDENTIALS) assert.equal(signWith[key], 'true', key);

  assert.equal(
    signWin.steps[upIdx].with.name,
    'runtime-signed-${{ needs.gate.outputs.tag }}-${{ inputs.sha }}-win32-x64'
  );
  assert.equal(signWin.steps[upIdx].with['if-no-files-found'], 'error');
  assert.deepEqual(pathLines(signWin.steps[upIdx].with.path), [`signed/${WIN_ASSET}`, `signed/${WIN_ASSET}.sha256`]);

  assert.deepEqual([smokeWin.needs].flat(), ['gate', 'sign-windows']);
  assert.equal(smokeWin.if, "needs.gate.outputs.mode == 'build'");
  assert.equal(smokeWin['runs-on'], 'windows-2022');
  assert.deepEqual(smokeWin.permissions, { contents: 'read' });
  assert.equal(smokeWin.env.RUNTIME_SMOKE_INPUT, 'signed');
  assert.equal(smokeWin.env.RUNTIME_SMOKE_OUTPUT, 'smoked');
  const smokeDl = smokeWin.steps.find((s) => s.uses?.startsWith('actions/download-artifact@'));
  assert.equal(smokeDl?.with?.name, 'runtime-signed-${{ needs.gate.outputs.tag }}-${{ inputs.sha }}-win32-x64');
  assert.equal(smokeDl?.with?.['digest-mismatch'], 'error');
  const smokeRunIdx = smokeWin.steps.findIndex((s) => /smoke-runtime-negative\.ps1/.test(s.run ?? ''));
  const smokeUpIdx = smokeWin.steps.findIndex((s) => s.uses?.startsWith('actions/upload-artifact@'));
  assert.ok(smokeRunIdx >= 0 && smokeRunIdx < smokeUpIdx);
  assert.equal(
    smokeWin.steps[smokeUpIdx].with.name,
    'runtime-smoked-${{ needs.gate.outputs.tag }}-${{ inputs.sha }}-win32-x64'
  );

  assert.deepEqual([aggregate.needs].flat(), ['gate', 'build', 'sign-windows', 'smoke-windows']);
  assert.equal(
    normalizeExpr(aggregate.if),
    "${{ always() && !cancelled() && needs.gate.result == 'success' && needs.gate.outputs.mode != 'skip' && " +
      "needs.build.result == 'success' && ((needs.gate.outputs.mode == 'build' && needs.sign-windows.result == " +
      "'success' && needs.smoke-windows.result == 'success') || (needs.gate.outputs.mode != 'build' && " +
      "needs.sign-windows.result == 'skipped' && needs.smoke-windows.result == 'skipped')) }}"
  );
});

test('Windows runtime scripts pin publisher identity, fail closed, and keep local staging', () => {
  const desktop = loadWorkflow('desktop-package.yml');
  const signScript = readText('../sign-runtime-windows.ps1');
  const smokeScript = readText('../smoke-runtime-negative.ps1');
  const buildScript = readText('../build-runtime-windows.ps1');

  assert.equal(
    extractRequired(signScript, /\[string\]\$ExpectedSubject\s*=\s*'([^']+)'/, 'subject'),
    desktop.jobs.prepare.env.MIXDOG_SECURE_DESKTOP_SIGNER_SUBJECT
  );
  assert.equal(
    extractRequired(signScript, /\[string\]\$ExpectedProfileEku\s*=\s*'([^']+)'/, 'profile EKU'),
    desktop.jobs.prepare.env.MIXDOG_SECURE_DESKTOP_SIGNER_EKU
  );
  for (const pattern of [
    /Get-AuthenticodeSignature\s+-LiteralPath/,
    /\$sig\.Status\s+-cne\s+'Valid'/,
    /\$sig\.SignatureType\s+-cne\s+'Authenticode'/,
    /\$null\s+-eq\s+\$sig\.TimeStamperCertificate/,
    /\$sig\.SignerCertificate\.Subject\s+-cne\s+\$Subject/,
    /1\.3\.6\.1\.5\.5\.7\.3\.3/,
    /X509EnhancedKeyUsageExtension/,
    /Assert-NoReparsePoint/,
    /Assert-MixdogWindowsPgRuntime/,
    /Write-MixdogWindowsRuntimeArchive/,
  ]) {
    assert.match(signScript, pattern);
  }
  assert.doesNotMatch(
    signScript,
    /postgres\.exe|initdb\.exe|pg_ctl\.exe|psql\.exe|Invoke-TrustedSigning|Invoke-ArtifactSigning|\btar\b(?!\.gz\b)/i
  );

  const verifyPos = smokeScript.search(/sign-runtime-windows\.ps1['"]?\)\s+-Mode\s+Verify\s+-FilePath/);
  const layoutPos = smokeScript.search(/Assert-MixdogWindowsPgRuntime/);
  const postgresPos = smokeScript.search(/postgres\.exe/);
  assert.ok(verifyPos >= 0 && verifyPos < postgresPos);
  assert.ok(layoutPos >= 0 && layoutPos < postgresPos);
  assert.match(smokeScript, /lib\\vector\.dll/);
  assert.doesNotMatch(smokeScript, /AllowUnsigned|SkipSign/i);

  assert.match(buildScript, /\[switch\]\$Fresh/);
  assert.match(buildScript, /if\s*\(-not\s+\$Fresh\s+-and\s+\(Test-Path\s+-LiteralPath\s+\$VectorDllBuilt\)\)/);
  assert.match(buildScript, /Write-MixdogWindowsRuntimeArchive/);
  assert.doesNotMatch(buildScript, /AZURE_|Invoke-TrustedSigning|Invoke-ArtifactSigning|sign-runtime-windows\.ps1/);
});
