import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { registerHooks } from 'node:module';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';

registerHooks({
  resolve(specifier, context, next) {
    return specifier === 'electron'
      ? {
          url: 'data:text/javascript,export const app={isPackaged:false},safeStorage={isEncryptionAvailable:()=>true,encryptString:(s)=>Buffer.from(s),decryptString:(b)=>b.toString()};export const session={},BrowserWindow={};',
          shortCircuit: true,
        }
      : next(specifier, context);
  },
});
const { importBrowserCookies } = await import('./profile-import-cookies.ts');
const { BrowserProfileImportService } = await import('./profile-import.ts');

const NO_FAILURES = { decryption: 0, domainMismatch: 0, invalidEncoding: 0, invalidPartition: 0 };

/** A cookie jar that keeps cookies as Chromium lists them; `refuse` names the ones it will not store. */
function fakeJar(refuse = () => false) {
  const cookies = new Map();
  const watchers = new Set();
  const keyOf = (cookie) => `${cookie.domain}|${cookie.name}|${cookie.path ?? '/'}`;
  const put = (cookie) => {
    cookies.set(keyOf(cookie), { path: '/', ...cookie });
    for (const watcher of watchers) watcher(cookie, false);
  };
  return {
    supportsPartitions: true,
    put,
    drop: (cookie) => {
      cookies.delete(keyOf(cookie));
      for (const watcher of watchers) watcher(cookie, true);
    },
    value: (domain, name) => cookies.get(`${domain}|${name}|/`)?.value,
    get: async () => [...cookies.values()],
    set: async ({ url, domain, ...details }) => {
      if (refuse(details)) throw new Error('refused');
      put({ ...details, domain: domain ?? new URL(url).hostname });
    },
    remove: async () => {},
    flushStore: async () => {},
    watch: (watcher) => {
      watchers.add(watcher);
      return () => watchers.delete(watcher);
    },
    watchers,
  };
}
const cookie = (domain, name, value, httpOnly = true) => ({ domain, name, value, path: '/', secure: true, httpOnly });

/** Chrome's cookies at each run, imported into one jar with the marks carried
 *  along; `during.backup` runs while an import takes its backup. */
function browserPair() {
  const jar = fakeJar();
  const marks = new Set();
  const during = { backup: () => {} };
  const run = (source, stillSelected) =>
    importBrowserCookies({ cookies: jar }, source, async () => during.backup(), NO_FAILURES, stillSelected, marks);
  return { jar, during, automatic: (...source) => run(source, () => true), manual: (...source) => run(source) };
}

/** Runs `page` once, right after the import stored a cookie named `name`. */
function afterStoring(jar, name, page) {
  const { set } = jar;
  jar.set = async (details) => {
    await set(details);
    if (details.name !== name) return;
    jar.set = set;
    page();
  };
}

test('an automatic import leaves a site signed in here alone, and a manual one replaces it', async () => {
  const { jar, automatic, manual } = browserPair();
  jar.put(cookie('.site.test', 'session', 'mixdog'));
  jar.put(cookie('.site.test', 'csrf', 'mixdog', false));
  const chrome = [
    cookie('.site.test', 'session', 'chrome'),
    cookie('.site.test', 'csrf', 'chrome', false),
    cookie('.site.test', 'theme', 'chrome', false),
    cookie('other.test', 'session', 'chrome'),
  ];
  assert.equal((await automatic(...chrome)).imported, 1);
  assert.deepEqual(
    [jar.value('.site.test', 'session'), jar.value('.site.test', 'csrf'), jar.value('.site.test', 'theme')],
    ['mixdog', 'mixdog', undefined]
  );
  assert.equal(jar.value('other.test', 'session'), 'chrome');

  assert.equal((await manual(...chrome)).imported, 4);
  assert.equal(jar.value('.site.test', 'session'), 'chrome');
});

test('a tracking cookie from a visit here does not keep the sign-in Chrome has out', async () => {
  const { jar, automatic } = browserPair();
  jar.put(cookie('.site.test', 'visitor', 'mixdog'));
  await automatic(
    cookie('.site.test', 'visitor', 'chrome'),
    cookie('.site.test', 'session', 'chrome'),
    cookie('account.site.test', 'csrf', 'chrome', false)
  );
  assert.equal(jar.value('.site.test', 'session'), 'chrome');
  assert.equal(jar.value('account.site.test', 'csrf'), 'chrome');
  assert.equal(jar.value('.site.test', 'visitor'), 'mixdog', 'and is itself kept');
});

test('an imported sign-in follows Chrome until the site renews it here', async () => {
  const { jar, automatic } = browserPair();
  const chrome = (version) => [cookie('site.test', 'session', version), cookie('site.test', 'rotating', version)];
  await automatic(...chrome('chrome-1'));
  await automatic(...chrome('chrome-2'));
  assert.equal(jar.value('site.test', 'session'), 'chrome-2');

  jar.put(cookie('site.test', 'rotating', 'renewed-here'));
  await automatic(...chrome('chrome-3'));
  assert.deepEqual(
    [jar.value('site.test', 'session'), jar.value('site.test', 'rotating')],
    ['chrome-2', 'renewed-here'],
    'one session is never mixed from both browsers'
  );
});

test('the same cookie name on an unrelated host of the site is no sign-in there', async () => {
  const { jar, automatic } = browserPair();
  jar.put(cookie('wiki.corp.test', 'JSESSIONID', 'mixdog'));
  await automatic(cookie('wiki.corp.test', 'JSESSIONID', 'chrome'), cookie('mail.corp.test', 'JSESSIONID', 'chrome'));
  assert.equal(jar.value('wiki.corp.test', 'JSESSIONID'), 'mixdog');
  assert.equal(jar.value('mail.corp.test', 'JSESSIONID'), 'chrome');
});

test('a sign-in made here while an automatic import runs is left alone; a manual import replaces it', async () => {
  const chrome = (version) => [
    cookie('first.test', 'first', version),
    cookie('.site.test', 'session', version),
    cookie('www.site.test', 'csrf', version, false),
    cookie('last.test', 'last', version),
  ];
  const signIn = (jar) => () => jar.put(cookie('.site.test', 'session', 'mixdog'));
  for (const moment of ['backup', 'writes']) {
    const { jar, during, automatic } = browserPair();
    if (moment === 'backup') during.backup = signIn(jar);
    else afterStoring(jar, 'first', signIn(jar));
    const outcome = await automatic(...chrome('chrome-1'));
    assert.deepEqual([outcome.imported, outcome.leftForNextRun], [2, true], moment);
    assert.equal(jar.value('.site.test', 'session'), 'mixdog', moment);
    assert.equal(jar.value('www.site.test', 'csrf'), undefined);
    assert.equal(jar.value('last.test', 'last'), 'chrome-1');
    assert.equal(jar.watchers.size, 0);

    during.backup = () => {};
    const next = await automatic(...chrome('chrome-2'));
    assert.deepEqual([next.imported, next.leftForNextRun], [2, undefined]);
    assert.equal(jar.value('.site.test', 'session'), 'mixdog', 'it was not taken for an imported one');
  }

  const { jar, during, manual } = browserPair();
  during.backup = signIn(jar);
  assert.equal((await manual(...chrome('chrome-1'))).imported, 4);
  assert.equal(jar.value('.site.test', 'session'), 'chrome-1');
});

test('a sign-out here while an automatic import runs is not undone by it', async () => {
  const { jar, during, automatic } = browserPair();
  await automatic(cookie('site.test', 'session', 'chrome-1'));
  during.backup = () => jar.drop(cookie('site.test', 'session', 'chrome-1'));
  await automatic(cookie('site.test', 'session', 'chrome-1'));
  assert.equal(jar.value('site.test', 'session'), undefined);
});

test('failing to clear an old widened cookie fails the import instead of counting as a skipped cookie', async () => {
  const { jar, manual } = browserPair();
  jar.put(cookie('.site.test', 'session', 'widened'));
  jar.remove = async () => {
    throw new Error('storage failed');
  };
  await assert.rejects(manual(cookie('site.test', 'session', 'chrome'), cookie('other.test', 'session', 'chrome')), {
    imported: 1,
    failed: 1,
    skipped: 0,
  });
});

test('cookies this browser cannot store are skipped by reason and the rest is imported', async () => {
  const jar = fakeJar(({ name }) => name === '__Host-insecure');
  const good = Array.from({ length: 30 }, (_, index) => cookie(`site${index}.test`, 'session', 'v'));
  const outcome = await importBrowserCookies(
    { cookies: jar },
    [
      ...good,
      cookie('site.test', '', 'nameless'),
      cookie('my_app.site.test', 'underscore', 'v'),
      cookie('[::1]', 'ipv6', 'v'),
      cookie('user@site.test', 'not-a-host', 'v'),
      { ...cookie('site.test', 'extension', 'v'), partitionKey: { topLevelSite: 'chrome-extension://id' } },
      cookie('site.test', '__Host-insecure', 'v'),
    ],
    async () => {},
    { ...NO_FAILURES, invalidEncoding: 2, invalidPartition: 1 }
  );
  assert.deepEqual(outcome, { imported: 33, skipped: { encoding: 2, partition: 2, malformed: 1, refused: 1 } });
  assert.equal(jar.value('site.test', ''), 'nameless');
});

test('cookies Chrome could not decrypt or verify still fail the import, after the rest is stored', async () => {
  for (const kind of ['decryption', 'domainMismatch']) {
    const jar = fakeJar();
    await assert.rejects(
      importBrowserCookies({ cookies: jar }, [cookie('site.test', 'session', 'v')], async () => {}, {
        ...NO_FAILURES,
        [kind]: 1,
      }),
      { imported: 1, failed: 1, skipped: 0 }
    );
    assert.equal(jar.value('site.test', 'session'), 'v');
  }
});

const isWindows = process.platform === 'win32';

/** The import service over a fixture Chrome folder; `source.cookies` is what Chrome holds now. */
function service(t, jar, source) {
  const root = mkdtempSync(join(tmpdir(), 'mixdog-own-cookies-'));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const chrome = join(root, 'chrome');
  const data = join(root, 'data');
  for (const folder of [data, join(chrome, 'Default'), join(chrome, 'Profile 1')])
    mkdirSync(folder, { recursive: true });
  writeFileSync(join(root, 'chrome.exe'), '');
  writeFileSync(
    join(chrome, 'Local State'),
    JSON.stringify({
      profile: { last_used: 'Profile 1', info_cache: { Default: { name: 'A' }, 'Profile 1': { name: 'B' } } },
      os_crypt: { app_bound_encrypted_key: 'fixture' },
    })
  );
  const brought = [];
  const importer = new BrowserProfileImportService({
    userDataDirectory: data,
    temporaryDirectory: root,
    partition: {},
    cookieJar: jar,
    chromeUserDataDirectory: chrome,
    chromeExecutablePath: join(root, 'chrome.exe'),
    prepareChromeForImport: async () => {},
    readNativeCookies: async (_profile, route) => ({
      version: 2,
      sourceCount: source.cookies.length,
      expired: 0,
      cookies: source.cookies,
      failures: NO_FAILURES,
      ...(route.returnKey
        ? {
            appBoundKey: {
              key: Buffer.alloc(32, 7).toString('base64'),
              blobSha256: createHash('sha256').update('fixture', 'utf8').digest('hex'),
            },
          }
        : {}),
    }),
    onSignInsImported: (imported) => brought.push(imported),
  });
  const progress = [];
  const manual = () =>
    importer.importProfile(
      {
        jobId: 'fixture-job-1',
        sourceId: 'chrome',
        profileId: 'Default',
        items: ['cookies'],
        administratorApproved: true,
      },
      (update) => progress.push(update)
    );
  return { importer, manual, progress, data, brought };
}

test('one cookie the browser refuses leaves the import successful, recorded and ready for automatic runs', {
  skip: !isWindows,
}, async (t) => {
  const source = { cookies: [cookie('site.test', 'session', 'v'), cookie('site.test', 'bad', 'v')] };
  const { importer, manual, progress } = service(
    t,
    fakeJar(({ name }) => name === 'bad'),
    source
  );
  const result = await manual();
  assert.deepEqual([result.counts.cookies, result.skipped, result.errors], [1, { cookies: 1 }, {}]);
  assert.deepEqual([progress.at(-1).state, progress.at(-1).skipped], ['completed', 1]);
  const state = await importer.cookieAutoImportState.read();
  assert.deepEqual(state.readyProfiles, ['Default']);
  assert.deepEqual(state.profileStatus.Default.lastSkipped, { refused: 1 });
});

test('what an import wrote is remembered, sealed, across runs of the service and forgotten with the imported data', {
  skip: !isWindows,
}, async (t) => {
  const jar = fakeJar();
  const source = { cookies: [cookie('site.test', 'session', 'chrome-1')] };
  const { importer, manual, data } = service(t, jar, source);
  const marksFile = join(data, 'browser-imported-cookie-marks.bin');
  await manual();
  assert.doesNotMatch(readFileSync(marksFile, 'utf8'), /site\.test|chrome-1/);

  source.cookies = [cookie('site.test', 'session', 'chrome-2')];
  assert.deepEqual(await importer.runAutomaticCookieImport('Default'), { state: 'imported', count: 1 });
  assert.equal(jar.value('site.test', 'session'), 'chrome-2');

  jar.put(cookie('site.test', 'session', 'mixdog'));
  source.cookies = [cookie('site.test', 'session', 'chrome-3')];
  assert.deepEqual(await importer.runAutomaticCookieImport('Default'), { state: 'imported', count: 0 });
  assert.equal(jar.value('site.test', 'session'), 'mixdog');

  await importer.clearImportedData();
  assert.throws(() => readFileSync(marksFile), { code: 'ENOENT' });
});

test('an automatic import that left a changed site alone runs again on the same Chrome data', {
  skip: !isWindows,
}, async (t) => {
  const jar = fakeJar();
  const source = { cookies: [cookie('first.test', 'first', 'chrome'), cookie('site.test', 'session', 'chrome')] };
  const { importer, manual, data } = service(t, jar, source);
  await manual();
  writeFileSync(join(data, '..', 'chrome', 'Default', 'Cookies'), 'fixture');
  source.cookies = source.cookies.map((row) => ({ ...row, value: 'chrome-2' }));
  afterStoring(jar, 'first', () => jar.put(cookie('site.test', 'visitor', 'mixdog', false)));
  assert.deepEqual(await importer.runAutomaticCookieImport('Default'), { state: 'imported', count: 1 });
  assert.equal(jar.value('site.test', 'session'), 'chrome');
  assert.deepEqual(await importer.runAutomaticCookieImport('Default'), { state: 'imported', count: 2 });
  assert.equal(jar.value('site.test', 'session'), 'chrome-2');
  assert.deepEqual(await importer.runAutomaticCookieImport('Default'), { state: 'skipped', reason: 'unchanged' });
});

test('an import tells where the cookies it stored are sent, an automatic one of none unchanged or left to a sign-in made here', {
  skip: !isWindows,
}, async (t) => {
  const jar = fakeJar(({ name }) => name === 'bad');
  const chrome = (version, own = version) => [
    cookie('.google.test', 'session', version),
    cookie('accounts.google.test', 'step', 'same'),
    cookie('refused.test', 'bad', version),
    cookie('own.test', 'session', own),
  ];
  const source = { cookies: chrome('chrome-1').slice(0, 3) };
  const { importer, manual, brought } = service(t, jar, source);
  await manual();
  const told = () => brought.splice(0).map((one) => [one.automatic, one.cookies.map(({ domain }) => domain)]);
  assert.doesNotMatch(JSON.stringify(brought), /chrome-1|session/, 'neither value nor name');
  assert.deepEqual(brought[0].cookies[1], {
    ...{ domain: 'accounts.google.test', hostOnly: true, path: '/', secure: true, partitionKey: undefined },
  });
  assert.deepEqual(told(), [[false, ['.google.test', 'accounts.google.test']]]);

  jar.put(cookie('own.test', 'session', 'mixdog'));
  source.cookies = chrome('chrome-2');
  await importer.runAutomaticCookieImport('Default');
  assert.deepEqual(told(), [[true, ['.google.test']]]);

  source.cookies = chrome('chrome-2', 'chrome-3');
  await importer.runAutomaticCookieImport('Default');
  assert.deepEqual(told(), [], 'nothing changed, nothing told');

  // A page the automatic import passed over is opened by the one the user asks for.
  source.cookies = chrome('chrome-2').slice(0, 3);
  await manual();
  assert.deepEqual(told(), [[false, ['.google.test', 'accounts.google.test']]]);
});

test('the source names the profile Chrome was last used with', { skip: !isWindows }, async (t) => {
  const { importer } = service(t, fakeJar(), { cookies: [] });
  assert.equal((await importer.sources())[0].lastUsedProfileId, 'Profile 1');
});
