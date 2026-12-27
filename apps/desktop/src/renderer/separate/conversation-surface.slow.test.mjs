// A conversation goes from the main window's page to a page of its own and back, each with its own renderer, lane store and
// connection to a core that says the same to both: what the reader sees moves nowhere and is said once.
import assert from 'node:assert/strict';
import test from 'node:test';
import { rig } from '../test-support/session-switch-transcript.mjs';

const HARNESS = { harness: 'separate-conversation-harness.jsx' };

/** What the core did before the page asked it. */
const history = (p, streamed) =>
  p.run((said) => {
    const { core } = window.rig;
    core.seed('A', 60, { tools: 1 });
    if (!said) return;
    core.prompt('A');
    core.stream('A', said);
  }, streamed);
const settled = (p) =>
  p.run(async () => {
    const frame = () => new Promise((resolve) => requestAnimationFrame(() => setTimeout(resolve)));
    let before = '';
    for (;;) {
      await frame();
      const view = window.rig.separateView();
      const now = JSON.stringify(view);
      if (view.shown && now === before) return view;
      before = now;
    }
  });
const main = async (p) => (await p.act(() => {}))[0];
const reply = (p) =>
  p.run(() => [...document.querySelectorAll('.transcript-virtual-row')].map((row) => row.textContent).join('\n'));

test('the reader stands on the same row at the same pixel in the new window, and again when it comes back', async (t) => {
  const [from, own] = [await rig(t, HARNESS), await rig(t, HARNESS)];
  await history(from);
  await history(own);
  await from.act(() => window.rig.ws.open(window.rig.ws.session('A')));
  await from.run(() => window.rig.wheel('pane-1', -2600));
  const left = await main(from);
  const out = await from.run(() => window.rig.leave('A'));
  await from.act(() => window.rig.ws.close(window.rig.ws.session('A')));

  await own.run((handover) => window.rig.separate('A', handover), out);
  const there = await settled(own);
  assert.equal(there.first.key, left.first.key);
  assert.equal(there.first.offset, left.first.offset);

  const back = await own.run(() => window.rig.leave('A'));
  await own.run(() => window.rig.endSeparate());
  await from.act((handover) => {
    window.rig.back('A', handover);
    window.rig.ws.open(window.rig.ws.session('A'));
  }, back);
  const again = await main(from);
  assert.deepEqual(again.first, left.first);
});

test('a conversation whose tab another took shows on its return what was written in its window', async (t) => {
  const from = await rig(t, HARNESS);
  await history(from);
  await from.act(() => {
    window.rig.core.seed('B', 12);
    window.rig.ws.replace(window.rig.ws.session('A'));
  });
  const field = '.pane-cell textarea';
  await from.page.type(field, 'begun here');
  const out = JSON.parse(await from.run(() => window.rig.leave('A')));
  assert.equal(out.message.text, 'begun here');
  await from.act(() => {
    window.rig.out('A', true);
    window.rig.ws.replace(window.rig.ws.session('B'));
  });
  await from.act(
    (handover) => {
      window.rig.back('A', handover);
      window.rig.out('A', false);
      window.rig.ws.replace(window.rig.ws.session('A'));
    },
    JSON.stringify({ ...out, message: { ...out.message, text: 'begun here, written on there' } })
  );
  await main(from);
  assert.deepEqual(await from.run((at) => [...document.querySelectorAll(at)].map(({ value }) => value), field), [
    '',
    'begun here, written on there',
  ]);
});

test('a reply under way goes on in the new window whole: no text missing, none twice', async (t) => {
  const [from, own] = [await rig(t, HARNESS), await rig(t, HARNESS)];
  const [first, second, third] = ['The first half, ', 'said while it moved, ', 'and the end.'];
  await history(from, first);
  await from.act(() => window.rig.ws.open(window.rig.ws.session('A')));
  const out = await from.run(() => window.rig.leave('A'));
  // The core speaks on while no window shows the conversation.
  await history(own, first + second);
  await own.run((handover) => window.rig.separate('A', handover), out);
  const there = await settled(own);
  assert.equal(there.following, true);
  assert.equal(there.liveBand, true);
  await own.run((text) => {
    window.rig.core.stream('A', text);
    window.rig.core.reply('A');
    window.rig.core.end('A');
  }, third);
  // The words are written out over several frames.
  await own.page.waitForFunction(
    (end) => document.querySelector('.thread').textContent.includes(end) && !window.rig.separateView().liveBand,
    {},
    third
  );
  const rested = await settled(own);
  assert.equal(new Set(rested.mounted.map((row) => row.split(':').slice(1).join(':'))).size, rested.mounted.length);
  assert.ok(Math.abs(rested.gap) <= 1);
  const whole = first + second + third;
  assert.equal((await reply(own)).split(whole).length, 2);
});

test('its window has the title, the composer and the session panel, asks the main window for the rest and ends with the session', async (t) => {
  const own = await rig(t, HARNESS);
  await history(own);
  await own.run(() => window.rig.separate('A', '{}'));
  const view = await settled(own);
  assert.equal(view.composerUsable, true);
  assert.ok(view.rail, 'the session panel');
  const seen = await own.run(() => ({
    title: document.querySelector('.workspace-tabs-shell')?.textContent,
    lists: document.querySelectorAll('.sidebar').length,
  }));
  assert.match(seen.title, /Task A/);
  assert.equal(seen.lists, 0);
  await own.run(() => window.dispatchEvent(new CustomEvent('mixdog:open-session-search')));
  await own.page.keyboard.down('Control');
  for (const key of ['n', ',', 'b']) await own.page.keyboard.press(key);
  await own.page.keyboard.up('Control');
  assert.deepEqual(await own.run(() => window.rig.told().map(({ name, detail }) => detail.type ?? name)), [
    'mixdog:open-session-search',
    'new-task',
    'open-settings',
  ]);
  assert.ok(!(await settled(own)).rail?.width, 'the session panel is put away');
});

const FIELD = '.pane-cell textarea';
const field = (p) => p.run((at) => document.querySelector(at).value, FIELD);
const strip = (p) => p.run(() => document.querySelector('.workspace-tabs-shell').textContent);
const became = (p) => p.run(() => window.rig.became());
/** The window has gone on with `owner`, which stands there. */
async function goneOn(p, owner) {
  await p.page.waitForFunction((id) => window.rig.became().at(-1)?.part.sessionId === id, {}, owner);
  await p.page.waitForSelector(FIELD);
  if (!owner.startsWith('draft:')) await settled(p);
  return (await became(p)).at(-1);
}
/** Conversation A in its window, with a message begun there. */
async function begun(t, text) {
  const own = await rig(t, HARNESS);
  await history(own);
  await own.run(() => window.rig.separate('A', '{}'));
  await settled(own);
  if (text) await own.page.type(FIELD, text);
  return own;
}

test('a fork goes on in the window with the prompt it was cut before, and what was begun stays with the former conversation', async (t) => {
  const own = await begun(t, 'half a thought');
  await own.run(() => window.rig.forked('F', 'ask it another way'));
  const { part, left } = await goneOn(own, 'F');
  assert.deepEqual(part, { kind: 'conversation', sessionId: 'F' });
  assert.equal(left.message.text, 'half a thought');
  assert.equal((await settled(own)).session, 'F');
  assert.match(await strip(own), /Task F/);
  assert.equal(await field(own), 'ask it another way');
  assert.equal(
    JSON.parse(await own.run(() => window.rig.leave())).message.text,
    'ask it another way',
    'its X keeps it'
  );
  assert.deepEqual(await own.run(() => window.rig.told()), []);
  await own.run(() => window.rig.deleted('A'));
  await settled(own);
  assert.equal(await own.run(() => window.rig.closed()), 0, 'the former one is no more its own');
  await own.run(() => window.rig.deleted('F'));
  await own.page.waitForFunction(() => window.rig.closed() === 1);
});

test('its X keeps what was written for the new task after /clear', async (t) => {
  const own = await begun(t, '/clear');
  await own.page.keyboard.press('Enter');
  await own.page.waitForFunction(() => window.rig.became().length === 1);
  await own.page.waitForSelector(FIELD);
  await own.page.type(FIELD, 'begin again');
  assert.equal(JSON.parse(await own.run(() => window.rig.leave())).message.text, 'begin again');
});
