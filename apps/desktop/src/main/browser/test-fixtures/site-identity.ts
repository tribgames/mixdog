/**
 * Fixture for site-identity.electron.test.mjs: real pages of the Browser Use
 * partition (a pane page and its popup), with the real preloads, on sites
 * served from this process under their own names.
 * No window is shown. Prints `SITE_IDENTITY_RESULT <json>`.
 */
import { createServer, type IncomingMessage, type ServerResponse } from 'node:http';
import { createServer as createHttpsServer } from 'node:https';
import type { AddressInfo } from 'node:net';
import { join } from 'node:path';

import { app, BrowserWindow, session, type WebContents, type WebFrameMain } from 'electron';

import { offscreenWindowOptions, popupWindowOptions } from '../guest-lifecycle';
import { createBrowserPageWindow } from '../page-window';
import { createBrowserPartition } from '../partition';
import { CERT, KEY } from './site-certificate';

const directory = process.env.SITE_IDENTITY_DIRECTORY as string;
app.setPath('userData', join(directory, 'profile'));
// The system's proxy discovery would ask this process's servers for wpad.dat.
app.commandLine.appendSwitch('no-proxy-server');
app.on('window-all-closed', () => undefined);
BrowserWindow.prototype.show = () => undefined;
app.on('web-contents-created', (_event, contents) =>
  contents.on('preload-error', (_failure, path, error) => console.error('preload failed:', path, error))
);

// The session trusts this certificate for every name below.

const GOOGLE = 'https://accounts.google.com';
const SITE = 'https://site.test';
const LOOK_ALIKE = 'https://accounts.google.com.evil.test';

const READ = `({
  userAgent: navigator.userAgent,
  appVersion: navigator.appVersion,
  brands: (navigator.userAgentData?.brands ?? []).map(({ brand }) => brand),
})`;

const sent: Array<{ url: string; userAgent?: string; brands?: string | string[] }> = [];
/** What the sites were asked with since the last call. */
const takeSent = () => sent.splice(0);

/** A page that reads its identity in its first script, under a policy as strict as a sign-in page's. */
function serve(request: IncomingMessage, response: ServerResponse): void {
  const url = new URL(request.url ?? '/', `https://${request.headers.host}`);
  if (url.pathname === '/favicon.ico') {
    response.writeHead(404).end();
    return;
  }
  // Not recorded: the engine asks for it again whenever it checks for an update.
  if (url.pathname === '/worker.js') {
    response.setHeader('Cache-Control', 'no-store');
    response.setHeader('Content-Type', 'text/javascript');
    response.end(`onmessage = ({ source }) => source.postMessage(${READ});`);
    return;
  }
  sent.push({
    url: `${url.host}${url.pathname}`,
    userAgent: request.headers['user-agent'],
    brands: request.headers['sec-ch-ua'],
  });
  response.setHeader('Cache-Control', 'no-store');
  if (url.pathname === '/redirect') {
    response.writeHead(302, { Location: url.searchParams.get('to') ?? '/' }).end();
    return;
  }
  if (url.pathname === '/data') {
    response.end('data');
    return;
  }
  response.setHeader('Content-Type', 'text/html; charset=utf-8');
  response.setHeader(
    'Content-Security-Policy',
    "script-src 'nonce-n'; worker-src 'self'; require-trusted-types-for 'script'"
  );
  response.end(`<!doctype html><title>page</title><script nonce="n">
    window.first = ${READ};
    window.loaded = fetch('/data').then(() => true);
  </script>`);
}

const FIRST = 'window.loaded.then(() => window.first)';
const read = (frame: WebContents | WebFrameMain) => frame.executeJavaScript(FIRST);

/** Loads `address` in a frame of `page` and reads that frame's identity. */
async function inFrame(page: WebContents, address: string): Promise<unknown> {
  const known = new Set(page.mainFrame.frames);
  await page.executeJavaScript(`new Promise((done) => {
    const frame = document.createElement('iframe');
    frame.onload = () => done(true);
    frame.src = ${JSON.stringify(address)};
    document.body.append(frame);
  })`);
  const frame = page.mainFrame.frames.find((candidate) => !known.has(candidate));
  if (!frame) throw new Error(`no frame for ${address}`);
  return read(frame);
}

/** Documents of `page` with no address of their own: a srcdoc frame's first script, and an about:blank popup. */
async function inLocalDocuments(page: WebContents): Promise<unknown> {
  return page.executeJavaScript(
    `(async () => {
    const policy = trustedTypes.createPolicy('local', { createHTML: (html) => html });
    const frame = document.createElement('iframe');
    frame.srcdoc = policy.createHTML(${JSON.stringify(`<script nonce="n">window.first = ${READ};</script>`)});
    await new Promise((done) => {
      frame.onload = done;
      document.body.append(frame);
    });
    const popup = window.open('about:blank');
    const { navigator } = popup;
    const blank = ${READ};
    popup.close();
    return { srcdoc: frame.contentWindow.first, blank };
  })()`,
    true
  );
}

/** What a page's own script gets by leaving for `address`. */
async function leaveFor(page: WebContents, address: string): Promise<unknown> {
  const loaded = new Promise<void>((resolve) => page.once('did-finish-load', () => resolve()));
  await page.executeJavaScript(`location.href = ${JSON.stringify(address)}; true`);
  await loaded;
  return { url: page.getURL(), page: await read(page), sent: takeSent() };
}

async function inPopup(page: WebContents, address: string): Promise<{ result: unknown; popup: WebContents }> {
  const created = new Promise<WebContents>((resolve) => {
    app.once('web-contents-created', (_event, contents) => resolve(contents));
  });
  await page.executeJavaScript(`window.open(${JSON.stringify(address)}); true`, true);
  const popup = await created;
  await new Promise<void>((resolve) => popup.once('did-finish-load', () => resolve()));
  return { result: { url: popup.getURL(), page: await read(popup), sent: takeSent() }, popup };
}

const PUBLIC_KEY = `{ challenge: new Uint8Array(32), rpId: location.hostname, timeout: 15000, allowCredentials: known }`;
const NEW_KEY = `{
  challenge: new Uint8Array(32),
  rp: { id: location.hostname, name: 'Test' },
  user: { id: new Uint8Array(8), name: 'u', displayName: 'U' },
  pubKeyCredParams: [{ type: 'public-key', alg: -7 }],
  authenticatorSelection: { residentKey: 'required' },
}`;

/** The passkey calls of a sign-in page: an autofill request as it loads, then the site's button. A virtual
 *  authenticator stands in for the system's, so no dialog can open here whoever answers. */
async function passkeys(page: WebContents): Promise<unknown> {
  page.debugger.attach('1.3');
  try {
    await page.debugger.sendCommand('WebAuthn.enable', { enableUI: false });
    await page.debugger.sendCommand('WebAuthn.addVirtualAuthenticator', {
      options: {
        protocol: 'ctap2',
        transport: 'internal',
        hasResidentKey: true,
        hasUserVerification: true,
        isUserVerified: true,
        automaticPresenceSimulation: true,
      },
    });
    return await page.executeJavaScript(
      `(async () => {
        const outcome = (promise) => promise.then((value) => value?.type ?? String(value), (error) => error.name);
        const available = await PublicKeyCredential.isConditionalMediationAvailable();
        const capabilities = await PublicKeyCredential.getClientCapabilities();
        const created = await navigator.credentials.create({ publicKey: ${NEW_KEY} });
        const known = [{ type: 'public-key', id: created.rawId }];
        const abort = new AbortController();
        let autofill = 'pending';
        const waiting = outcome(
          navigator.credentials.get({ mediation: 'conditional', publicKey: ${PUBLIC_KEY}, signal: abort.signal })
        ).then((result) => (autofill = result));
        const upgraded = await outcome(navigator.credentials.create({ mediation: 'conditional', publicKey: ${NEW_KEY} }));
        const used = await outcome(navigator.credentials.get({ publicKey: ${PUBLIC_KEY} }));
        const autofillMeanwhile = autofill;
        abort.abort();
        return {
          available,
          capabilities: [capabilities.conditionalGet, capabilities.conditionalCreate],
          platformAuthenticator: capabilities.userVerifyingPlatformAuthenticator,
          created: created.type,
          used,
          upgraded,
          autofillMeanwhile,
          autofillAborted: await waiting,
          native: Function.prototype.toString.call(navigator.credentials.get),
        };
      })()`,
      true
    );
  } finally {
    page.debugger.detach();
  }
}

async function serviceWorker(page: WebContents): Promise<unknown> {
  return page.executeJavaScript(`(async () => {
    const policy = trustedTypes.createPolicy('worker', { createScriptURL: (url) => url });
    await navigator.serviceWorker.register(policy.createScriptURL('/worker.js'));
    const { active } = await navigator.serviceWorker.ready;
    return new Promise((done) => {
      navigator.serviceWorker.onmessage = ({ data }) => done(data);
      navigator.serviceWorker.startMessages();
      active.postMessage('who');
    });
  })()`);
}

async function run(): Promise<unknown> {
  const appAgent = app.userAgentFallback;
  const partition = createBrowserPartition({
    windowSession: session.defaultSession,
    assertResolvedResourceUrlAllowed: async () => {},
    downloadsDirectory: () => directory,
    sessionIdForGuest: () => undefined,
    defaultSessionId: 'default',
  });
  partition.session.setCertificateVerifyProc((_request, verified) => verified(0));
  const windows: Array<{ destroy(): void }> = [];
  const { window, guest } = createBrowserPageWindow(offscreenWindowOptions());
  windows.push(window);
  guest.setWindowOpenHandler(() => ({ action: 'allow', overrideBrowserWindowOptions: popupWindowOptions() }));
  guest.on('did-create-window', (child) => windows.push(child));

  const pane: Record<string, unknown> = {};
  const visit = async (address: string) => {
    await guest.loadURL(address);
    return { url: guest.getURL(), page: await read(guest), sent: takeSent() };
  };
  pane.site = await visit(`${SITE}/`);
  pane.toGoogle = await leaveFor(guest, `${SITE}/redirect?to=${encodeURIComponent(`${GOOGLE}/signin`)}`);
  pane.otherFrame = { page: await inFrame(guest, `${SITE}/frame`), sent: takeSent() };
  pane.localDocuments = await inLocalDocuments(guest);
  pane.serviceWorker = await serviceWorker(guest);
  pane.passkeys = await passkeys(guest);
  pane.node = await guest.executeJavaScript('typeof require + typeof process');
  takeSent();
  pane.fromGoogle = await leaveFor(guest, `${GOOGLE}/redirect?to=${encodeURIComponent(`${SITE}/callback`)}`);
  pane.googleFrame = { page: await inFrame(guest, `${GOOGLE}/frame`), sent: takeSent() };
  const popup = await inPopup(guest, `${GOOGLE}/popup`);
  pane.popup = popup.result;
  pane.popupPasskeys = await passkeys(popup.popup);
  pane.popupFrameNode = await popup.popup.executeJavaScript(`(() => {
    const frame = document.body.appendChild(document.createElement('iframe'));
    return typeof frame.contentWindow.require + typeof frame.contentWindow.process;
  })()`);
  takeSent();
  pane.popupBack = await leaveFor(popup.popup, `${SITE}/callback`);
  pane.lookAlike = await visit(`${LOOK_ALIKE}/signin`);
  pane.siteLocalDocuments = await inLocalDocuments(guest);
  pane.siteServiceWorker = await serviceWorker(guest);
  // An agent string an emulation chose stays the one both halves carry.
  guest.debugger.attach('1.3');
  await guest.debugger.sendCommand('Network.setUserAgentOverride', { userAgent: 'Custom/2.0' });
  takeSent();
  pane.emulated = await visit(`${GOOGLE}/emulated`);
  guest.debugger.detach();
  takeSent();
  for (const each of windows) each.destroy();
  partition.dispose();
  return { appAgent, pane };
}

const secure = createHttpsServer({ key: KEY, cert: CERT }, serve);
const plain = createServer(serve);
Promise.all([secure, plain].map((server) => new Promise<void>((done) => server.listen(0, '127.0.0.1', done))))
  .then(() => {
    const [httpsPort, httpPort] = [secure, plain].map((server) => (server.address() as AddressInfo).port);
    app.commandLine.appendSwitch(
      'host-resolver-rules',
      `MAP *:443 127.0.0.1:${httpsPort}, MAP *:80 127.0.0.1:${httpPort}`
    );
    return app.whenReady();
  })
  .then(run)
  .then(
    (result) => {
      console.log(`SITE_IDENTITY_RESULT ${JSON.stringify(result)}`);
      app.exit(0);
    },
    (error) => {
      console.error(error);
      app.exit(1);
    }
  );
