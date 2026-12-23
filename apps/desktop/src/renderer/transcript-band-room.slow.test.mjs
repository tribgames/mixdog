// The working band, a chat's typing bubble or the coding transcript's line, goes with nothing in its place: a reply
// stopped, a room member who passes, a session idle with no end told. Its room closes in one eased move. A turn's end that
// comes with it takes that room whole, so no row moves: the end of a reply that used no tools is its time alone, right
// under the text, and what the time leaves of the room stays at the transcript's live end, in no reply's height, until the
// next row takes it. Read as painted, frame by frame, in Chrome over the real workspace.
import assert from 'node:assert/strict';
import test from 'node:test';
import { launchSwitchBrowser, openSwitchPage, paneFrames } from './test-support/session-switch-rig.mjs';

let browser;
/** At 110%, where neither the end line nor the room under it is a whole number of the screen's pixels. */
let zoomed;
test.before(async () => {
  browser = await launchSwitchBrowser({ virtualTime: true });
  zoomed = await launchSwitchBrowser({ virtualTime: true, dpr: 1.1 });
});
test.after(() => Promise.all([browser?.close(), zoomed?.close()]));

async function openPage(t, { phone = false, zoom = false } = {}) {
  const size = phone ? { phone, width: 390, height: 780 } : {};
  const p = await openSwitchPage(zoom ? zoomed : browser, { virtualTime: true, phoneApp: zoom, ...size });
  t.after(async () => {
    const { errors } = p;
    await p.close();
    assert.deepEqual(errors, []);
  });
  return p;
}

/** `session` at its followed end with its band shown, on the desktop or the `phone`, a job or an agent at work beside it
 *  (`waits`), its reply streaming (`replies`; `blank`: with no text yet). `down(act, at)` is how far below where it stood
 *  the last row but the band is in each of the frames from `act` on, `height` the band's own. */
async function working(
  t,
  session,
  { replies = false, blank = false, tools = false, woken = false, waits = '', phone = false, zoom = false } = {}
) {
  const p = await openPage(t, { phone, zoom });
  await p.act(
    (id, says, silent, works, wakes, beside) => {
      const { core, ws } = window.rig;
      const at = Date.now();
      const text = silent ? '\n' : 'Here is what I found in it. '.repeat(6);
      const answer = { type: 'agentMessage', id: 'r13', text, meta: { at, ext: { turnFinal: true } } };
      const end = {
        type: 'turnEnd',
        id: 'e13',
        status: says ? 'done' : 'interrupted',
        elapsedMs: 4000,
        ...(says ? { finalAssistantId: 'r13' } : {}),
        checkpointId: `${id}-u13`,
        meta: { at },
      };
      window.goes = {
        idle: () => core.runtime(id, { busy: false }),
        ends: () => core.record(id, 'e13', says ? [answer, end] : [end], ['turn/completed', { turnId: 'turn13' }]),
        worked: () => core.record(id, 'e13', [answer, { ...end, meta: { at, ext: { toolCount: 1 } } }]),
        passes: () => core.tell(id, ['thread/roomView/updated', { value: { busy: false, typing: null } }]),
      };
      if (id.startsWith('sess_room_')) {
        for (let n = 1; n <= 12; n += 1) {
          const room = { kind: 'speech', speaker: 'alpha', name: 'Alpha' };
          const said = {
            type: 'roomRow',
            id: `s${n}`,
            room,
            text: `Word ${n}.`,
            meta: { at: at - (13 - n) * 600_000 },
          };
          core.record(id, said.id, [said]);
        }
        ws.open(ws.session(id));
        const typing = {
          kind: 'notice',
          id: 'typing-1',
          text: '…',
          room: { kind: 'typing', speaker: 'alpha', name: 'Alpha' },
        };
        core.tell(id, ['thread/roomView/updated', { value: { busy: true, typing } }]);
      } else {
        core.seed(id, 12);
        ws.open(ws.session(id));
        core.prompt(id, { id: 'sent-13', text: 'Go on', at });
        if (wakes) {
          core.reply(id);
          core.end(id, { at });
          core.agentReply(id, 'report-1');
          core.runtime(id, { busy: true });
          window.goes.ends = () => {
            core.reply(id);
            core.end(id, { at: Date.now() });
          };
        }
        if (works) core.tool(id, `${id}-c13`);
        if (says) core.stream(id, text, undefined, 'r13');
        if (beside === 'job') core.shells(id, 1);
        if (beside === 'agent') core.agents(id, ['one']);
      }
    },
    session,
    replies,
    blank,
    tools,
    woken,
    waits
  );
  const rest = paneFrames(await p.frames(() => {}, { count: 60 })).at(-1);
  const height = await p.run(() => {
    const band = [...document.querySelectorAll('.transcript-virtual-row')].at(-1);
    return band.dataset.timelineKey.includes(':thinking:') ? band.getBoundingClientRect().height : 0;
  });
  assert.ok(height > 20, `the band is shown (${height}px)`);
  const key = Object.keys(rest.offsets).findLast((row) => !row.includes(':thinking:'));
  const down = async (act, at = {}) => {
    const frames = paneFrames(await p.frames(act, { count: 60, at }));
    for (const view of frames) assert.ok(view.following && Math.abs(view.gap) <= 1, `at the end (${view.gap}px off)`);
    return frames.map((view) => view.offsets[key] - rest.offsets[key]);
  };
  return { p, height, down };
}

/** `path`, from where the row stood, comes down by `by` px in one eased move. */
function assertEasedDown(path, by) {
  const steps = path.map((at, frame) => at - (path[frame - 1] ?? 0));
  const where = path.join(' ');
  assert.ok(Math.abs(path.at(-1) - by) <= 1, `down by ${by}px (${where})`);
  assert.ok(Math.min(...steps) >= -0.5, `never back up (${where})`);
  assert.ok(Math.max(...steps) <= by / 2, `in steps (${where})`);
}

/** The row stands where it stood in every frame. */
function assertStill(path, label = '') {
  assert.ok(Math.max(...path.map(Math.abs)) < 0.5, `${label} no row moves (${path.join(' ')})`);
}

/** The row only ever goes up, to `up` px at least over where it stood. */
function assertUp(path, up) {
  const steps = path.map((at, frame) => at - (path[frame - 1] ?? 0));
  assert.ok(Math.max(...steps) < 0.5, `never down (${path.join(' ')})`);
  assert.ok(path.at(-1) <= -up, `up for the new row (${path.join(' ')})`);
}

for (const [name, session, goes] of [
  ['a bot whose reply is stopped', 'sess_home_bench', () => window.goes.idle()],
  ['a room member who passes', 'sess_room_release01', () => window.goes.passes()],
  ['a coding turn that is stopped', 'sess_coding_1', () => window.goes.idle()],
])
  test(`${name}: the band goes at once, and its room closes in one eased move`, async (t) => {
    const { p, height, down } = await working(t, session);
    assertEasedDown(await down(goes), height);
    assert.equal(await p.run(() => document.querySelectorAll('[data-tag="Thinking"]').length), 0);
  });

/** The turn's end and the session idle, told in one frame. */
const ends = () => {
  window.goes.ends();
  window.goes.idle();
};
const CODING = 'sess_coding_1';
const does = { alone: {}, tools: { replies: true, tools: true }, 'no tools': { replies: true } };

test("a coding turn's end takes the band's place: no row moves", async (t) => {
  const turns = {
    ...does,
    'no tools, on the phone': { replies: true, phone: true },
    'no tools, at 110%': { replies: true, zoom: true },
  };
  for (const [label, turn] of Object.entries(turns)) {
    const { down } = await working(t, CODING, turn);
    assertStill(await down(ends), label);
  }
});

for (const [where, phone] of [
  ['the desktop', false],
  ['the phone', true],
])
  test(`${where}: the time of a reply that used no tools stands right under its text from its first frame, 20px over the next row`, async (t) => {
    const { p } = await working(t, CODING, { replies: true, phone });
    await p.run(() => {
      const box = (node) => node.getBoundingClientRect();
      window.endLine = () => {
        const row = document.querySelector('[data-timeline-key$=":r13"]');
        const line = row.querySelector('.response-footer');
        const next = row.nextElementSibling?.nextElementSibling;
        return line && {
          said: line.textContent.replace(/\d+:\d+\s[AP]M/, 'time').trim(),
          under: box(line).top - box(row.querySelector('.message-body')).bottom,
          ...(next?.querySelector('.message-user-foot')
            ? {
                next: box(next).top - box(line).bottom,
                sent: box(next.querySelector('.message-user-foot')).top - box(next.querySelector('.message-body')).bottom,
              }
            : {}),
        };
      };
    });
    const shown = await p.run(async () => {
      window.goes.ends();
      window.goes.idle();
      const lines = [];
      for (let frame = 0; frame < 30; frame += 1) {
        await new Promise(requestAnimationFrame);
        lines.push(window.endLine());
      }
      return lines.filter(Boolean);
    });
    assert.ok(shown.length > 20, `the time is shown (${shown.length} frames)`);
    for (const line of shown) assert.deepEqual(line, { said: 'time', under: 0 });
    await p.act(() => window.rig.core.prompt('sess_coding_1', { id: 'sent-14', text: 'Thanks', at: Date.now() }));
    assert.deepEqual(await p.run(() => window.endLine()), { said: 'time', under: 0, next: 20, sent: 0 });
  });

test('a reply that used no tools waits on a job, then on nothing: no row moves', async (t) => {
  const { down } = await working(t, CODING, { replies: true, waits: 'job' });
  assertStill(await down(ends, { 30: () => window.rig.core.shells('sess_coding_1', 0) }));
});

test('an end told again with the work its turn did: no row moves', async (t) => {
  const { down } = await working(t, CODING, { replies: true });
  assertStill(await down(ends, { 20: () => window.goes.worked() }));
});

test('the end of a turn a report set off, drawn before the band goes in the same frame, takes its room all the same', async (t) => {
  const { down } = await working(t, CODING, { replies: true, woken: true });
  assertStill(await down(() => window.goes.ends()));
});

test("a turn's end told after the session is idle: under a reply no row moves, else it takes what is left of the band's room", async (t) => {
  const late = { 4: () => window.goes.ends() };
  for (const label of ['tools', 'no tools']) {
    const { down } = await working(t, CODING, does[label]);
    assertStill(await down(() => window.goes.idle(), late), label);
  }
  const { height, down } = await working(t, CODING);
  const path = await down(() => window.goes.idle(), late);
  assert.ok(Math.max(...path) > 1 && Math.max(...path) < height / 2, path.join(' '));
  assert.ok(Math.min(...path) >= -1, `never above where it stood, ${path.join(' ')}`);
  assert.ok(Math.abs(path.at(-1)) <= 1, `back where it stood, ${path.join(' ')}`);
});

test('a session idle over a reply whose end never comes keeps the room a moment, then closes it in one eased move', async (t) => {
  const { height, down } = await working(t, CODING, { replies: true });
  const path = [...(await down(() => window.goes.idle())), ...(await down(() => {}))];
  assertStill(path.slice(0, 50));
  assertEasedDown(path.slice(50), height);
});

test('a session idle over a reply that shows no text yet closes the room at once, in one eased move', async (t) => {
  const { height, down } = await working(t, CODING, { replies: true, blank: true });
  assertEasedDown((await down(() => window.goes.idle())).slice(0, 30), height);
});

const message = ({ core }) => core.prompt('sess_coding_1', { id: 'sent-14', text: 'Thanks', at: Date.now() });
const report = ({ core }) => core.agentReply('sess_coding_1', 'one');
const wake = ({ core }) => core.wake('sess_coding_1');
const freed = ({ core }) => core.agents('sess_coding_1', [], { done: ['one'] });
const divider = ({ core }) =>
  core.record('sess_coding_1', 'k14', [{ type: 'contextCompaction', id: 'k14', meta: { at: Date.now() } }]);
for (const [name, waits, at, up] of [
  ['a message comes', '', { 20: message }, 100],
  ['a message comes at once', '', { 4: message }, 100],
  ['an agent report comes and sets off a turn', '', { 20: report, 22: wake }, 60],
  ['a compaction is noted', '', { 20: divider }, 20],
  ['the agent it waits on ends, then reports', 'agent', { 20: freed, 22: report, 24: wake }, 60],
  ['the agent it waits on reports, then ends', 'agent', { 20: report, 40: freed }, 30],
  ['a compaction is noted while it waits on an agent, which then ends', 'agent', { 20: divider, 40: freed }, 20],
])
  test(`after a reply that used no tools ${name}: the rows above only go up`, async (t) => {
    const { down } = await working(t, CODING, { replies: true, waits });
    const path = await down(ends, at);
    assertStill(path.slice(0, Number(Object.keys(at)[0]) - 1));
    assertUp(path, up);
  });

test("a no-tool reply's changed files opened from its end line: the rows go up from where they stand, and stay as the end is told again with work", async (t) => {
  const { p } = await working(t, CODING, { replies: true });
  await p.act(() => window.rig.core.changes('sess_coding_1-u13', ['src/a.ts']));
  await p.act(ends);
  const top = (view) => view.offsets[`${CODING}:r13`];
  const last = () =>
    p.run(() => {
      const card = document.querySelector('.turn-changes-card').getBoundingClientRect();
      const rows = [...document.querySelectorAll('.transcript-virtual-row')];
      return {
        said: rows.findLast((row) => row.querySelector('.turn-changes-card')).querySelector('.turn-status')?.textContent ?? null,
        under: rows.at(-1).getBoundingClientRect().bottom - card.bottom,
      };
    });
  const rest = paneFrames(await p.frames(() => {}, { count: 4 })).at(-1);
  const opened = paneFrames(await p.frames(() => document.querySelector('.turn-changes-footer-pill').click(), { count: 60 }));
  const path = opened.map((view) => top(view) - top(rest));
  assert.ok(Math.abs(path[0]) < 0.5, `the first frame stands (${path.join(' ')})`);
  assertUp(path, 60);
  assert.deepEqual(await last(), { said: null, under: 40 });
  const told = paneFrames(await p.frames(() => window.goes.worked(), { count: 60 }));
  assertStill(told.map((view) => top(view) - top(opened.at(-1))));
  assert.deepEqual(await last(), { said: 'Worked for 4s', under: 40 });
});

/** The size the list gives the row `key` where it is laid out, its rounding to the screen's pixels in it. */
const laidOut = (p, key) =>
  p.run((name) => {
    const row = document.querySelector(`[data-timeline-key="${name}"]`);
    return row && row.getBoundingClientRect().height + (Number.parseFloat(row.style.marginBottom) || 0);
  }, key);
/** The size remembered of the row `key` once its session's tab is closed. */
const remembered = (p, key) =>
  p.act(() => {
    const { ws } = window.rig;
    ws.open(ws.session('sess_other_1'));
    ws.close(ws.session('sess_coding_1'));
  }).then(() => p.run((name) => window.rig.rememberedSizes('sess_coding_1')[name], key));

for (const [name, leave, next] of [
  [
    'while its reader is scrolled up',
    () => window.rig.wheel('pane-1', -100_000),
    () => window.rig.core.prompt('sess_coding_1', { id: 'sent-14', text: 'Thanks', at: Date.now() }),
  ],
  [
    'while another session is shown',
    () => window.rig.ws.open(window.rig.ws.session('sess_other_1')),
    () => window.rig.core.prompt('sess_coding_1', { id: 'sent-14', text: 'Thanks', at: Date.now() }),
  ],
])
  test(`a row that follows a reply that used no tools ${name}: the height remembered of the reply is the one it has`, async (t) => {
    const { p } = await working(t, CODING, { replies: true });
    const reply = `${CODING}:r13`;
    await p.act(() => window.rig.core.seed('sess_other_1', 2));
    await p.act(ends);
    const alone = await laidOut(p, reply);
    await p.act(leave);
    await p.act(next);
    assert.equal(await remembered(p, reply), alone);
    await p.act(() => window.rig.ws.open(window.rig.ws.session('sess_coding_1')));
    assert.equal(await laidOut(p, reply), alone, 'with a row under it');
  });

test('a stretch of the history that ends on a reply that used no tools holds no room under it', async (t) => {
  const p = await openPage(t);
  await p.act(() => {
    const { core, ws } = window.rig;
    const at = Date.now() - 1000 * 60_000;
    for (let n = 1; n <= 300; n += 1) {
      core.prompt('sess_coding_1', { id: `sent-${n}`, text: `Question ${n}`, at: at + n * 60_000 });
      core.reply('sess_coding_1');
      core.end('sess_coding_1', { at: at + n * 60_000 + 1000 });
    }
    ws.open(ws.session('sess_coding_1'));
  });
  const under = () =>
    p.run(() => {
      const rows = [...document.querySelectorAll('.transcript-virtual-row')];
      const replies = rows.filter((row) => row.querySelector('.response-time'));
      const last = replies.at(-1);
      return {
        reply: last.dataset.timelineKey,
        after: rows.slice(rows.indexOf(last) + 1).map((row) => row.dataset.timelineKey),
        room: rows.at(-1).getBoundingClientRect().bottom - last.querySelector('.response-footer').getBoundingClientRect().bottom,
      };
    });
  assert.equal((await under()).room, 16, 'at the live end');
  await p.act(() => window.rig.openAt('sess_coding_1', 'sess_coding_1-r40'));
  await p.run(() => window.rig.core.hold());
  await p.act(() => window.rig.jump('pane-1', 1_000_000));
  assert.deepEqual(await under(), { reply: 'sess_coding_1:sess_coding_1-r104', after: [], room: 0 });
});
