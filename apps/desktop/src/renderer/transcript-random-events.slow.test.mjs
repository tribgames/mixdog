// Whatever order a session's events come in, and however late and bunched the page receives them, a row once painted at the
// followed end stays: it does not leave and come back, is not drawn twice, and changes places with no other. Random turns
// (texts, parallel calls answered in any order, reports, responses that fail and are asked again, messages queued and read
// mid-turn, compactions, snapshots in place of the frames missed) are played over the real workspace in Chrome and read as
// painted, frame by frame. A case that fails names its seed: the same seed plays the same turns.
import assert from 'node:assert/strict';
import test from 'node:test';
import { launchSwitchBrowser, openSwitchPage } from './test-support/session-switch-rig.mjs';

let browser;
test.before(async () => {
  browser = await launchSwitchBrowser({ virtualTime: true });
});
test.after(() => browser?.close());

/** Runs in the page: random turns of session A, and the rows painted in each frame. */
async function play(seed) {
  const { rig } = window;
  const { core } = rig;
  const id = 'A';
  let state = (seed * 2654435761) >>> 0 || 1;
  const rand = () => {
    state ^= state << 13;
    state >>>= 0;
    state ^= state >>> 17;
    state ^= state << 5;
    state >>>= 0;
    return state / 4294967296;
  };
  const chance = (p) => rand() < p;
  const int = (from, to) => from + Math.floor(rand() * (to - from + 1));
  const pick = (list) => list[int(0, list.length - 1)];
  const TOOLS = [
    ['read', (n) => ({ path: `src/c${n}.ts` })],
    ['grep', (n) => ({ pattern: `word${n}` })],
    ['shell', (n) => ({ command: `npm run c${n}` })],
    ['edit', (n) => ({ file_path: `src/c${n}.ts`, old_string: 'a', new_string: 'b' })],
    ['agent', (n) => ({ agent: 'worker', tag: `t${n}`, prompt: 'go' })],
    ['todo', () => ({ items: [] })],
  ];
  const log = [];
  const frames = [];
  const say = (what) => log.push(`${frames.length}:${what}`);
  const count = { text: 0, call: 0, report: 0, queued: 0 };
  const spinner = (mode, startedAt = Date.now()) => ({ spinner: { active: true, startedAt, mode }, thinking: null });
  // A turn begins busy with its spinner, in one state.
  const running = () => Object.assign(core.threads.get(id).runtime, spinner('requesting'));
  const wait = function* (from, to) {
    for (let left = int(from, to); left > 0; left -= 1) yield;
  };
  const report = () => {
    count.report += 1;
    say(`report r${count.report}`);
    core.agentReply(id, `r${count.report}`);
  };
  const speak = function* () {
    count.text += 1;
    const name = `x${count.text}`;
    say(name);
    core.stream(id, 'I look ', undefined, name);
    for (let left = int(1, 5); left > 0; left -= 1) {
      yield* wait(0, 3);
      core.stream(id, pick(['into the next file ', 'and what it says.\n\n', 'then try it again, ']));
    }
    return name;
  };
  /** One response of the model: its texts and calls, stored whole, or cut. */
  const response = function* (fails) {
    const order = [];
    const inputs = {};
    for (let block = int(1, 3); block > 0; block -= 1) {
      if (chance(0.4)) {
        order.push(yield* speak());
        core.settleText(id);
      }
      for (let calls = int(1, 7); calls > 0; calls -= 1) {
        count.call += 1;
        const [name, input] = pick(TOOLS);
        const call = `c${count.call}`;
        inputs[call] = input(count.call);
        say(`${name} ${call}`);
        core.started(id, call, { name });
        yield* wait(0, 3);
        core.started(id, call, { name, input: inputs[call] });
        order.push(call);
        yield* wait(0, 3);
        if (chance(0.05)) report();
      }
    }
    const calls = order.filter((name) => name in inputs);
    if (fails) {
      say(`cut ${order}`);
      core.failedAttempt(id);
      core.runtime(id, spinner('reconnecting'));
      yield* wait(4, 40);
    } else if (order.length > 0) {
      say(`stored ${order}`);
      core.step(id, order, (call) => inputs[call]);
    }
    return calls;
  };
  const turn = function* (kind) {
    say(`turn ${kind}`);
    if (kind === 'report') {
      report();
      yield* wait(0, 2);
      running();
      core.wake(id);
    } else {
      running();
      core.prompt(id);
    }
    yield* wait(1, 6);
    for (let steps = int(4, 7); steps > 0; steps -= 1) {
      if (chance(0.25)) yield* response(true);
      const calls = yield* response(false);
      while (calls.length > 0) {
        yield* wait(0, 6);
        const [call] = calls.splice(int(0, calls.length - 1), 1);
        core.answered(id, call, { error: chance(0.1) });
        if (chance(0.08)) report();
      }
      if (chance(0.07)) {
        say('compacted');
        core.compactedMidTurn(id);
      }
      if (chance(0.12)) {
        count.queued += 1;
        say(`message q${count.queued}`);
        core.queue(id, [{ id: `q${count.queued}`, text: 'one more thing', at: Date.now() }]);
        yield* wait(1, 20);
        core.steered(id);
      }
      if (chance(0.25)) {
        say('snapshot');
        core.resync(id);
      }
      yield* wait(0, 8);
    }
    yield* speak();
    core.reply(id);
    yield* wait(0, 4);
    say('end');
    core.end(id, { idle: { spinner: null }, at: Date.now() });
    yield* wait(1, 30);
  };
  const session = function* () {
    yield* turn('prompt');
    yield* turn(pick(['report', 'prompt']));
  };

  core.seed(id, 12, { tools: 2 });
  rig.ws.open(rig.ws.session(id));
  await rig.settle();
  core.lag(id);
  const read = () => {
    const view = document.querySelector('.persistent-pane-surface:not([data-retained]) .transcript');
    const { top } = view.getBoundingClientRect();
    const rows = [...view.querySelectorAll('.transcript-virtual-row')].map((row) => {
      const at = row.getBoundingClientRect();
      const { tag } = row.firstElementChild?.dataset ?? {};
      return {
        key: row.dataset.timelineKey,
        index: Number(row.dataset.index),
        tag,
        top: at.top - top,
        height: at.height,
      };
    });
    rows.sort((a, b) => a.index - b.index);
    frames.push({ rows, height: view.clientHeight });
  };
  const steps = session();
  let over = false;
  let stall = 0;
  let rest = 40;
  await new Promise((done) => {
    // An observer hears after the frame's layout and before its paint: what it reads is what the frame paints.
    const probe = document.body.appendChild(document.createElement('div'));
    const tick = () => {
      over ||= steps.next().done === true;
      // What was told reaches the page in bursts: nothing for some frames, then several at once, of a change its part alone.
      if (stall > 0) stall -= 1;
      else {
        if (chance(0.08)) stall = int(2, 14);
        const waiting = core.land(id, 0);
        if (waiting > 0) core.land(id, chance(0.5) ? int(1, 3) : waiting, chance(0.3));
      }
      if (over && core.land(id, 0) === 0) rest -= 1;
      const painted = new ResizeObserver(() => {
        painted.disconnect();
        read();
        if (rest > 0) requestAnimationFrame(tick);
        else {
          probe.remove();
          done();
        }
      });
      painted.observe(probe);
    };
    requestAnimationFrame(tick);
  });
  return { frames, log };
}

/** The tool rows a cut call began, each with the line it may leave from: the one that cut it when a text of its response
 *  stands below it, else the one after. */
const cutRows = (log) =>
  new Map(
    log.flatMap((line, nth) => {
      const names = /:cut (.*)$/.exec(line)?.[1].split(',') ?? [];
      const said = names.findLastIndex((name) => name.startsWith('x'));
      return names.map((call, at) => [`A:call:${call}:tool-activity`, at < said ? nth : nth + 1]);
    })
  );
/** What takes the row of a cut call no call of the retry took: the cut itself, the retry's text or message, the turn's end. */
const ENDS_WAIT = /:(?:cut |x\d|stored |end)/;
/** The working band and its room at the end: the next row takes them. */
const isBand = (row) => row.tag === 'Thinking' || row.tag === 'BandRest';

for (const seed of [2, 7, 20, 23])
  test(`random turns received in random bursts, seed ${seed}: a painted row stays in its place`, async (t) => {
    const p = await openSwitchPage(browser, { virtualTime: true });
    t.after(() => p.close());
    const { frames, log } = await p.run(play, seed);
    assert.deepEqual(p.errors, []);
    const frameOf = (line) => Number.parseInt(line, 10);
    const near = (at) => log.filter((line) => frameOf(line) > at - 25 && frameOf(line) <= at).join(' | ');
    const cut = cutRows(log);
    const waitEnded = (key, at) =>
      cut.has(key) && log.some((line, nth) => nth >= cut.get(key) && frameOf(line) <= at && ENDS_WAIT.test(line));
    const left = new Map();
    for (const [at, view] of frames.entries()) {
      const label = (key) => `frame ${at + 1}: ${key} after ${near(at)}`;
      const now = new Map(view.rows.map((row) => [row.key, row]));
      assert.equal(now.size, view.rows.length, label('a row is drawn twice'));
      for (const key of now.keys())
        assert.ok(!left.has(key), label(`${key} left in frame ${left.get(key)} and came back`));
      const last = frames[at - 1];
      if (!last) continue;
      const inView = last.rows.filter((row) => row.height > 0 && row.top + row.height > 0.5 && row.top < last.height);
      const stays = inView.filter((row) => now.has(row.key) && !isBand(row));
      const placed = stays.map((row) => now.get(row.key).index);
      assert.ok(
        placed.every((index, nth) => nth === 0 || index > placed[nth - 1]),
        label('rows changed places')
      );
      // A row the ones after it push past the view's top may be let go of.
      const pushed = stays.find((row) => now.get(row.key).top <= 0.5);
      const above = pushed ? pushed.index : -1;
      for (const row of inView) {
        if (now.has(row.key) || isBand(row) || row.tag === 'TurnGap' || row.index < above) continue;
        left.set(row.key, at + 1);
        // A message waiting to be read is another row than the one it is read as.
        if (row.tag === 'ToolActivity') assert.ok(waitEnded(row.key, at), label(`${row.key} is gone`));
        else assert.ok(row.tag === 'UserMessage', label(`${row.key} is gone`));
      }
    }
  });
