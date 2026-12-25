// The panels of a conversation in a window of its own: what stood beside it goes along and comes back, what is opened there
// opens there, and nothing of a dock is there before.
import assert from 'node:assert/strict';
import test from 'node:test';
import { rig } from '../test-support/session-switch-transcript.mjs';

const HARNESS = { harness: 'separate-conversation-harness.jsx' };
const PROJECT = 'C:/fixture';

async function opened(t, handover = {}) {
  const own = await rig(t, HARNESS);
  await own.run(() => window.rig.core.seed('A', 20));
  await own.run((given) => window.rig.separate('A', given), JSON.stringify(handover));
  await own.page.waitForSelector('.pane-cell textarea');
  return own;
}
const dock = (p) =>
  p.run(() => {
    const node = document.querySelector('.pane-side-dock');
    return node && { open: node.dataset.open === 'true', text: node.textContent };
  });
const isOpen = (p, open) =>
  p.page.waitForFunction((at) => (document.querySelector('.pane-side-dock')?.dataset.open === 'true') === at, {}, open);
const settle = (p) =>
  p.run(() => new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(() => setTimeout(resolve)))));
const panelsOf = async (p) => JSON.parse(await p.run(() => window.rig.leave('A'))).panels;
const toggle = (p, view) => p.page.click(`.pane-dock-toggle[data-view="${view}"]`);
const heldFile = (rel) => ({
  open: 'file',
  dock: {
    open: true,
    surface: 'file',
    diff: null,
    files: [{ project: PROJECT, rel, nonce: 1 }],
    activeFile: null,
  },
  held: [],
});

test('without an open panel no dock is there, and a panel nobody opened goes back as it came', async (t) => {
  const waits = { part: { kind: 'visualize', sessionId: 'A' }, handover: { hold: { updated: ['v1'] } } };
  const own = await opened(t, { panels: { open: null, dock: null, held: [waits] } });
  assert.equal(await dock(own), null);
  assert.deepEqual(
    await own.run(() => [...document.querySelectorAll('.pane-dock-toggle')].map((b) => b.dataset.view)),
    ['visualize', 'terminal', 'session-panel']
  );
  assert.deepEqual(await panelsOf(own), { open: null, dock: null, held: [waits] });
});

test('what the window is asked later leaves the files that wait beside its conversation', async (t) => {
  const { dock: waiting } = heldFile('src/a.ts');
  const given = { open: null, dock: { ...waiting, open: false }, held: [] };
  const own = await opened(t, { panels: given });
  await own.run(() => window.rig.given({ surface: 'inherit' }));
  await own.page.waitForSelector('#command-surface-title');
  assert.deepEqual(await panelsOf(own), given);
});

test('a panel opened from its strip stands in the window, asks for its room and folds again', async (t) => {
  const own = await opened(t);
  await toggle(own, 'visualize');
  await isOpen(own, true);
  assert.equal((await panelsOf(own)).open, 'visualize');
  const [grown] = await own.run(() => window.rig.needs().filter(Boolean));
  assert.ok(grown >= 360 + 280, 'the conversation at its floor and the dock beside it');
  assert.deepEqual(await own.run(() => window.rig.told().map(({ name }) => name)), [], 'nothing of the main window');
  await toggle(own, 'visualize');
  await isOpen(own, false);
  assert.equal(await own.run(() => window.rig.needs().at(-1)), null);
  assert.equal((await panelsOf(own)).open, null);
});

test("the session's diff opens beside the conversation in its window", async (t) => {
  const own = await rig(t, HARNESS);
  await own.run(() => {
    window.rig.core.seed('A', 1, { writes: { 1: 'src/a.ts' } });
    window.rig.core.changes('A-u1', ['src/a.ts']);
  });
  await own.run(() => window.rig.separate('A', '{}'));
  await own.page.waitForSelector('.turn-changes-view');
  await own.page.click('.turn-changes-view');
  await isOpen(own, true);
  assert.equal((await panelsOf(own)).open, 'session-diff');
  assert.deepEqual(await own.run(() => window.rig.told()), []);
});

const PAGE = '.browser-isolated-surface';
/** The window of A on a PC with the browser. */
async function withBrowser(t) {
  const own = await rig(t, HARNESS);
  await own.run(() => {
    window.rig.core.seed('A', 20);
    window.rig.browser('A');
  });
  await own.run(() => window.rig.separate('A', '{}'));
  await own.page.waitForSelector('.pane-cell textarea');
  return own;
}
/** The page stands over the dock and was last asked for the size it has there. */
const pageFits = (p) =>
  p.page.waitForFunction(
    (at) => {
      const box = document.querySelector(at)?.getBoundingClientRect();
      const dock = document.querySelector('.pane-side-dock').getBoundingClientRect();
      if (!(box?.width > 100) || box.left < dock.left - 1 || box.right > dock.right + 1) return false;
      const size = window.rig.browserAsked().findLast(({ type }) => type === 'resize');
      return Math.abs(size?.width - box.width) <= 1 && Math.abs(size?.height - box.height) <= 1;
    },
    {},
    PAGE
  );

test("the agent's page opens in the window at the size and zoom it has there; a hand-over opens it where it was closed", async (t) => {
  const own = await withBrowser(t);
  const reveal = (more) =>
    own.run((given) => window.rig.askBrowser({ sessionId: 'A', reveal: true, tabId: 't', ...given }), more ?? {});
  await reveal();
  await isOpen(own, true);
  await pageFits(own);
  assert.equal((await panelsOf(own)).open, 'browser');
  const asked = () => own.run(() => window.rig.browserAsked());
  const before = await asked();
  assert.ok(before.some(({ type, factor }) => type === 'zoom' && factor > 0));
  assert.ok(before.every(({ sessionId }) => sessionId === 'A'));

  await own.page.setViewport({ width: 1500, height: 640 });
  await pageFits(own);
  assert.notDeepEqual(
    (await asked()).findLast(({ type }) => type === 'resize'),
    before.findLast(({ type }) => type === 'resize')
  );

  await toggle(own, 'browser');
  await isOpen(own, false);
  await reveal();
  await settle(own);
  await isOpen(own, false);
  await reveal({ handoff: true });
  await isOpen(own, true);
  await own.page.waitForSelector(PAGE);
  assert.deepEqual(await own.run(() => window.rig.told()), [], 'nothing of the main window');
});

test('a browser window let go over that of its conversation stands in it, whole or one tab of it', async (t) => {
  for (const tabIds of [undefined, ['t']]) {
    const own = await withBrowser(t);
    const part = { kind: 'browser', sessionId: 'A', ...(tabIds ? { tabIds } : {}) };
    await own.run((given) => window.rig.panel(given, {}), part);
    await isOpen(own, true);
    await pageFits(own);
    const { open, held } = await panelsOf(own);
    assert.deepEqual([open, held.map((panel) => panel.part.kind)], ['browser', ['browser']]);
  }
});

test('the window goes on with another conversation without the panels of the former, which wait with that', async (t) => {
  const own = await opened(t, { panels: heldFile('src/a.ts') });
  await own.run(() => window.rig.forked('F', ''));
  await own.page.waitForFunction(() => window.rig.became().length === 1);
  const [{ left }] = await own.run(() => window.rig.became());
  assert.deepEqual([left.panels.open, left.panels.dock.files.map(({ rel }) => rel)], ['file', ['src/a.ts']]);
  await own.page.waitForFunction(() => /Task F/.test(document.querySelector('.workspace-tabs-shell').textContent));
  assert.ok(!(await dock(own))?.open);
  assert.deepEqual(await panelsOf(own), { open: null, dock: null, held: [] });
  await toggle(own, 'visualize');
  await isOpen(own, true);
  assert.equal((await panelsOf(own)).open, 'visualize');
});

test('the files beside a conversation are open in the first frame of its window and go back with it', async (t) => {
  const given = heldFile('src/a.ts');
  const own = await opened(t, { panels: given });
  assert.match((await dock(own)).text, /a\.ts/);
  const { open, dock: back } = await panelsOf(own);
  assert.equal(open, 'file');
  assert.deepEqual(
    back.files.map(({ rel }) => rel),
    ['src/a.ts']
  );
});

test('its window writes nothing over the arrangement of the main window', async (t) => {
  const own = await rig(t, HARNESS);
  const keys = ['mixdog.desktop.pane-side-dock.v1', 'mixdog.desktop.session-dock-surfaces.v1'];
  const stored = () => own.run((at) => at.map((key) => localStorage.getItem(key)), keys);
  await own.run((at) => {
    for (const key of at) localStorage.setItem(key, 'the main window’s');
  }, keys);
  await own.run(() => window.rig.core.seed('A', 20));
  await own.run((given) => window.rig.separate('A', given), JSON.stringify({ panels: heldFile('src/a.ts') }));
  await own.page.waitForSelector('.pane-cell textarea');
  await toggle(own, 'visualize');
  assert.deepEqual(
    await stored(),
    keys.map(() => 'the main window’s')
  );
});

test('a panel let go over the window stands in it, though the store still has it elsewhere', async (t) => {
  const own = await opened(t);
  await own.run(() => {
    localStorage.setItem('mixdog.desktop.panels-away.v1', JSON.stringify({ A: ['visualize'] }));
    window.dispatchEvent(new StorageEvent('storage', { key: 'mixdog.desktop.panels-away.v1' }));
  });
  await toggle(own, 'visualize');
  assert.deepEqual(await own.run(() => window.rig.told()), [
    { name: 'open-view', detail: { sessionId: 'A', view: 'visualize' }, raise: true },
  ]);
  assert.equal(await dock(own), null, 'it stands where it stands');
  await own.run(() => window.rig.panel({ kind: 'visualize', sessionId: 'A' }, {}));
  await isOpen(own, true);
  const { open, held } = await panelsOf(own);
  assert.equal(open, 'visualize');
  assert.deepEqual(
    held.map(({ part }) => part),
    [{ kind: 'visualize', sessionId: 'A' }]
  );
});

test('a terminal let go over the window stands under the sections of its side panel, where the user keeps it', async (t) => {
  const own = await rig(t, { ...HARNESS, terminal: true });
  const away = (kinds) =>
    own.run((given) => {
      localStorage.setItem('mixdog.desktop.panels-away.v1', JSON.stringify(given));
      window.dispatchEvent(new StorageEvent('storage', { key: 'mixdog.desktop.panels-away.v1' }));
    }, kinds);
  await own.run(() => {
    window.rig.core.seed('A', 4);
    const right = [['routines'], ['session-diff'], ['visualize'], ['browser'], ['terminal']];
    localStorage.setItem('mixdog.desktop.workbench-side-view-layout.pane-bound-right.v1', '1');
    localStorage.setItem(
      'mixdog.desktop.workbench-side-view-layout.v1',
      JSON.stringify({ left: [['sessions']], right, panel: ['terminal'] })
    );
  });
  await away({ A: ['terminal'] });
  await own.run(() => window.rig.separate('A', '{}'));
  await own.page.waitForSelector('[data-side-part="session"]');
  assert.equal(await own.run(() => document.querySelector('[data-side-part="terminal"]')), null);
  await own.run(() => window.rig.panel({ kind: 'terminal', sessionId: 'A' }, {}));
  await settle(own);
  await away({});
  await own.page.waitForSelector('[data-side-part="terminal"]');
});
test('with no panel open, a terminal an agent runs in leaves its line and opens nothing', async (t) => {
  const own = await rig(t, HARNESS);
  await own.run(() => window.rig.core.seed('A', 4));
  await own.run(() => window.rig.separate('A', '{}'));
  await own.page.waitForSelector('.pane-cell textarea');
  await own.run(() =>
    window.rig.pool([
      { sessionId: 'sub', parentSessionId: 'A', ownerSessionId: 'A', title: 'Survey', tag: 'w1', status: 'running' },
    ])
  );
  const run = (sessionId) =>
    own.run((id) => {
      const terminalId = `session-terminal:${id}:2`;
      window.rig.terminalRan({ sessionId: id, terminalId, tabs: [{ id: terminalId, tab: 2 }] });
    }, sessionId);
  await run('stranger');
  await run('sub');
  await own.page.waitForSelector('.transcript-terminal-peek');
  assert.match(await own.run(() => document.querySelector('.transcript-terminal-peek').textContent), /Survey/);
  assert.equal(await dock(own), null);
  const listed = await own.run(() => localStorage.getItem('mixdog.desktop-terminal-tabs.v1'));
  assert.doesNotMatch(listed, /stranger/, "another conversation's run is the main window's to note");
});
