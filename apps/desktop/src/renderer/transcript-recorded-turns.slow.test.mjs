// Stretches of a long working session, recorded, played again as they went: the same events at the same distances, with
// made-up words of the recorded lengths. What stands on screen while the end is followed only ever goes up, on every
// frame, but for room under it that closes: each row, and each paragraph, list item and line inside one, which can move
// while its row stands.
import assert from 'node:assert/strict';
import test from 'node:test';
import { launchSwitchBrowser, openSwitchPage } from './test-support/session-switch-rig.mjs';

const SURFACES = [
  ['at 100%', 1, {}],
  ['at 125%, in a narrow window', 1.25, { width: 733, height: 901 }],
  ['in the phone app at 150%', 1.5, { width: 412, height: 915, phone: true, phoneApp: true }],
  ['with every call open', 1, {}, 'all'],
  ['with their work folded', 1, { replyStyle: 'concise' }],
];

/** A command's result, as the core gives it. */
const PRINTED = `[exit code: 0]\n\n${Array.from({ length: 9 }, (_, line) => `line ${line + 1} of what it printed`).join('\n')}`;

/** The calls the stretches make. */
const CALLS = {
  k1: { name: 'Skill', input: { name: 'notes' } },
  s1: { name: 'shell', input: { command: 'git status' } },
  k2: { name: 'Skill', input: { name: 'other notes' } },
  k3: { name: 'Skill', input: { name: 'notes' } },
  s2: { name: 'shell', input: { command: 'git diff' } },
  s5: { name: 'shell', input: { command: 'git log -5' } },
  s6: { name: 'shell', input: { command: 'git show' } },
  r1: { name: 'read', input: { path: 'src/app.ts' } },
  s3: { name: 'shell', input: { command: 'npm test' } },
  s4: { name: 'shell', input: { command: 'npm run lint' } },
};

/** Each stretch as `[ms, act(core, { calls, printed })]`. */
const STRETCHES = {
  // A skill's call is drawn once it is loaded: before the command the same answer started after it.
  'a skill loads while the command beside it already shows': [
    [0, (core) => core.prompt('A', { id: 'p1', text: 'Take the next one.', at: Date.now() })],
    [
      40,
      (core) => core.runtime('A', { busy: true, spinner: { active: true, startedAt: Date.now(), mode: 'thinking' } }),
    ],
    [600, (core) => core.stream('A', 'I look at the two of them first. '.repeat(7), undefined, 'tx1')],
    [1400, (core) => core.settleText('A')],
    [1420, (core, { calls }) => core.started('A', 'k1', calls.k1)],
    [1420, (core, { calls }) => core.started('A', 's1', calls.s1)],
    [1470, (core) => core.early('A', 'k1', 'the notes')],
    [2000, (core, { calls }) => core.started('A', 'k2', calls.k2)],
    [2300, (core, { calls }) => core.step('A', ['tx1', 'k1', 's1', 'k2'], (id) => calls[id].input)],
    [2900, (core) => core.answered('A', 'k2')],
    [3000, (core) => core.answered('A', 's1')],
    // Loaded once the row of the command has long stood.
    [3500, (core) => core.stream('A', 'Now the change itself. '.repeat(9), undefined, 'tx2')],
    [4300, (core) => core.settleText('A')],
    [4320, (core, { calls }) => core.started('A', 'k3', calls.k3)],
    [4320, (core, { calls }) => core.started('A', 's2', calls.s2)],
    [5100, (core) => core.early('A', 'k3', 'the notes')],
    [5700, (core, { calls }) => core.step('A', ['tx2', 'k3', 's2'], (id) => calls[id].input)],
    [6200, (core) => core.answered('A', 's2')],
  ],
  // A command ends while the message that makes it is still written, and is stored with it.
  'commands end before their message is stored': [
    [0, (core) => core.stream('A', 'Two commands, one after the other. '.repeat(4), undefined, 'tx6')],
    [800, (core) => core.settleText('A')],
    [820, (core, { calls }) => core.started('A', 's5', calls.s5)],
    [1500, (core, { printed }) => core.early('A', 's5', printed)],
    [2100, (core, { calls }) => core.step('A', ['tx6', 's5'], (id) => calls[id].input)],
    [2700, (core, { calls }) => core.started('A', 's6', calls.s6)],
    [2705, (core, { printed }) => core.early('A', 's6', printed)],
    [2760, (core, { calls }) => core.started('A', 'r1', calls.r1)],
    [2800, (core, { calls }) => core.step('A', ['s6', 'r1'], (id) => calls[id].input)],
    [3300, (core, { printed }) => core.answered('A', 'r1', { output: printed })],
  ],
  // An agent's report is stored before the reply that streamed over it: it comes between the prompt and that reply.
  'a report lands over the reply while its commands run': [
    [0, (core) => core.agents('A', ['two'])],
    [40, (core) => core.prompt('A', { id: 'p2', text: 'And the one after it.', at: Date.now() })],
    [
      80,
      (core) => core.runtime('A', { busy: true, spinner: { active: true, startedAt: Date.now(), mode: 'thinking' } }),
    ],
    [700, (core) => core.stream('A', 'It is the same as before, so I run it again. '.repeat(3), undefined, 'tx3')],
    [1500, (core) => core.settleText('A')],
    [1520, (core, { calls }) => core.started('A', 's3', calls.s3)],
    [2100, (core, { calls }) => core.started('A', 's4', calls.s4)],
    [2800, (core) => core.agentReply('A', 'two')],
    [2800, (core) => core.agents('A', [])],
    [3600, (core, { calls }) => core.step('A', ['tx3', 's3', 's4'], (id) => calls[id].input)],
    [4200, (core) => core.answered('A', 's3')],
    [4300, (core) => core.answered('A', 's4')],
  ],
  // The next turn comes later than the room of the working line is kept for it.
  'a message waits, and the next turn starts long after the end': [
    [0, (core) => core.prompt('A', { id: 'p3', text: 'Then the last.', at: Date.now() })],
    [
      40,
      (core) => core.runtime('A', { busy: true, spinner: { active: true, startedAt: Date.now(), mode: 'responding' } }),
    ],
    [500, (core) => core.stream('A', 'All of it is in place now. '.repeat(12), undefined, 'tx4')],
    [900, (core) => core.queue('A', [{ id: 'p4', text: 'One more thing.', at: Date.now() }])],
    [1500, (core) => core.reply('A')],
    [2000, (core) => core.runtime('A', { busy: false, spinner: null })],
    [2000, (core) => core.end('A', { at: Date.now(), idle: { spinner: null } })],
    [5500, (core) => core.queue('A', [])],
    [5500, (core) => core.prompt('A', { id: 'p4', text: 'One more thing.', at: Date.now() })],
    [
      5550,
      (core) => core.runtime('A', { busy: true, spinner: { active: true, startedAt: Date.now(), mode: 'requesting' } }),
    ],
    [6200, (core) => core.stream('A', 'That is done too. '.repeat(12), undefined, 'tx5')],
    [7000, (core) => core.reply('A')],
    [7050, (core) => core.end('A', { at: Date.now(), idle: { spinner: null } })],
  ],
  // Folded, each words of a turn take the place of the ones before: what they leave of it closes under them.
  'few words come after many, then a message and a compaction': [
    [0, (core) => core.prompt('A', { id: 'p5', text: 'What is left of it?', at: Date.now() })],
    [
      40,
      (core) => core.runtime('A', { busy: true, spinner: { active: true, startedAt: Date.now(), mode: 'thinking' } }),
    ],
    [500, (core) => core.stream('A', 'This is one of the things left to do.\n\n'.repeat(9), undefined, 'tx7')],
    [1400, (core) => core.settleText('A')],
    [1420, (core, { calls }) => core.started('A', 's7', calls.s5)],
    [1500, (core, { calls }) => core.step('A', ['tx7', 's7'], () => calls.s5.input)],
    [1700, (core) => core.answered('A', 's7')],
    [2200, (core) => core.stream('A', 'I take the first.', undefined, 'tx8')],
    [2600, (core) => core.settleText('A')],
    [2620, (core, { calls }) => core.started('A', 's8', calls.s6)],
    [2700, (core, { calls }) => core.step('A', ['tx8', 's8'], () => calls.s6.input)],
    [2900, (core) => core.answered('A', 's8')],
    [3300, (core) => core.queue('A', [{ id: 'p6', text: 'And the others?', at: Date.now() }])],
    [3700, (core) => core.steered('A')],
    [4200, (core) => core.runtime('A', { spinner: { active: true, startedAt: Date.now(), mode: 'compacting' } })],
    [4800, (core) => core.compactedMidTurn('A')],
    [4800, (core) => core.runtime('A', { spinner: { active: true, startedAt: Date.now(), mode: 'thinking' } })],
    [5400, (core) => core.stream('A', 'They come next, one by one. '.repeat(4), undefined, 'tx9')],
    [6000, (core) => core.reply('A')],
    [6050, (core) => core.end('A', { at: Date.now(), idle: { spinner: null } })],
  ],
};

/** When, in ms, the room kept for a turn that does not come closes under the rows, which come down with it. */
const CLOSES = { 'a message waits, and the next turn starts long after the end': [4000, 4400] };

/** Plays `stretch` and reads every frame after its layout: whatever came down, with the frame's time and how far.
 *  `given.folded`: the words of a turn come into the room the ones before them left, and the working line goes down for
 *  them. */
function play(stretch, given) {
  const { core } = window.rig;
  const due = stretch.map(([at, source]) => [at, new Function(`return (${source})`)()]);
  const view = document.querySelector('.persistent-pane-surface:not([data-retained]) .transcript');
  const dock = view.closest('.conversation').querySelector('.composer-region');
  const READ =
    '.transcript-virtual-row, .markdown p, .markdown li, .tool-activity-title, .tool-activity-item, .message.user .message-body, .response-footer, .live-activity-status';
  const names = new WeakMap();
  const came = [];
  let last = null;
  let named = 0;
  let frames = 0;
  const read = (time) => {
    frames += 1;
    if (view.dataset.following !== 'true') came.push(`${time}: the end is let go of`);
    const top = view.getBoundingClientRect().top;
    const bottom = dock.getBoundingClientRect().top;
    const now = new Map();
    for (const element of view.querySelectorAll(READ)) {
      const box = element.getBoundingClientRect();
      if (box.height <= 0 || box.bottom <= top || box.top >= bottom) continue;
      const row = element.closest('.transcript-virtual-row');
      const tag = row.querySelector(':scope > [data-tag]')?.dataset.tag;
      if (given.folded && tag === 'Thinking') continue;
      let name = element === row ? `row ${row.dataset.timelineKey}` : names.get(element);
      if (!name) {
        named += 1;
        name = `${tag} ${element.className || element.tagName} #${named}`;
        names.set(element, name);
      }
      // The working line's row grows its lead over the line, which stands: the line itself is read.
      if (element === row && (tag === 'Thinking' || tag === 'BandRest')) continue;
      // A row's step over what it shows can go to a row that comes over it, and what it shows may glide within it.
      const { paddingTop, transform } = getComputedStyle(row.firstElementChild);
      const at = box.top + (element === row ? Number.parseFloat(paddingTop) + new DOMMatrix(transform).m42 : 0);
      now.set(name, at);
      const before = last?.get(name);
      if (before !== undefined && at - before > 0.05) {
        came.push(`${time}: ${name} came down ${(at - before).toFixed(2)}px`);
      }
    }
    last = now;
  };
  const probe = document.body.appendChild(document.createElement('div'));
  probe.style.cssText = 'position:fixed;left:-20px;top:0;width:1px;height:1px';
  const end = due.at(-1)[0] + 800;
  const start = performance.now();
  return new Promise((done) => {
    const tick = () => {
      const time = performance.now() - start;
      while (due.length > 0 && due[0][0] <= time) due.shift()[1](core, given);
      const observer = new ResizeObserver(() => {
        observer.disconnect();
        read(Math.round(time));
        if (time < end) {
          requestAnimationFrame(tick);
          return;
        }
        probe.remove();
        done({ came, frames });
      });
      observer.observe(probe);
    };
    requestAnimationFrame(tick);
  });
}

for (const [where, dpr, options, expansion] of SURFACES) {
  test(`recorded turns ${where}: nothing on screen comes down`, async (t) => {
    const browser = await launchSwitchBrowser({ virtualTime: true, dpr });
    t.after(() => browser.close());
    const p = await openSwitchPage(browser, { virtualTime: true, ...options });
    // At the browser's own pixel ratio, as the phone app's page is opened: an emulated one scrolls in whole CSS pixels.
    if (!options.phoneApp) {
      const { width, height } = p.page.viewport();
      await p.page.setViewport({ width, height, deviceScaleFactor: 0 });
    }
    if (expansion) {
      await p.run((value) => {
        localStorage.setItem('mixdog.desktop.tool-activity-expansion.v1', value);
        window.dispatchEvent(new CustomEvent('mixdog:tool-activity-expansion'));
      }, expansion);
    }
    await p.act(({ core, ws } = window.rig) => {
      core.seed('A', 20, { tools: 2 });
      ws.open(ws.session('A'));
    });
    const found = {};
    for (const [label, stretch] of Object.entries(STRETCHES)) {
      const { came, frames } = await p.run(
        play,
        stretch.map(([at, act]) => [at, act.toString()]),
        { calls: CALLS, printed: PRINTED, folded: options.replyStyle === 'concise' }
      );
      assert.ok(frames > 200, `${label}: every frame is read (${frames})`);
      const [from, to] = CLOSES[label] ?? [0, 0];
      const other = came.filter((said) => Number.parseInt(said, 10) < from || Number.parseInt(said, 10) > to);
      if (other.length > 0) found[label] = other.slice(0, 6);
    }
    assert.deepEqual(found, {});
    assert.deepEqual(p.errors, []);
  });
}
