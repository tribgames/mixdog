import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { nativeBrowserImporterPath, resolvePackagedBrowserImporter } from './browser/profile-import-native.ts';

test('browser password import trusts only the packaged native-tools importer', async () => {
  const root = await mkdtemp(join(tmpdir(), 'mixdog-browser-import-trust-'));
  try {
    const resourcesPath = join(root, 'resources');
    const nativeTools = join(resourcesPath, 'native-tools');
    const expected = nativeBrowserImporterPath({
      isPackaged: true,
      platform: 'win32',
      resourcesPath,
      cwd: join(root, 'source'),
    });
    const foreign = join(root, 'foreign', 'mixdog-browser-import.exe');
    const environment = {
      isPackaged: true,
      platform: 'win32',
      resourcesPath,
      requestedPath: expected,
    };
    assert.equal(
      await resolvePackagedBrowserImporter({
        ...environment,
        isPackaged: false,
      }),
      undefined
    );
    assert.equal(
      await resolvePackagedBrowserImporter({
        ...environment,
        platform: 'linux',
      }),
      undefined
    );
    assert.equal(
      await resolvePackagedBrowserImporter({
        ...environment,
        requestedPath: foreign,
      }),
      undefined
    );
    assert.equal(await resolvePackagedBrowserImporter(environment), undefined);

    await mkdir(nativeTools, { recursive: true });
    const unsignedFixture = Buffer.from('unsigned browser importer fixture');
    await writeFile(expected, unsignedFixture);
    assert.equal(await resolvePackagedBrowserImporter(environment), undefined);
    await writeFile(join(nativeTools, 'bitwarden_chromium_import_helper.exe'), 'unsigned helper fixture');

    const accepted = await resolvePackagedBrowserImporter(environment);
    assert.deepEqual(accepted, {
      executable: expected,
      sha256: createHash('sha256').update(unsignedFixture).digest('hex'),
    });
    assert.equal(
      nativeBrowserImporterPath({
        isPackaged: false,
        platform: 'win32',
        resourcesPath,
        cwd: join(root, 'source'),
      }),
      join(root, 'source', 'native', 'mixdog-browser-import', 'target', 'release', 'mixdog-browser-import.exe')
    );
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

// The policy strings live inline in the window bootstrap, so this is the one place
// that guards the injection boundary: dev tooling never loosens the packaged policy.
test('development CSP supports Vite refresh without weakening production scripts', async () => {
  const main = await readFile(new URL('./index.ts', import.meta.url), 'utf8');
  const policies = [...main.matchAll(/`(default-src [^`]+)`/g)].map((match) => match[1]);
  const development = policies.find((policy) => policy.includes("'unsafe-eval'"));
  const production = policies.find((policy) => !policy.includes("'unsafe-eval'"));
  assert.match(development || '', /script-src 'self' 'unsafe-eval' 'unsafe-inline'/);
  assert.equal(production?.match(/script-src[^;]*/)?.[0], "script-src 'self'");
});

// Packaging wiring has no runtime test short of building the installer (the live artifact
// test only checks that out/preload/index.js exists), so each contract keeps its key line.
const text = (path) => readFile(new URL(path, import.meta.url), 'utf8');

test('packaged Markdown worker resolves DOM-dependent parsers through worker-safe entries', async () => {
  assert.ok((await text('../../electron.vite.config.ts')).includes('find: /^hast-util-from-html-isomorphic$/'));
});

test('a closed stdio pipe cannot crash the main process', async () => {
  assert.match(await text('./index.ts'), /\[process\.stdout, process\.stderr\][\s\S]{0,120}?on\?\.\('error'/);
});

test('Windows Crashpad starts locally in the instance that holds the lock, before any window', async () => {
  const main = await text('./index.ts');
  const profile = main.indexOf("app.setPath('userData'");
  const lock = main.indexOf('app.requestSingleInstanceLock()');
  const reporter = main.indexOf('crashReporter.start(');
  const window = main.indexOf('new BrowserWindow(');
  assert.ok(profile >= 0 && profile < reporter, 'the user-data directory is configured before Crashpad starts');
  assert.ok(
    lock > 0 && lock < reporter && reporter < window,
    'a second launch exits first; the instance that stays starts Crashpad before any window'
  );
  assert.match(main.slice(lock, reporter), /if \(holdsSingleInstanceLock && process\.platform === 'win32'\)/);
  assert.match(main.slice(reporter, window), /uploadToServer:\s*false/);
});

// The mixdog:// registration per OS: session-link-scheme.test.mjs.
test('Windows installer is one-click and per-user', async () => {
  const builder = await text('../../electron-builder.yml');
  assert.match(builder, /oneClick:\s*true/);
  assert.match(builder, /perMachine:\s*false/);
});

test('runtime preparation reads back the architecture of every native artifact it packages', async () => {
  const preparation = await text('../../scripts/prepare-runtime.mjs');
  assert.match(preparation, /assertTargetArchitecture\(destination,\s*`Native tool \$\{kind\}`\)/);
  assert.match(preparation, /assertTargetArchitecture\(\s*source,\s*`Runtime addon \$\{/);
});
