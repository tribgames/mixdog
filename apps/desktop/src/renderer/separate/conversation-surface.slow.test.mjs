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

test('its picture goes in the frame that has the title and the messages, and the window is named after it', async (t) => {
  const own = await rig(t, HARNESS);
  await history(own);
  await own.run(() => {
    const list = window.mixdogDesktop.listSessions;
    window.mixdogDesktop.listSessions = async () => {
      await new Promise((resolve) => setTimeout(resolve, 150));
      return list();
    };
    const cover = document.createElement('div');
    cover.id = 'separate-cover';
    document.body.append(cover);
    new MutationObserver(() => {
      if (cover.isConnected) return;
      window.uncovered ??= {
        strip: document.querySelector('.workspace-tabs-shell')?.textContent,
        view: window.rig.separateView(),
      };
    }).observe(document.body, { childList: true });
    return window.rig.separate('A', '{}');
  });
  await own.page.waitForFunction(() => window.uncovered);
  const { strip, view } = await own.run(() => window.uncovered);
  assert.match(strip, /Task A/);
  assert.ok(view.shown.length, 'its messages stand');
  assert.equal(await own.run(() => document.title), 'Task A');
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

test('a conversation carried over to a new session goes on in the window', async (t) => {
  const own = await begun(t);
  await own.page.type(FIELD, '/fork');
  await own.page.keyboard.press('Enter');
  await goneOn(own, 'heir');
  assert.equal((await settled(own)).session, 'heir');
  assert.match(await strip(own), /Task heir/);
  assert.deepEqual(await own.run(() => window.rig.told()), []);
});

test('/clear goes on in the window with a new task, whose first message makes its session there', async (t) => {
  const own = await begun(t);
  await own.page.type(FIELD, '/clear');
  await own.page.keyboard.press('Enter');
  await own.page.waitForFunction(() => window.rig.became().length === 1);
  const [{ part, left }] = await became(own);
  assert.match(part.sessionId, /^draft:/);
  assert.equal(left.message?.text ?? '', '', 'the command stays with nobody');
  assert.doesNotMatch(await strip(own), /Task A/);
  assert.deepEqual(
    await own.run(() => window.rig.told().map(({ name, raise }) => [name, raise === true])),
    [['stage-draft', false]],
    'the main window keeps its choices and stays behind'
  );

  await own.page.waitForSelector(FIELD);
  await own.page.type(FIELD, 'begin again');
  await own.page.keyboard.press('Enter');
  assert.equal((await goneOn(own, 'begun')).left, null, 'the draft has become the session');
  assert.deepEqual(await own.run(() => window.rig.started()), ['begin again']);
  assert.equal((await settled(own)).session, 'begun');
  assert.equal(await field(own), '');
  await own.page.type(FIELD, 'and then');
  assert.equal(JSON.parse(await own.run(() => window.rig.leave())).message.text, 'and then');
});

test('its X keeps what was written for the new task after /clear', async (t) => {
  const own = await begun(t, '/clear');
  await own.page.keyboard.press('Enter');
  await own.page.waitForFunction(() => window.rig.became().length === 1);
  await own.page.waitForSelector(FIELD);
  await own.page.type(FIELD, 'begin again');
  assert.equal(JSON.parse(await own.run(() => window.rig.leave())).message.text, 'begin again');
});

test('a card the reader opened stands open in the new window', async (t) => {
  const [from, own] = [await rig(t, HARNESS), await rig(t, HARNESS)];
  await history(from);
  await history(own);
  await from.act(() => window.rig.ws.open(window.rig.ws.session('A')));
  const card = (p) =>
    p.run(() => {
      const row = [...document.querySelectorAll('.transcript-virtual-row')].find(
        ({ dataset }) => dataset.timelineKey === 'A:A-t60.0:tool-activity'
      );
      return row.querySelector('[aria-expanded]')?.getAttribute('aria-expanded');
    });
  assert.equal(await card(from), 'false');
  await from.act(() =>
    [...document.querySelectorAll('.transcript-virtual-row')]
      .find(({ dataset }) => dataset.timelineKey === 'A:A-t60.0:tool-activity')
      .querySelector('[aria-expanded]')
      .click()
  );
  assert.equal(await card(from), 'true');
  const out = await from.run(() => window.rig.leave('A'));
  await own.run((handover) => window.rig.separate('A', handover), out);
  await settled(own);
  assert.equal(await card(own), 'true');
});

test('the window ends when its session is archived or deleted, and not for another one', async (t) => {
  for (const end of [() => window.rig.listed('A', { archived: true }), () => window.rig.deleted('A')]) {
    const own = await rig(t, HARNESS);
    await history(own);
    await own.run(() => window.rig.separate('A', '{}'));
    await settled(own);
    await own.run(() => {
      window.rig.listed('A', { updatedAt: 2 });
      window.rig.deleted('B');
    });
    await settled(own);
    assert.equal(await own.run(() => window.rig.closed()), 0);
    await own.run(end);
    await own.page.waitForFunction(() => window.rig.closed() === 1);
  }
});

test('the window hears of settings changed elsewhere, and what its agent asks of them reaches the main window', async (t) => {
  const own = await rig(t, HARNESS);
  await own.run(() => window.rig.core.seed('A', 4));
  await own.run(() => window.rig.separate('A', '{}'));
  const heard = await own.run(async () => {
    const { rig } = window;
    const seen = [];
    window.addEventListener('mixdog:setup-changed', ({ detail }) => seen.push(detail.action));
    rig.settingsChanged();
    rig.lane('A', { setupChanged: { action: 'install_local_model', seq: 1, at: Date.now() } });
    rig.lane('A', { setupChanged: { action: 'install_local_model', seq: 1, at: Date.now() } });
    return seen;
  });
  assert.deepEqual(heard, ['settings_changed', 'install_local_model']);
  const [told, ...more] = await own.run(() => window.rig.told());
  assert.deepEqual([told.name, told.detail.sessionId, told.detail.lane.setupChanged.action], [
    'setup-lane',
    'A',
    'install_local_model',
  ]);
  assert.deepEqual(more, [], 'once');
});

test("the representative bot's window has its name, and follows one given to it elsewhere", async (t) => {
  const own = await rig(t, HARNESS);
  await own.run(() => {
    const invoke = window.mixdogDesktop.invokeCapability;
    window.lead = { created: true, name: 'First', avatar: null };
    window.mixdogDesktop.invokeCapability = async (request) =>
      request.capability === 'getLeadStatus' ? { value: window.lead } : invoke(request);
    window.rig.core.seed('sess_home_lead', 4);
    return window.rig.separate('sess_home_lead', '{}');
  });
  await own.page.waitForFunction(() => document.title === 'First');
  await own.run(() => {
    window.lead = { ...window.lead, name: 'Second' };
    window.rig.settingsChanged();
  });
  await own.page.waitForFunction(() => document.title === 'Second');
});

test('"Fork session" of the sidebar opens in the window the conversation stands in', async (t) => {
  const own = await rig(t, HARNESS);
  await own.run(() => window.rig.core.seed('A', 4));
  await own.run(() => window.rig.separate('A', '{}'));
  await own.run(() => window.rig.given({ surface: 'inherit' }));
  await own.page.waitForSelector('#command-surface-title');
});
