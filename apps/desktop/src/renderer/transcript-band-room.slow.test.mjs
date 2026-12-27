// The working band, a chat's typing bubble or the coding transcript's line, goes with nothing in its place: a reply
// stopped, a room member who passes. Its room closes in one eased move, a coding session's idle with no end told once none
// has come for a while. A turn's end that comes takes that room whole, so no row moves: a status phrase stands where the
// working line stood, an end time alone right under its text, and what that leaves of the room stays at the transcript's
// live end, in no reply's height, until the next row takes it. Read as painted, frame by frame, in Chrome over the real
// workspace.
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

/** What closes the page a case has open: it opens one at a time. */
const closing = new WeakMap();
async function openPage(t, { phone = false, zoom = false } = {}) {
  if (closing.has(t)) await closing.get(t)();
  else t.after(() => closing.get(t)?.());
  const size = phone ? { phone, width: 390, height: 780 } : {};
  const p = await openSwitchPage(zoom ? zoomed : browser, { virtualTime: true, phoneApp: zoom, ...size });
  closing.set(t, async () => {
    closing.set(t, () => {});
    await p.close();
    assert.deepEqual(p.errors, []);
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
        status: says || works ? 'done' : 'interrupted',
        elapsedMs: 4000,
        ...(says ? { finalAssistantId: 'r13' } : {}),
        checkpointId: `${id}-u13`,
        meta: { at, ext: { loopStartedAt: at } },
      };
      window.goes = {
        /** What the session's open turn loop waits on, as the core publishes it (turn_loop.rs); null: it is closed. */
        waits: (on) =>
          core.runtime(id, { turnLoop: on && { startedAt: at, running: 0, queued: 0, shells: 0, reports: 0, ...on } }),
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
        if (beside === 'job') {
          core.shells(id, 1);
          window.goes.waits({ shells: 1 });
        }
        if (beside === 'agent') {
          core.agents(id, ['one']);
          window.goes.waits({ running: 1 });
        }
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
  const { height, hosted } = await p.run(() => {
    const band = [...document.querySelectorAll('.transcript-virtual-row')].at(-1);
    return {
      height: band.dataset.timelineKey.includes(':thinking:') ? band.getBoundingClientRect().height : 0,
      hosted: document.querySelector('.tool-activity-header .live-activity') !== null,
    };
  });
  assert.ok(hosted ? height === 0 : height > 20, `the working line is shown (${height}px, hosted ${hosted})`);
  const key = Object.keys(rest.offsets).findLast((row) => !row.includes(':thinking:'));
  const down = async (act, at = {}) => {
    const frames = paneFrames(await p.frames(act, { count: 60, at }));
    for (const view of frames) assert.ok(view.following && Math.abs(view.gap) <= 1, `at the end (${view.gap}px off)`);
    return frames.map((view) => view.offsets[key] - rest.offsets[key]);
  };
  return { p, height, down };
}

/** The row stands where it stood in every frame. */
function assertStill(path, label = '') {
  assert.ok(Math.max(...path.map(Math.abs)) < 0.5, `${label} no row moves (${path.join(' ')})`);
}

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
    'tools, on the phone': { replies: true, tools: true, phone: true },
    'tools, at 110%': { replies: true, tools: true, zoom: true },
  };
  for (const [label, turn] of Object.entries(turns)) {
    const { down } = await working(t, CODING, turn);
    assertStill(await down(ends), label);
  }
});
