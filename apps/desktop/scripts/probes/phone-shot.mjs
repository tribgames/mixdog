// Usage (from apps/desktop):
//   node scripts/probes/phone-shot.mjs --out=<dir> [--port=<cdpPort>] [--eval=<file.eval> ...]
//     [--width=412[,320,...] --height=915 --scale=1] [--chrome=<exe>]
// Without --port, reuses a running phone-relay isolated instance or starts one with the supervisor's built-in relay.
// Writes <out>/phone-home.png, then for each --eval file (an async function body; its `return` value is
// printed under "results") writes <out>/phone-<file name>.png. Several widths give one file per width of each step,
// <out>/phone-<step>-<width>.png, from one load of the page.
// The browser is the instance's own, kept by its supervisor: the first run starts and pairs it, later runs attach.
import { existsSync } from 'node:fs';
import { mkdir, readFile } from 'node:fs/promises';
import { basename, join, resolve } from 'node:path';
import { parseArgs } from 'node:util';
import puppeteer from 'puppeteer-core';

import { ensureInstance, findLeaseByPort, isolatedRoot, phoneBrowserEndpoint } from '../dev-isolated.mjs';

const { values } = parseArgs({
  options: {
    port: { type: 'string' },
    out: { type: 'string' },
    eval: { type: 'string', multiple: true, default: [] },
    width: { type: 'string', default: '412' },
    height: { type: 'string', default: '915' },
    scale: { type: 'string', default: '1' },
    chrome: { type: 'string' },
  },
});
if (!values.out)
  throw new Error('usage: phone-shot.mjs --out=<dir> [--port=<cdpPort>] [--eval=<file.eval>]');
const chrome =
  values.chrome ||
  process.env.CHROME ||
  [
    'C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe',
    'C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe',
    '/usr/bin/google-chrome',
    '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome',
  ].find(existsSync);
if (!chrome) throw new Error('No Chrome/Edge found; pass --chrome=<exe>.');
const sleep = (ms) => new Promise((done) => setTimeout(done, ms));
const out = resolve(values.out);
await mkdir(out, { recursive: true });

const root = isolatedRoot();
let cdpPort = values.port;
if (!cdpPort) {
  const info = await ensureInstance({ root, phoneRelay: true });
  cdpPort = String(info.cdpPort);
}
const lease = await findLeaseByPort(root, cdpPort);
if (!lease) throw new Error(`No isolated instance on CDP ${cdpPort}; start one with dev:isolated:ensure --phone-relay.`);
if (!/^ws:\/\/(?:127\.0\.0\.1|localhost):\d{1,5}\/?$/.test(lease.relayUrl || '')) {
  throw new Error(`Instance is not on a loopback relay (relayUrl=${lease.relayUrl}); start it with --phone-relay.`);
}
const widths = values.width.split(',').map(Number);
const viewport = (width) => ({
  width,
  height: Number(values.height),
  deviceScaleFactor: Number(values.scale),
  isMobile: true,
  hasTouch: true,
});

const desktop = await puppeteer.connect({ browserURL: `http://127.0.0.1:${cdpPort}`, defaultViewport: null });
let browser;

try {
  // The app page itself: a paired instance also hosts remote-transport-peer.html on the same origin.
  const home = (await desktop.pages()).find((page) =>
    /^(?:http:\/\/127\.0\.0\.1:\d+\/|file:\/\/.*\/renderer\/index\.html)(?:[?#].*)?$/.test(page.url())
  );
  if (!home) throw new Error(`No renderer page on CDP ${cdpPort}.`);
  // Purely event-driven wait on the core's `remote` section push (no polling, no arbitrary timers):
  // wait until the core pushes the `remote` section, call getRemoteAccessInfo() to activate remote access,
  // and if the relay leg is still registering, wait for the next `remote` section update carrying relayBrowserUrl.
  // Core link close or CDP disconnect rejects immediately.
  const url = await home.evaluate(async () => {
    const api = window.mixdogDesktop;
    const hasRemoteSection = (entries) =>
      Array.isArray(entries) && entries.some((entry) => entry.section === 'remote' && entry.key === null);
    const waitForRemoteSection = () =>
      new Promise((resolveWait, rejectWait) => {
        const done = (fn, value) => {
          off();
          fn(value);
        };
        const off = api.sections.subscribe((push) => {
          if (push.kind === 'status' && push.status === 'closed') {
            done(rejectWait, new Error(push.link?.closed?.message || 'Core connection closed before remote section arrived.'));
            return;
          }
          if (
            (push.kind === 'sections' && push.changes.some((c) => c.section === 'remote' && c.key === null)) ||
            (push.kind === 'replace' && push.stage === 'commit')
          ) {
            api.sections
              .snapshot()
              .then((snap) => {
                if (hasRemoteSection(snap.entries)) done(resolveWait);
              })
              .catch((err) => done(rejectWait, err));
          }
        });
        api.sections
          .snapshot()
          .then((snap) => {
            if (hasRemoteSection(snap.entries)) done(resolveWait);
          })
          .catch((err) => done(rejectWait, err));
      });

    await waitForRemoteSection();
    const initial = await api.getRemoteAccessInfo();
    if (initial?.relayBrowserUrl) return initial.relayBrowserUrl;
    if (initial?.enabled === false) {
      throw new Error('Remote access is disabled on this instance.');
    }

    return await new Promise((resolveUrl, rejectUrl) => {
      let checking = false;
      const done = (fn, value) => {
        off();
        fn(value);
      };
      const check = () => {
        if (checking) return;
        checking = true;
        api
          .getRemoteAccessInfo({ activate: false })
          .then((info) => {
            checking = false;
            if (info?.relayBrowserUrl) done(resolveUrl, info.relayBrowserUrl);
            else if (info?.enabled === false) done(rejectUrl, new Error('Remote access is disabled on this instance.'));
          })
          .catch((err) => {
            checking = false;
            done(rejectUrl, err);
          });
      };
      const off = api.sections.subscribe((push) => {
        if (push.kind === 'status' && push.status === 'closed') {
          done(rejectUrl, new Error(push.link?.closed?.message || 'Core connection closed while waiting for relay.'));
          return;
        }
        if (
          (push.kind === 'sections' && push.changes.some((c) => c.section === 'remote' && c.key === null)) ||
          (push.kind === 'replace' && push.stage === 'commit')
        ) {
          check();
        }
      });
      check();
    });
  });
  if (!/^http:\/\/127\.0\.0\.1:\d+\//.test(url || '')) {
    throw new Error(`Instance is not on a loopback relay (relayBrowserUrl=${url}); start it with --phone-relay.`);
  }

  browser = await puppeteer.connect({
    browserWSEndpoint: await phoneBrowserEndpoint(lease, [chrome]),
    defaultViewport: null,
  });
  const page = (await browser.pages())[0] ?? (await browser.newPage());
  await page.emulate({
    userAgent:
      'Mozilla/5.0 (Linux; Android 14; Pixel 7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Mobile Safari/537.36',
    viewport: viewport(widths[0]),
  });
  const problems = [];
  page.on('pageerror', (error) => problems.push(`pageerror: ${error.message}`));
  page.on('console', (message) => message.type() === 'error' && problems.push(`console: ${message.text()}`));
  // An earlier run left its last step on the page, and the same address would not load again.
  await page.goto('about:blank');
  await page.goto(url, { waitUntil: 'domcontentloaded' });

  const phoneUi = () =>
    document.documentElement.hasAttribute('data-mixdog-mobile-tabs') &&
    Boolean(document.querySelector('.workspace-tab-home'));
  // The desktop must approve a browser it has not seen; do it over the instance's own IPC. The profile keeps the
  // approval, so only the instance's first run waits here.
  const deadline = Date.now() + 90_000;
  let ready = false;
  while (!ready && Date.now() < deadline) {
    const claims = (await home.evaluate(() => window.mixdogDesktop.listRemoteClientClaims())) || [];
    for (const claim of claims)
      await home.evaluate((id) => window.mixdogDesktop.resolveRemoteClientClaim(id, true), claim.claimId);
    // The page reloads once when the approval lands; a destroyed context just means "poll again".
    ready = await page.evaluate(phoneUi).catch(() => false);
    if (!ready) await sleep(500);
  }
  if (!ready) throw new Error(`Phone UI never became ready.\n${problems.join('\n')}`);

  // The first pairing can reload the page once more: a destroyed context means "wait for the UI, then run it again".
  const onPage = async (run) => {
    try {
      return await run();
    } catch (error) {
      if (!/context was destroyed/.test(error.message)) throw error;
      await page.waitForFunction(phoneUi, { timeout: 90_000 });
      return run();
    }
  };
  // What a capture waits for: fonts, the animations that end, a DOM that stopped changing for 100 ms, two frames. A page
  // that never stops is captured after 3 s and named in `problems`.
  const settled = (step) =>
    onPage(async () => {
      const quiet = await page.evaluate(async () => {
        const started = performance.now();
        const within = (wait) =>
          Promise.race([
            wait.then(() => true),
            new Promise((done) => setTimeout(done, Math.max(0, 3000 - (performance.now() - started)), false)),
          ]);
        await document.fonts.ready;
        const ending = document
          .getAnimations()
          .filter((animation) => Number.isFinite(animation.effect?.getComputedTiming().endTime));
        const ended = await within(Promise.allSettled(ending.map((animation) => animation.finished)));
        const still = await within(
          new Promise((done) => {
            let timer;
            const observer = new MutationObserver(arm);
            function arm() {
              clearTimeout(timer);
              timer = setTimeout(() => {
                observer.disconnect();
                done();
              }, 100);
            }
            observer.observe(document.documentElement, {
              subtree: true,
              childList: true,
              attributes: true,
              characterData: true,
            });
            arm();
          })
        );
        const frame = () => new Promise((done) => requestAnimationFrame(done));
        await frame();
        await frame();
        return ended && still;
      });
      if (!quiet) problems.push(`${step}: the page was still changing after 3 s`);
    });

  const files = [];
  const results = {};
  const shoot = async (name) => {
    for (const width of widths) {
      const step = widths.length > 1 ? `${name}-${width}` : name;
      // Same mobile and touch emulation, another size: the page lays out again without loading again.
      await page.setViewport(viewport(width));
      await settled(step);
      const file = join(out, `phone-${step}.png`);
      await page.screenshot({ path: file });
      files.push(file);
    }
  };
  await shoot('home');
  for (const script of values.eval) {
    const name = basename(script).replace(/\.[^.]+$/, '');
    const body = `(async () => { ${await readFile(script, 'utf8')} \n})()`;
    results[name] = await onPage(() => page.evaluate(body));
    await shoot(name);
  }
  console.log(JSON.stringify({ widths, height: Number(values.height), files, results, problems }));
} finally {
  await browser?.disconnect().catch(() => {});
  await desktop.disconnect().catch(() => {});
}
