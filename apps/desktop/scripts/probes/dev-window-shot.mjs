// Usage (from apps/desktop):
//   node scripts/probes/dev-window-shot.mjs <cdpPort> <out.png> [--eval=<file.js> ...] [--url=<page-url>]
//   node scripts/probes/dev-window-shot.mjs <out.png> [...]   (reuses or starts an isolated instance)
// Writes <out.png>, then for each --eval file (an async function body; its `return` value is printed under "results")
// <out>-<file name>.png.
import { mkdir, writeFile } from 'node:fs/promises';
import { dirname, resolve } from 'node:path';
import { parseArgs } from 'node:util';

import { CdpClient } from '../cdp-client.mjs';
import { ensureInstance, isolatedRoot } from '../dev-isolated.mjs';
import { selectDomTarget } from '../dom-eval-target.mjs';
import { pageSettled, readStep } from './page-settled.mjs';

// Page.captureScreenshot never answers on detached helper pages, which never composite a frame.
const CAPTURE_TIMEOUT_MS = 10_000;
// A step may wait for a whole reply: the longest a timer can be set for.
const STEP_TIMEOUT_MS = 2 ** 31 - 1;
const { values, positionals } = parseArgs({
  allowPositionals: true,
  options: { eval: { type: 'string', multiple: true, default: [] }, url: { type: 'string' } },
});
if (positionals.length < 1 || positionals.length > 2)
  throw new Error('usage: dev-window-shot.mjs [<cdpPort>] <out.png> [--eval=<file.js> ...] [--url=<page-url>]');
const out = resolve(positionals.at(-1));
const port = positionals.length === 2 ? positionals[0] : (await ensureInstance({ root: isolatedRoot() })).cdpPort;
const steps = await Promise.all(values.eval.map(readStep));

const targets = await fetch(`http://127.0.0.1:${port}/json/list`).then((response) => response.json());
const target = selectDomTarget(targets, values.url);
const page = new CdpClient(target.webSocketDebuggerUrl);
await page.connect();

const files = [];
const results = {};
const problems = [];
const shoot = async (file) => {
  if (!(await page.evaluate(`(${pageSettled})()`))) problems.push(`${file}: the page was still changing after 3 s`);
  const { data } = await page.request('Page.captureScreenshot', { format: 'png' }, CAPTURE_TIMEOUT_MS);
  await writeFile(file, Buffer.from(data, 'base64'));
  files.push(file);
};
await mkdir(dirname(out), { recursive: true });
await shoot(out);
for (const { name, body } of steps) {
  results[name] = await page.evaluate(body, STEP_TIMEOUT_MS);
  await shoot(`${out.replace(/\.png$/i, '')}-${name}.png`);
}
page.close();
console.log(JSON.stringify({ url: target.url, files, results, problems }));
process.exit(0);
