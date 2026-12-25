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
