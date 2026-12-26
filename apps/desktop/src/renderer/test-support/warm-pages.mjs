// Fresh pages that do not each load the app anew. A page opened by another stays in its renderer process, where the source
// of the app (page-assets.mjs) and what V8 compiled of it stand: a case gets a new tab, document and script state, and
// the stored data of its origin emptied, for a tenth of what a page in a browser context of its own costs.
const pools = new WeakMap();

/** The page of `context` whose popups (openBeside) are the warm ones, on `origin` ('': blank). */
export async function openKeeper(context, origin) {
  const keeper = await context.newPage();
  // A page reads its opener only from the same origin.
  if (origin) {
    await keeper.setRequestInterception(true);
    keeper.on('request', (request) => request.respond({ contentType: 'text/html', body: '' }));
    await keeper.goto(origin);
  }
  return keeper;
}

/** A new blank page in the renderer process of `keeper`. */
export async function openBeside(keeper) {
  const [page] = await Promise.all([
    new Promise((resolve) => keeper.once('popup', resolve)),
    keeper.evaluate(() => void window.open('about:blank')),
  ]);
  return page;
}

export async function clearOrigin(page, origin) {
  const cdp = await page.createCDPSession();
  await cdp.send('Storage.clearDataForOrigin', { origin, storageTypes: 'all' });
  await cdp.detach();
}

async function openHost(browser, origin) {
  const context = await browser.createBrowserContext();
  const keeper = await openKeeper(context, origin);
  const host = { context, keeper, origin, busy: true, gone: false };
  const lost = () => {
    host.gone = true;
  };
  keeper.once('error', lost);
  keeper.once('close', lost);
  return host;
}

/** A new page of `browser`, still blank, for documents of `origin` ('': ones set as content), and what closes it. Pages
 *  open at one time are strangers to each other: each has a browser context of its own, which the next page after it
 *  takes over. */
export async function openWarmPage(browser, { origin = '' } = {}) {
  if (!pools.has(browser)) pools.set(browser, []);
  const pool = pools.get(browser);
  let host = pool.find((one) => one.origin === origin && !one.busy && !one.gone);
  if (host) host.busy = true;
  else {
    host = await openHost(browser, origin);
    pool.push(host);
  }
  const page = await openBeside(host.keeper);
  if (origin) await clearOrigin(page, origin);
  page.once('close', () => {
    host.busy = false;
  });
  return { page, close: async () => page.isClosed() || (await page.close()) };
}
