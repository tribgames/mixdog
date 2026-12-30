import assert from 'node:assert/strict';
import test from 'node:test';
import { openPhone, wait } from './test-support/phone-sheet-browser.mjs';

const HARNESS = `
  import { createRoot } from 'react-dom/client';
  import { OpenSelect } from './OpenSelect';
  import { RowOverflowMenu } from './RowOverflowMenu';
  import { SourceControlDock } from './SourceControlDock';
  import { SearchField } from './ui/fields';
  const file = { path: 'a.ts', index: ' ', worktree: 'M', untracked: false, conflicted: false, stagedAdditions: 0,
    stagedDeletions: 0, unstagedAdditions: 1, unstagedDeletions: 0, additions: 1, deletions: 0 };
  const status = { repository: true, branch: 'main', detached: false, unborn: false, upstream: false, upstreamName: '',
    remote: false, ahead: 0, behind: 0, operation: '', files: [file] };
  window.mixdogDesktop = { rendererDiagnostic() {}, gitStatus: async () => status, gitBranches: async () => [] };
  createRoot(document.getElementById('viewer')).render(
    <div id="page" style={{ position: 'fixed', inset: 0, overflow: 'auto', background: '#fff' }}>
      <div style={{ height: 300 }} />
      <OpenSelect ariaLabel="Pick" options={['One', 'Two'].map((label) => ({ value: label, label }))} />
      <RowOverflowMenu label="Row" items={[{ id: 'a', label: 'A' }]} />
      <SearchField value="" label="Find" onChange={() => {}} />
      <div style={{ height: 260 }}>
        <SourceControlDock projectPath="/p" status={status} statusReady statusError="" active readinessKey="k"
          onReadyChange={() => {}} onRefreshStatus={() => {}} />
      </div>
      <div style={{ height: 3000 }} />
    </div>
  );
`;

const TRIGGERS = {
  select: '[aria-label="Pick"]',
  'row menu': '.row-overflow-trigger',
  'branch picker': '.dock-scm-branch-button',
  'View & Sort': '[aria-label="View & Sort"]',
};
const PLATE = '.mx-field > svg';

async function openTriggers(t, { phone }) {
  const { page, touch, tap, messages } = await openPhone(t, HARNESS, 'press-trigger');
  await page.waitForSelector(TRIGGERS['View & Sort']).catch((error) => {
    throw new Error(`${error.message}: ${messages.join('; ')}`);
  });
  await page.evaluate((on) => document.documentElement.toggleAttribute('data-mixdog-mobile-tabs', on), phone);
  const middle = (selector) =>
    page.evaluate((target) => {
      document.getElementById('page').scrollTop = 0;
      const box = document.querySelector(target).getBoundingClientRect();
      return [box.x + box.width / 2, box.y + box.height / 2];
    }, selector);
  return {
    page,
    middle,
    tap: async (selector) => tap(...(await middle(selector))),
    /** A swipe up that starts on `selector`, no faster than the page draws it, and comes to rest before the finger lifts;
     *  how far the page went. */
    async scrollFrom(selector) {
      const [x, y] = await middle(selector);
      await touch('touchStart', [[x, y]]);
      for (const by of [10, 30, 60, 90, 120, 120, 120, 120, 120, 120]) {
        await touch('touchMove', [[x, y - by]]);
        await page.evaluate(() => new Promise(requestAnimationFrame));
      }
      await touch('touchEnd', []);
      await page.evaluate(() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))));
      return page.evaluate(() => document.getElementById('page').scrollTop);
    },
    expanded: () =>
      page.evaluate(
        (triggers) =>
          Object.keys(triggers).filter(
            (name) => document.querySelector(triggers[name]).getAttribute('aria-expanded') === 'true'
          ),
        TRIGGERS
      ),
    focused: () => page.evaluate(() => document.activeElement.tagName),
    /** Past the time in which two taps are one double tap. */
    settle: () => wait(350),
  };
}

test('phone: a scroll that starts on a trigger only scrolls; a tap opens its sheet, once', async (t) => {
  const { page, tap, scrollFrom, expanded, focused, settle } = await openTriggers(t, { phone: true });
  for (const [name, selector] of Object.entries(TRIGGERS)) {
    assert.ok((await scrollFrom(selector)) > 50, `${name}: the page scrolls`);
    assert.deepEqual(await expanded(), [], `${name}: nothing opened`);
    await settle();
    await tap(selector);
    await settle();
    assert.deepEqual(await expanded(), [name], `${name}: one tap opens it and it stays open`);
    // The scrim, the page around a popup that is no sheet: above everything the page shows.
    await page.touchscreen.tap(195, 40);
    await settle();
    assert.deepEqual(await expanded(), [], `${name}: a tap outside closes it`);
  }
  assert.ok((await scrollFrom(PLATE)) > 50);
  assert.notEqual(await focused(), 'INPUT', 'a scroll over a field raises no keyboard');
  await settle();
  await tap(PLATE);
  assert.equal(await focused(), 'INPUT');
});

test('a wide page: a tap on an open trigger closes it, and a mouse opens on the press', async (t) => {
  const { page, middle, tap, expanded, settle } = await openTriggers(t, { phone: false });
  for (const [name, selector] of Object.entries(TRIGGERS)) {
    await tap(selector);
    await settle();
    assert.deepEqual(await expanded(), [name], `${name}: a tap opens it`);
    await tap(selector);
    await settle();
    assert.deepEqual(await expanded(), [], `${name}: a tap on its trigger closes it`);

    await page.mouse.move(...(await middle(selector)));
    await page.mouse.down();
    assert.deepEqual(await expanded(), [name], `${name}: open while the button is still down`);
    await page.mouse.up();
    assert.deepEqual(await expanded(), [name], `${name}: the release changes nothing`);
    await page.mouse.down();
    await page.mouse.up();
    assert.deepEqual(await expanded(), [], `${name}: the next press closes it`);
  }
});
