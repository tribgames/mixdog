import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { existsSync } from 'node:fs';
import { mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';
import test from 'node:test';

import electron from 'electron';
import { build } from 'esbuild';

const PRELOADS = ['browser-page', 'browser-site'];

/** Built with the app's own options: they rename and wrap functions, which code sent to a page must survive. */
const bundled = (relativePath) =>
  build({
    entryPoints: [fileURLToPath(new URL(relativePath, import.meta.url))],
    bundle: true,
    platform: 'node',
    format: 'cjs',
    minify: true,
    keepNames: true,
    external: ['electron'],
    logLevel: 'error',
    write: false,
  }).then(({ outputFiles }) => outputFiles[0].contents);

/** Runs the fixture as the built app lays itself out: main/ beside preload/. */
async function runFixture() {
  const directory = await mkdtemp(join(tmpdir(), 'mixdog-site-identity-'));
  try {
    await Promise.all([mkdir(join(directory, 'main')), mkdir(join(directory, 'preload'))]);
    await writeFile(
      join(directory, 'package.json'),
      JSON.stringify({ name: 'mixdog-desktop', version: '1.2.3', main: 'main/index.js' })
    );
    await writeFile(join(directory, 'main/index.js'), await bundled('./test-fixtures/site-identity.ts'));
    for (const name of PRELOADS) {
      const source = `../../preload/${name}.ts`;
      if (existsSync(new URL(source, import.meta.url))) {
        await writeFile(join(directory, `preload/${name}.js`), await bundled(source));
      }
    }
    const env = { ...process.env, SITE_IDENTITY_DIRECTORY: directory };
    delete env.ELECTRON_RUN_AS_NODE;
    const run = await promisify(execFile)(electron, [directory], {
      env,
      windowsHide: true,
      timeout: 60_000,
      maxBuffer: 8 * 1024 * 1024,
    }).catch((error) => error);
    const stdout = String(run.stdout ?? '');
    const evidence = `\n--- stdout ---\n${stdout.slice(-4000)}\n--- stderr ---\n${String(run.stderr ?? '').slice(-8000)}`;
    assert.ok(!(run instanceof Error), `fixture failed: ${String(run.message).split('\n')[0]}${evidence}`);
    const marker = stdout.split('SITE_IDENTITY_RESULT ')[1];
    assert.ok(marker, `fixture exited without a SITE_IDENTITY_RESULT marker${evidence}`);
    return JSON.parse(marker.split('\n')[0]);
  } finally {
    await rm(directory, { recursive: true, force: true, maxRetries: 10, retryDelay: 150 });
  }
}

const APP_AGENT =
  /^(Mozilla\/5\.0 \([^)]+\) AppleWebKit\/537\.36 \(KHTML, like Gecko\)) mixdog-desktop\/1\.2\.3 (Chrome\/(\d+)[\d.]+ Electron\/[\d.]+) (Safari\/537\.36)$/;

test('a page of the partition names the engine on Google sign-in and Chrome elsewhere, and has no passkey autofill', {
  timeout: 90_000,
  // Like the lane's other suites: the Linux CI lanes have no display server.
  skip: process.platform !== 'win32' && 'Windows only',
}, async (t) => {
  const { appAgent, pane } = await runFixture();
  const [, start, engine, major, end] = APP_AGENT.exec(appAgent) ?? [];
  assert.ok(start, `the app's own agent string: ${appAgent}`);
  const ENGINE = `${start} ${engine} ${end}`;
  const CHROME = `${start} Chrome/${major}.0.0.0 ${end}`;
  const sentAs = (request) => (new URL(`https://${request.url}`).host === 'accounts.google.com' ? ENGINE : CHROME);

  /** Header and script of one document agree, and the client hints are the engine's own. */
  const identifiesAs = (page, agent, label) => {
    assert.equal(page.userAgent, agent, `${label}: navigator.userAgent`);
    assert.equal(page.appVersion, agent.replace('Mozilla/', ''), `${label}: navigator.appVersion`);
    assert.ok(page.brands.includes('Chromium'), `${label}: brands ${page.brands}`);
    assert.ok(!page.brands.includes('Google Chrome'), `${label}: brands ${page.brands}`);
  };
  const requests = (sent, urls, label) => {
    const seen = sent.filter(({ url }) => !url.startsWith('redirector.gvt1.com'));
    assert.deepEqual(
      seen.map(({ url }) => url),
      urls,
      label
    );
    for (const request of seen) assert.equal(request.userAgent, sentAs(request), `${label}: ${request.url}`);
    assert.match(String(seen.at(-1).brands), /"Chromium"/, `${label}: the page's request keeps its client hints`);
  };

  await t.test('a redirect into Google and one back out', () => {
    identifiesAs(pane.site.page, CHROME, 'before');
    requests(pane.site.sent, ['site.test/', 'site.test/data'], 'before');
    assert.equal(pane.toGoogle.url, 'https://accounts.google.com/signin');
    identifiesAs(pane.toGoogle.page, ENGINE, 'on Google');
    requests(
      pane.toGoogle.sent,
      ['site.test/redirect', 'accounts.google.com/signin', 'accounts.google.com/data'],
      'on Google'
    );
    assert.equal(pane.fromGoogle.url, 'https://site.test/callback');
    identifiesAs(pane.fromGoogle.page, CHROME, 'after');
    requests(pane.fromGoogle.sent, ['accounts.google.com/redirect', 'site.test/callback', 'site.test/data'], 'after');
  });

  await t.test('frames and service workers go by their own address', () => {
    identifiesAs(pane.otherFrame.page, CHROME, "another site's frame on Google");
    requests(pane.otherFrame.sent, ['site.test/frame', 'site.test/data'], "another site's frame on Google");
    identifiesAs(pane.googleFrame.page, ENGINE, "Google's frame on another site");
    requests(
      pane.googleFrame.sent,
      ['accounts.google.com/frame', 'accounts.google.com/data'],
      "Google's frame on another site"
    );
    for (const [documents, agent, site] of [
      [pane.localDocuments, ENGINE, 'Google'],
      [pane.siteLocalDocuments, CHROME, 'another site'],
    ]) {
      identifiesAs(documents.srcdoc, agent, `a srcdoc frame of ${site}`);
      identifiesAs(documents.blank, agent, `an about:blank popup of ${site}`);
    }
    identifiesAs(pane.serviceWorker, ENGINE, "Google's service worker");
    identifiesAs(pane.siteServiceWorker, CHROME, "another site's service worker");
  });

  await t.test("a popup on Google and back on the site; neither the page nor its popup's frame has Node", () => {
    identifiesAs(pane.popup.page, ENGINE, 'popup');
    requests(pane.popup.sent, ['accounts.google.com/popup', 'accounts.google.com/data'], 'popup');
    identifiesAs(pane.popupBack.page, CHROME, 'popup after');
    requests(pane.popupBack.sent, ['site.test/callback', 'site.test/data'], 'popup after');
    assert.equal(pane.node, 'undefinedundefined', 'the page has no Node');
    assert.equal(pane.popupFrameNode, 'undefinedundefined', 'nor does a frame of its popup');
  });

  await t.test('a look-alike host is any other site; an emulated agent string stays the chosen one', () => {
    identifiesAs(pane.lookAlike.page, CHROME, 'look-alike');
    requests(
      pane.lookAlike.sent,
      ['accounts.google.com.evil.test/signin', 'accounts.google.com.evil.test/data'],
      'look-alike'
    );
    assert.equal(pane.emulated.page.userAgent, 'Custom/2.0');
    assert.deepEqual(
      pane.emulated.sent.map(({ userAgent }) => userAgent),
      ['Custom/2.0', 'Custom/2.0']
    );
  });

  await t.test('an autofill request never reaches an authenticator; the passkey a button asks for does', () => {
    for (const [label, passkeys] of [
      ['pane', pane.passkeys],
      ['popup', pane.popupPasskeys],
    ]) {
      assert.deepEqual(
        passkeys,
        {
          available: false,
          capabilities: [false, false],
          platformAuthenticator: true,
          created: 'public-key',
          used: 'public-key',
          upgraded: 'NotAllowedError',
          autofillMeanwhile: 'pending',
          autofillAborted: 'AbortError',
          native: 'function () { [native code] }',
        },
        label
      );
    }
  });
});
