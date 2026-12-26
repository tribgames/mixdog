// One headless Chrome per test file. Every case gets a browser context of its own (cookies, storage, cache, permissions,
// service workers), closed with the case, so nothing a case leaves behind reaches the next one.
import { after } from 'node:test';
import puppeteer from 'puppeteer-core';
import { pageHearsReplyStyle } from './reply-style.mjs';
import { openWarmPage } from './warm-pages.mjs';

let shared = null;
after(async () => {
  const browser = await shared?.catch(() => null);
  await browser?.close();
});

/** The file's Chrome, for a file that opens contexts of its own in it. */
export function sharedBrowser(launch = (options) => puppeteer.launch(options)) {
  if (shared) return shared;
  const pending = launch({
    ...(process.env.CHROME_PATH ? { executablePath: process.env.CHROME_PATH } : { channel: 'chrome' }),
    headless: true,
  });
  shared = pending;
  // A crash rejects the calls of the case it hit; the next case launches a new Chrome.
  const forget = () => {
    if (shared === pending) shared = null;
  };
  pending.then((browser) => browser.once('disconnected', forget), forget);
  return pending;
}

/** A fresh browser context on the file's Chrome, closed after `t`; `launch` starts that Chrome (puppeteer.launch by
 *  default). */
export async function freshContext(t, { launch = (options) => puppeteer.launch(options) } = {}) {
  const browser = await sharedBrowser(launch);
  // Puppeteer rejects the case's pending calls with "Target closed"; this names why.
  const lost = () => t.diagnostic('the shared Chrome disconnected mid-case (crashed, killed or closed)');
  browser.once('disconnected', lost);
  t.after(() => browser.off('disconnected', lost));
  const context = await browser.createBrowserContext();
  // A context dies with its Chrome; closing it then would only fail the hook too.
  t.after(() => browser.connected && context.close());
  return context;
}

/** A `launch` for pages that draw with WebGL: without a GPU, as on CI, Chrome refuses a context unless its software one is
 *  allowed by name. */
export const launchWithWebgl = (options) => puppeteer.launch({ ...options, args: ['--enable-unsafe-swiftshader'] });

/** A page in a fresh browser context (see freshContext); `replyStyle`: how much of a turn's work it shows. */
export async function freshPage(t, options) {
  const page = await (await freshContext(t, options)).newPage();
  await pageHearsReplyStyle(page, options?.replyStyle);
  return page;
}

/** A page for a case whose app comes from `pageAssets`: a new document with emptied storage in the renderer process of the
 *  file's page before it (openWarmPage), so only the first of an `origin` compiles the app. */
export async function warmPage(t, { launch = (options) => puppeteer.launch(options), origin, replyStyle } = {}) {
  const { page, close } = await openWarmPage(await sharedBrowser(launch), { origin });
  t.after(() => page.browser().connected && close());
  await pageHearsReplyStyle(page, replyStyle);
  return page;
}
