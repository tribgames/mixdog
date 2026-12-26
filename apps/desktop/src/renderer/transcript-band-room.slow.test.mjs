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
        worked: () =>
          core.record(id, 'e13', [answer, { ...end, meta: { at, ext: { ...end.meta.ext, toolCount: 1 } } }]),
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
    'tools, on the phone': { replies: true, tools: true, phone: true },
    'tools, at 110%': { replies: true, tools: true, zoom: true },
  };
  for (const [label, turn] of Object.entries(turns)) {
    const { down } = await working(t, CODING, turn);
    assertStill(await down(ends), label);
  }
});

for (const [name, options] of [
  ['the desktop, no tools', {}],
  ['the desktop, tools', { tools: true }],
  ['the phone, no tools', { phone: true }],
  ['the phone, tools', { tools: true, phone: true }],
  ['the desktop, no tools, a job still running', { waits: 'job' }],
  ['the desktop, tools, a job still running', { tools: true, waits: 'job' }],
  ['the phone, no tools, a job still running', { phone: true, waits: 'job' }],
  ['the phone, tools, a job still running', { tools: true, phone: true, waits: 'job' }],
])
  test(`${name}: the status line of a reply stands ${options.waits || options.tools ? "in the working line's place" : 'right under its text'} from its first frame, 20px over the next row`, async (t) => {
    const { p } = await working(t, CODING, { replies: true, ...options });
    await p.run(() => {
      const box = (node) => node.getBoundingClientRect();
      window.endLine = () => {
        const row = document.querySelector('[data-timeline-key$=":r13"]');
        const line = row.querySelector('.response-footer');
        const next = row.nextElementSibling?.nextElementSibling;
        return (
          line && {
            phrase: line.querySelector('.turn-status')?.textContent ?? null,
            time: Boolean(line.querySelector('.response-time')),
            under: box(line).top - box(row.querySelector('.message-body')).bottom,
            ...(next?.querySelector('.message-user-foot')
              ? {
                  next: box(next).top - box(line).bottom,
                  sent:
                    box(next.querySelector('.message-user-foot')).top - box(next.querySelector('.message-body')).bottom,
                }
              : {}),
          }
        );
      };
    });
    // The core tells the session idle after the end, in a frame of its own.
    const shown = await p.run(async () => {
      window.goes.ends();
      const lines = [];
      for (let frame = 0; frame < 40; frame += 1) {
        if (frame === 6) window.goes.idle();
        await new Promise(requestAnimationFrame);
        lines.push(window.endLine());
      }
      return lines.filter(Boolean);
    });
    assert.ok(shown.length > 20, `the line is shown (${shown.length} frames)`);
    const ended = { phrase: options.tools ? 'Worked for 4s' : null, time: true, under: options.tools ? 16 : 0 };
    const waits = { phrase: '1 command running', time: false, under: 16 };
    for (const line of shown) assert.deepEqual(line, options.waits ? waits : ended);
    await p.act(() => window.rig.core.prompt('sess_coding_1', { id: 'sent-14', text: 'Thanks', at: Date.now() }));
    assert.deepEqual(await p.run(() => window.endLine()), { ...ended, next: 20, sent: 0 });
  });

test("on a screen of another pixel ratio the status line and the room under it still take the band's height as one", async (t) => {
  const p = await openPage(t);
  await p.act(() => {
    const { core, ws } = window.rig;
    // Chrome's emulation puts a page on a screen of another ratio without telling the queries it leaves, as a screen does.
    const left = new Set();
    const listen = MediaQueryList.prototype.addEventListener;
    MediaQueryList.prototype.addEventListener = function (...args) {
      if (this.media.includes('resolution')) left.add(this);
      return listen.apply(this, args);
    };
    window.tellRatio = () => {
      for (const query of [...left])
        if (!query.matches)
          query.dispatchEvent(new MediaQueryListEvent('change', { media: query.media, matches: false }));
    };
    core.seed('sess_coding_1', 12, { tools: 1 });
    ws.open(ws.session('sess_coding_1'));
  });
  for (const ratio of [1.1, 1, 1.5]) {
    await p.page.setViewport({ width: 1180, height: 820, deviceScaleFactor: ratio });
    await p.act(() => window.tellRatio());
    const taken = await p.run(() => {
      const row = (at) => [...document.querySelectorAll('.transcript-virtual-row')].at(at);
      const size = (node) => node.getBoundingClientRect().height + Number.parseFloat(getComputedStyle(node).marginTop);
      const line = Math.ceil(size(row(-2).querySelector('.response-footer')) * devicePixelRatio - 0.01);
      return line + Math.round(size(row(-1)) * devicePixelRatio);
    });
    assert.equal(taken, Math.ceil(40 * ratio - 0.01), `at ${ratio * 100}%`);
  }
});

/** The job a reply waits on ends, and the loop with it. */
const jobEnds = () => {
  window.rig.core.shells('sess_coding_1', 0);
  window.goes.waits(null);
};

test('a reply waits on a job, then on nothing: no row moves, nor the line until a time alone takes its place', async (t) => {
  const turns = {
    tools: does.tools,
    'no tools': does['no tools'],
    'on the phone': { replies: true, phone: true },
    'at 110%': { replies: true, tools: true, zoom: true },
  };
  for (const [label, turn] of Object.entries(turns)) {
    const { p, down } = await working(t, CODING, { ...turn, waits: 'job' });
    const line = (at) =>
      p.run((selector) => {
        const { top, height } = [...document.querySelectorAll(selector)].at(-1).getBoundingClientRect();
        return top + height / 2;
      }, at);
    const worked = await line('.live-activity-status');
    assertStill(await down(ends), label);
    const waits = await line('.turn-status.waiting');
    assert.ok(Math.abs(waits - worked) < 1, `${label}: the line stands where it stood (${worked} to ${waits})`);
    assertStill(await down(jobEnds), label);
    const ended = await line('.response-footer');
    if (turn.tools)
      assert.ok(Math.abs(ended - waits) < 1, `${label}: the phrase stands where it stood (${waits} to ${ended})`);
    else assert.ok(ended < waits - 14, `${label}: the time is up under the text (${waits} to ${ended})`);
  }
});

test('a turn ends with agents at work: the line says so from its first frame, until the last of them ends', async (t) => {
  for (const label of ['tools', 'no tools']) {
    const { p } = await working(t, CODING, { ...does[label], waits: 'agent' });
    /** What the last end line says in each of the frames from `act` on. */
    const said = (act) =>
      p.run(async (source) => {
        new Function(`return (${source})`)()(window.rig);
        const seen = new Set();
        for (let frame = 0; frame < 20; frame += 1) {
          await new Promise(requestAnimationFrame);
          const line = [...document.querySelectorAll('.response-footer')].at(-1);
          seen.add(line.querySelector('.turn-status')?.textContent ?? 'time');
        }
        return [...seen];
      }, act.toString());
    await p.act(() => window.goes.waits({ running: 2 }));
    assert.deepEqual(
      await said(() => {
        window.goes.ends();
        window.goes.idle();
      }),
      ['2 agents running'],
      label
    );
    assert.deepEqual(await said(() => window.goes.waits({ running: 1, reports: 1 })), ['1 agent running'], label);
    assert.deepEqual(await said(() => window.goes.waits(null)), [label === 'tools' ? 'Worked for 4s' : 'time'], label);
  }
});

test('a turn ends on its call with an agent at work: the line says so before the session is told idle', async (t) => {
  const { p } = await working(t, CODING, { tools: true, waits: 'agent' });
  const said = await p.run(async () => {
    window.goes.ends();
    const seen = [];
    for (let frame = 0; frame < 20; frame += 1) {
      if (frame === 10) window.goes.idle();
      await new Promise(requestAnimationFrame);
      const line = [...document.querySelectorAll('.turn-status:not(.live-activity-status)')].at(-1)?.textContent;
      if (seen.at(-1)?.line !== line) seen.push({ frame, line });
    }
    return seen;
  });
  assert.deepEqual(said, [{ frame: 0, line: '1 agent running' }]);
});

test('an end told again with the work its turn did: no row moves', async (t) => {
  const { down } = await working(t, CODING, { replies: true });
  assertStill(await down(ends, { 20: () => window.goes.worked() }));
});

test('the end of a turn a report set off, drawn before the band goes in the same frame, takes its room all the same', async (t) => {
  const { down } = await working(t, CODING, { replies: true, woken: true });
  assertStill(await down(() => window.goes.ends()));
});

test("a turn's end told after the session is idle takes the band's room: no row moves", async (t) => {
  const late = { 4: () => window.goes.ends() };
  for (const label of ['tools', 'no tools', 'alone']) {
    const { down } = await working(t, CODING, does[label]);
    assertStill(await down(() => window.goes.idle(), late), label);
  }
});

test("a session idle over a turn whose end never comes: the band's row goes after a while, and no row moves", async (t) => {
  for (const turn of [does['no tools'], { replies: true, blank: true }, {}]) {
    const { p, down } = await working(t, CODING, turn);
    const path = [];
    path.push(...(await down(() => window.goes.idle())));
    for (let more = 0; more < 2; more += 1) path.push(...(await down(() => {})));
    assertStill(path);
    assert.equal(await p.run(() => document.querySelectorAll('[data-tag="Thinking"]').length), 0);
  }
});

const message = ({ core }) => core.prompt('sess_coding_1', { id: 'sent-14', text: 'Thanks', at: Date.now() });
const report = ({ core }) => core.agentReply('sess_coding_1', 'one');
const wake = ({ core }) => core.wake('sess_coding_1');
const freed = ({ core }) => {
  core.agents('sess_coding_1', [], { done: ['one'] });
  window.goes.waits({ reports: 1 });
};
const oneReports = ({ core }) => {
  window.goes.waits({ running: 1, reports: 1 });
  core.agentReply('sess_coding_1', 'two');
};
const divider = ({ core }) =>
  core.record('sess_coding_1', 'k14', [{ type: 'contextCompaction', id: 'k14', meta: { at: Date.now() } }]);
for (const [name, waits, at, up, tools = false] of [
  ['a message comes', '', { 20: message }, 100],
  ['a message comes', '', { 20: message }, 100, true],
  ['a message comes at once', '', { 4: message }, 100],
  ['an agent report comes and sets off a turn', '', { 20: report, 22: wake }, 60],
  ['a compaction is noted', '', { 20: divider }, 20],
  ['the agent it waits on ends, then reports', 'agent', { 20: freed, 22: report, 24: wake }, 60],
  ['the agent it waits on ends, then reports', 'agent', { 20: freed, 22: report, 24: wake }, 60, true],
  ['the agent it waits on reports, then ends', 'agent', { 20: report, 40: freed }, 30],
  ['a compaction is noted while it waits on an agent, which then ends', 'agent', { 20: divider, 40: freed }, 20],
  ['a compaction is noted while it waits on an agent, and a turn begins', 'agent', { 10: divider, 34: wake }, 40],
  ['one of the agents it waits on reports and sets off a turn', 'agent', { 10: oneReports, 12: wake }, 60],
  ['one of the agents it waits on reports and sets off a turn', 'agent', { 10: oneReports, 12: wake }, 60, true],
  ['one of the agents it waits on reports, and a turn begins a while later', 'agent', { 4: oneReports, 34: wake }, 60],
  [
    'one of the agents it waits on reports, and a turn begins a while later',
    'agent',
    { 4: oneReports, 34: wake },
    60,
    true,
  ],
])
  test(`after a reply that used ${tools ? 'tools' : 'no tools'} ${name}: the rows above only go up`, async (t) => {
    const { down } = await working(t, CODING, { replies: true, tools, waits });
    const path = await down(ends, at);
    assertStill(path.slice(0, Number(Object.keys(at)[0]) - 1));
    assertUp(path, up);
  });

/** What stands under the last report of the conversation shown: the room after it, to the end of the list. The pane keeps
 *  the one it left mounted, unseen, its rows in the document too. */
const underReport = (p) =>
  p.run(() => {
    const shown = document.querySelector('.persistent-pane-surface:not([data-retained]):not([data-preparing])');
    const rows = [...shown.querySelectorAll('.transcript-virtual-row')];
    const report = rows.findLast((row) => row.querySelector('[data-tag="ToolActivity"]'));
    return rows.at(-1).getBoundingClientRect().bottom - report.getBoundingClientRect().bottom;
  });

test('a report that sets off no turn holds no room under it, nor once its session is opened again', async (t) => {
  for (const waits of ['', 'agent']) {
    const { p, down } = await working(t, CODING, { replies: true, waits });
    assertUp(await down(ends, { 20: report }), 20);
    assert.equal(await underReport(p), 0);
    await p.act(() => window.rig.core.seed('sess_other_1', 2));
    await p.act(() => window.rig.ws.open(window.rig.ws.session('sess_other_1')));
    await p.act(() => window.rig.ws.open(window.rig.ws.session('sess_coding_1')));
    assert.equal(await underReport(p), 0);
  }
});

test("a report that came before the turn's end keeps the band's room for the turn it sets off, and no row comes down once that turn has not come", async (t) => {
  const { p, down } = await working(t, CODING, { replies: true, woken: true });
  await p.act(({ core } = window.rig) => {
    core.reply('sess_coding_1');
    core.agentReply('sess_coding_1', 'two');
  });
  const before = await down(() => {});
  const path = await down(() => window.rig.core.end('sess_coding_1', { at: Date.now() }));
  for (let more = 0; more < 2; more += 1) path.push(...(await down(() => {})));
  const stood = path.map((at) => at - before.at(-1));
  const steps = stood.map((at, frame) => at - (stood[frame - 1] ?? 0));
  assert.ok(Math.max(...steps) < 0.5, `never down (${stood.join(' ')})`);
  assert.equal(await underReport(p), 0);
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
        said:
          rows.findLast((row) => row.querySelector('.turn-changes-card')).querySelector('.turn-status')?.textContent ??
          null,
        under: rows.at(-1).getBoundingClientRect().bottom - card.bottom,
      };
    });
  const rest = paneFrames(await p.frames(() => {}, { count: 4 })).at(-1);
  const opened = paneFrames(
    await p.frames(() => document.querySelector('.turn-changes-footer-pill').click(), { count: 60 })
  );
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
  p
    .act(() => {
      const { ws } = window.rig;
      ws.open(ws.session('sess_other_1'));
      ws.close(ws.session('sess_coding_1'));
    })
    .then(() => p.run((name) => window.rig.rememberedSizes('sess_coding_1')[name], key));

for (const [name, leave, tools] of [
  ['that used no tools while its reader is scrolled up', () => window.rig.wheel('pane-1', -100_000), false],
  ['that used tools while its reader is scrolled up', () => window.rig.wheel('pane-1', -100_000), true],
  [
    'that used no tools while another session is shown',
    () => window.rig.ws.open(window.rig.ws.session('sess_other_1')),
    false,
  ],
])
  test(`a row that follows a reply ${name}: the height remembered of the reply is the one it has`, async (t) => {
    const { p } = await working(t, CODING, { replies: true, tools });
    const reply = `${CODING}:r13`;
    await p.act(() => window.rig.core.seed('sess_other_1', 2));
    await p.act(ends);
    const alone = await laidOut(p, reply);
    await p.act(leave);
    await p.act(() => window.rig.core.prompt('sess_coding_1', { id: 'sent-14', text: 'Thanks', at: Date.now() }));
    assert.equal(await remembered(p, reply), alone);
    await p.act(() => window.rig.ws.open(window.rig.ws.session('sess_coding_1')));
    assert.equal(await laidOut(p, reply), alone, 'with a row under it');
  });

test('a stretch of the history that ends on a reply holds no room under it', async (t) => {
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
        room:
          rows.at(-1).getBoundingClientRect().bottom -
          last.querySelector('.response-footer').getBoundingClientRect().bottom,
      };
    });
  assert.equal((await under()).room, 16, 'at the live end');
  await p.act(() => window.rig.openAt('sess_coding_1', 'sess_coding_1-r40'));
  await p.run(() => window.rig.core.hold());
  await p.act(() => window.rig.jump('pane-1', 1_000_000));
  const { reply, ...held } = await under();
  assert.notEqual(reply, 'sess_coding_1:sess_coding_1-r300', 'not the live end');
  assert.deepEqual(held, { after: [], room: 0 });
});
