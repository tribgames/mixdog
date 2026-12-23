// The working band, a chat's typing bubble or the coding transcript's line, goes with nothing in its place: a reply
// stopped, a room member who passes, a session idle before its turn's end is told. Its room closes in one eased move, and
// a turn's end that comes with it, or while it closes, takes what is left of it. Read as painted, frame by frame, in
// Chrome over the real workspace.
import assert from 'node:assert/strict';
import test from 'node:test';
import { launchSwitchBrowser, openSwitchPage, paneFrames } from './test-support/session-switch-rig.mjs';

let browser;
test.before(async () => {
  browser = await launchSwitchBrowser({ virtualTime: true });
});
test.after(() => browser?.close());

/** `session` at its followed end with its band shown. `down(act, at)` is how far below where it stood the last row but
 *  the band is in each of the frames from `act` on, `height` the band's own. */
async function working(t, session, { replies = false, woken = false } = {}) {
  const p = await openSwitchPage(browser, { virtualTime: true });
  t.after(async () => {
    const { errors } = p;
    await p.close();
    assert.deepEqual(errors, []);
  });
  await p.act(
    (id, says, wakes) => {
      const { core, ws } = window.rig;
      const at = Date.now();
      const text = 'Here is what I found in it. '.repeat(6);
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
        if (wakes) {
          core.agentReply(id, 'report-1');
          core.runtime(id, { busy: true });
          window.goes.ends = () => {
            core.reply(id);
            core.end(id);
          };
        } else core.prompt(id, { id: 'sent-13', text: 'Go on', at });
        if (says) core.stream(id, text, undefined, 'r13');
      }
    },
    session,
    replies,
    woken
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

for (const [name, session, goes] of [
  ['a bot whose reply is stopped', 'sess_home_bench', () => window.goes.idle()],
  ['a room member who passes', 'sess_room_release01', () => window.goes.passes()],
  ['a coding turn that is stopped', 'sess_coding_1', () => window.goes.idle()],
])
  test(`${name}: the band goes at once, and its room closes in one eased move`, async (t) => {
    const { p, height, down } = await working(t, session);
    const path = [0, ...(await down(goes))];
    const steps = path.slice(1).map((by, at) => by - path[at]);
    assert.ok(Math.abs(path.at(-1) - height) <= 1, `down by the band (${path.at(-1)}px of ${height}px)`);
    assert.ok(Math.min(...steps) >= -0.5, `never back up (${path.join(' ')})`);
    assert.ok(Math.max(...steps) <= height / 2, `in steps (${path.join(' ')})`);
    assert.equal(await p.run(() => document.querySelectorAll('[data-tag="Thinking"]').length), 0);
  });

test("a coding turn's end takes the band's place: no row moves", async (t) => {
  for (const replies of [false, true]) {
    const { down } = await working(t, 'sess_coding_1', { replies });
    const path = await down(() => {
      window.goes.ends();
      window.goes.idle();
    });
    assert.ok(Math.max(...path.map(Math.abs)) <= 1, `${replies ? 'under a reply' : 'alone'}: ${path.join(' ')}`);
  }
});

test('the end of a turn a report set off, drawn before the band goes in the same frame, takes its room all the same', async (t) => {
  const { down } = await working(t, 'sess_coding_1', { replies: true, woken: true });
  const path = await down(() => window.goes.ends());
  assert.ok(Math.max(...path.map((by) => Math.abs(by - path.at(-1)))) <= 1, `at rest at once (${path.join(' ')})`);
});

test("a turn's end told after the session is idle takes what is left of the band's room", async (t) => {
  for (const replies of [false, true]) {
    const { height, down } = await working(t, 'sess_coding_1', { replies });
    const path = await down(() => window.goes.idle(), { 4: () => window.goes.ends() });
    const where = `${replies ? 'under a reply' : 'alone'}: ${path.join(' ')}`;
    assert.ok(Math.max(...path) > 1 && Math.max(...path) < height / 2, where);
    assert.ok(Math.min(...path) >= -1, `never above where it stood, ${where}`);
    assert.ok(Math.abs(path.at(-1)) <= 1, `back where it stood, ${where}`);
  }
});
