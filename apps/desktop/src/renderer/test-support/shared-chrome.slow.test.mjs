import assert from 'node:assert/strict';
import test from 'node:test';
import { freshPage } from './shared-chrome.mjs';

// A hang here is the defect: the case fails on its own bound instead of the lane's 600 s one.
const BOUND = { timeout: 30_000 };

test('a Chrome killed mid-case rejects the pending calls of that case', BOUND, async (t) => {
  const page = await freshPage(t);
  const evaluating = page.evaluate(() => new Promise(() => {}));
  const waiting = page.waitForFunction(() => false);
  page.browser().process().kill('SIGKILL');
  await assert.rejects(evaluating, /Target closed/);
  await assert.rejects(waiting, /detached/);
});

test('the next case gets a new Chrome', BOUND, async (t) => {
  const page = await freshPage(t);
  assert.equal(await page.evaluate(() => 1 + 1), 2);
});
