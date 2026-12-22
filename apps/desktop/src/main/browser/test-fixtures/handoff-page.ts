/**
 * Fixture for handoff-page.electron.test.mjs: the real browser host behind the
 * real host role methods, driven the way the core drives them (the engine lane
 * opens the page, the hand-over facts come through `host/browser/command`), on
 * a background page nothing ever shows, with a login saved for its site.
 * No window is shown. Prints `HANDOFF_PAGE_RESULT <json>`.
 */
import { createServer } from 'node:https';
import type { AddressInfo } from 'node:net';
import { join } from 'node:path';

import { app, BrowserWindow, webContents } from 'electron';

import { createBrowserCommandHost } from '../../host/browser-command';
import { serveLazyBrowserEngine } from '../../host/browser-engine-lazy';
import type { HostConnection } from '../../host/connection';
import { createBrowserHost } from '../host';
import { CERT, KEY } from './site-certificate';

const directory = process.env.HANDOFF_PAGE_DIRECTORY as string;
app.setPath('userData', join(directory, 'profile'));
app.commandLine.appendSwitch('no-proxy-server');
app.on('window-all-closed', () => undefined);
BrowserWindow.prototype.show = () => undefined;

const SESSION = 'handoff-session';
/** Its page is the one the agent works in, asked for with no tab name. */
const UNNAMED = 'unnamed-session';
const TAB = 'user-login';
const ICON =
  'data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==';

const server = createServer({ key: KEY, cert: CERT }, (_request, response) => {
  response.setHeader('Content-Type', 'text/html; charset=utf-8');
  response.end(`<!doctype html><title>The Internet</title><link rel="icon" href="${ICON}">
    <form><input name="username"><input name="password" type="password"><button>Login</button></form>`);
});

type Handler = (params: unknown, signal: AbortSignal) => Promise<unknown>;

async function run(LOGIN: string): Promise<unknown> {
  const shell = new BrowserWindow({ show: false });
  await shell.loadURL('data:text/html,<title>shell</title>');
  const browser = createBrowserHost(shell, { hostId: 'fixture-host', remoteSession: false });
  browser.ensurePartitionSession().setCertificateVerifyProc((_request, verified) => verified(0));
  await browser.partitionReady();
  await browser.browserVaultSave({ origin: LOGIN, username: 'tomsmith', password: 'stored-password' });

  const requests = new Map<string, Handler>();
  const connection: HostConnection = {
    request: async () => ({}),
    notify: () => undefined,
    sendBinary: () => undefined,
    handleRequest: (method, handler) => void requests.set(method, handler),
    handleNotification: () => undefined,
    servedMethods: () => [...requests.keys()],
    onClose: () => undefined,
  };
  const role = browser.hostRole();
  const engine = serveLazyBrowserEngine(connection, () => role.engine);
  createBrowserCommandHost(
    connection,
    role.runner,
    { remoteBrowserControl: role.view.remoteBrowserControl, remote: role.remote },
    engine.engineMode
  );
  const call = async (method: string, params: Record<string, unknown>) =>
    (await requests.get(method)?.(params, new AbortController().signal)) as Record<string, unknown>;
  const command = async (action: string, input: Record<string, unknown>, threadId = SESSION, internal = true) => {
    const started = Date.now();
    const answer = await call('host/browser/command', { threadId, action, input, internal }).catch((error) => ({
      error: String(error?.message ?? error),
    }));
    return { answer, ms: Date.now() - started };
  };

  const open = async (sessionId: string, tab: Record<string, unknown>) => {
    const { page } = (await call('host/browser/pages/resolve', { sessionId, open: { reveal: false }, ...tab })) as {
      page: { pageId: string; facts: { documentId: string } };
    };
    const { pageId, facts } = page;
    await call('host/browser/page/navigate', {
      pageId,
      kind: 'url',
      url: LOGIN,
      expect: { documentId: facts.documentId },
    });
    return pageId;
  };
  const pageId = await open(SESSION, { background: true, tab: { pageId: TAB } });
  const guest = webContents.getAllWebContents().find((contents) => contents.getURL() === LOGIN);
  if (!guest) throw new Error('the page did not open');
  await open(UNNAMED, {});
  while (!browser.browserPageIdentity(LOGIN)?.favicon) await new Promise((resolve) => setTimeout(resolve, 20));

  const facts = async (id: string) => ({
    login: await command('login_accounts', { url: LOGIN, request_id: `secret_${id}-login-0001`, tab: TAB }),
    untabbed: await command('login_accounts', { url: LOGIN, request_id: `secret_${id}-login-0002` }, UNNAMED),
    card: await command('page_card', { url: LOGIN, tab: pageId }),
    secret: await command('secret_bind', { request_id: `secret_${id}-bind-0001`, field: 'password', tab: TAB }),
  });
  const results: Record<string, unknown> = { pageId, engineMode: engine.engineMode() };
  results.hidden = await facts('hidden');
  results.url = await command('page_url', { tab: TAB });
  results.tool = await command('snapshot', { tab: TAB });

  const never = () => new Promise<never>(() => undefined);
  for (const each of webContents.getAllWebContents()) {
    each.capturePage = never;
    const send = each.debugger.sendCommand.bind(each.debugger);
    each.debugger.sendCommand = (method, ...rest) =>
      method === 'Page.captureScreenshot' ? never() : send(method, ...rest);
  }
  results.stalled = await facts('stalled');

  const request_id = 'secret_hidden-bind-0001';
  const { answer: precheck } = await command('secret_precheck', { request_id });
  results.precheck = precheck;
  results.filled = await command('secret_fill', {
    request_id,
    value: 'typed-password',
    username: 'tomsmith',
  });
  results.typed = await guest.executeJavaScript('[...document.querySelectorAll("input")].map((input) => input.value)');

  // The same reads from a caller that is not this PC's core.
  results.outside = [];
  for (const action of ['saved_login_admit', 'saved_login_value', 'page_url', 'secret_bind']) {
    const input = { turn_id: 1, origin: new URL(LOGIN).origin, account: 'tomsmith', field: 'password', tab: TAB };
    (results.outside as unknown[]).push((await command(action, input, SESSION, false)).answer);
  }

  // What may happen to the page while the user types into the card.
  const during: Record<string, string> = {
    hash: 'new Promise((done) => { addEventListener("hashchange", done); location.hash = "next"; })',
    pushState: 'history.pushState(null, "", "/login/step-2")',
    replaceState: 'history.replaceState(null, "", "/login?lang=ko")',
    replaced: 'document.forms[0].outerHTML = document.forms[0].outerHTML',
    reload: 'location.reload()',
  };
  const answers: Record<string, unknown> = {};
  for (const [name, script] of Object.entries(during)) {
    const asked = { request_id: `secret_during-${name}-0001` };
    await command('secret_bind', { ...asked, field: 'password', tab: TAB });
    const reloaded = name === 'reload' && new Promise((done) => guest.once('did-finish-load', () => done(null)));
    await guest.executeJavaScript(`${script}; 0`);
    await reloaded;
    const checked = (await command('secret_precheck', asked)).answer as { text?: string };
    const value = `typed-${name}`;
    const sent =
      checked.text === 'ready' ? await command('secret_fill', { ...asked, value, username: 'tomsmith' }) : null;
    const typed = await guest.executeJavaScript('document.querySelector("[type=password]").value');
    answers[name] = [checked.text, (sent?.answer as { text?: string })?.text ?? null, typed === value];
  }
  results.during = answers;

  await browser.dispose();
  shell.destroy();
  return results;
}

server.listen(0, '127.0.0.1', () => {
  void app
    .whenReady()
    .then(() => run(`https://localhost:${(server.address() as AddressInfo).port}/login`))
    .then(
      (results) => {
        console.log(`HANDOFF_PAGE_RESULT ${JSON.stringify(results)}`);
        app.exit(0);
      },
      (error) => {
        console.error(error);
        app.exit(1);
      }
    );
});
