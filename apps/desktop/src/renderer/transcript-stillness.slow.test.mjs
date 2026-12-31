// What a reader sees of a conversation stands still unless they move it: from the frame that uncovers it, while older rows,
// its date and names, pictures and fonts come in late, and while they read above the end or fling through it. Every part
// of every row in view is read in every painted frame, in Chrome over the real workspace. The core's answers, the picture
// and the font come by frames of the page's virtual clock, so a busy machine changes nothing.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { wrapAgentMessage } from '../shared/core-src/runtime/shared/agent-message-envelope.mjs';
import { launchSwitchBrowser, openSwitchPage } from './test-support/session-switch-rig.mjs';

/** A move no one can see, under a CSS pixel on any screen. */
const DRIFT_PX = 0.5;
/** The frames the core takes to answer a request. */
const ANSWER_FRAMES = 6;
const BOT = 'sess_home_lead';
const FONT = readFileSync(
  new URL('../../node_modules/katex/dist/fonts/KaTeX_Typewriter-Regular.woff2', import.meta.url)
);

const PLACES = {
  PC: { width: 1180, height: 820 },
  phone: { width: 412, height: 870, phone: true, phoneApp: true },
};

const browsers = new Map();
const chrome = (dpr) => {
  if (!browsers.has(dpr)) browsers.set(dpr, launchSwitchBrowser({ virtualTime: true, dpr }));
  return browsers.get(dpr);
};
test.after(async () => {
  for (const browser of browsers.values()) await (await browser).close();
});

/** Runs in the page. `window.seen(stop, each)` reads what every painted frame shows until `stop(frame, still)` says so,
 *  `still` the frames in a row that showed the same; `each(at, frame)` acts at the start of each, and returns how far
 *  the reader scrolled the rows down by it. */
function installReader() {
  const PARTS = [
    '.mx-chat-day > span',
    '.transcript-day-divider > time',
    '.mx-chat-name',
    '.message-source',
    '.message-body',
    '.markdown > *',
    '.markdown-local-image',
    '.tool-header',
    '.turn-work-line',
  ].join();
  const shown = () =>
    [
      ...document.querySelectorAll('.persistent-pane-surface:not([data-retained]):not([data-preparing]) .transcript'),
    ].at(-1);
  /** The parts in view, by row and part: the edges of each that are in view, from the top of the page. */
  const read = () => {
    const view = shown();
    if (!view || view.style.visibility === 'hidden') return null;
    if (view.closest('.persistent-pane-surface').querySelector('.pane-surface-cover')) return null;
    const port = view.getBoundingClientRect();
    const floor = view.closest('.conversation').querySelector('.composer-region')?.getBoundingClientRect().top;
    const bottom = Math.min(port.bottom, floor ?? port.bottom);
    const parts = {};
    for (const row of view.querySelectorAll('.transcript-virtual-row')) {
      const box = row.getBoundingClientRect();
      if (box.height === 0 || box.bottom <= port.top || box.top >= bottom) continue;
      const counts = {};
      for (const part of row.querySelectorAll(PARTS)) {
        const kind = part.dataset.mdUnit ? `block ${part.dataset.mdUnit}` : (part.classList[0] ?? part.tagName);
        const nth = (counts[kind] ?? 0) + 1;
        counts[kind] = nth;
        const { top, bottom: end, height } = part.getBoundingClientRect();
        if (height === 0 || end <= port.top || top >= bottom) continue;
        parts[`${row.dataset.timelineKey} ${kind} ${nth}`] = {
          top: top >= port.top ? top : undefined,
          bottom: end <= bottom ? end : undefined,
        };
      }
    }
    return {
      session: view.dataset.sessionKey,
      parts,
      view: [port.top, bottom],
      over: view.scrollHeight - view.clientHeight,
    };
  };
  window.seen = (stop, each = () => {}) =>
    new Promise((done, fail) => {
      const frames = [];
      const probe = document.body.appendChild(document.createElement('div'));
      const start = performance.now();
      let same = 0;
      const tick = () => {
        let by = 0;
        try {
          by = each(frames.length, frames.at(-1)) || 0;
        } catch (error) {
          return void fail(error);
        }
        const at = performance.now() - start;
        const observer = new ResizeObserver(() => {
          observer.disconnect();
          const frame = { at, by, ...read() };
          const last = frames.at(-1);
          same =
            last && JSON.stringify([last.parts, last.over]) === JSON.stringify([frame.parts, frame.over])
              ? same + 1
              : 0;
          frames.push(frame);
          const ends = stop(frame, same);
          if (!ends && at < 30_000) return void requestAnimationFrame(tick);
          probe.remove();
          if (!ends) return fail(new Error(`it goes on after ${frames.length} frames, ${same} of them the same`));
          done(frames);
        });
        observer.observe(probe);
      };
      requestAnimationFrame(tick);
    });
  window.viewShown = shown;
  /** The core answers one request at a time, each so many frames after it is asked. Returns how many it has answered. */
  window.answering = (frames) => {
    let waits = 0;
    let answered = 0;
    window.rig.core.hold();
    return () => {
      const { core } = window.rig;
      waits = core.pendingCount() === 0 ? 0 : waits + 1;
      if (waits < frames) return answered;
      waits = 0;
      core.release(1);
      core.hold();
      answered += 1;
      return answered;
    };
  };
}

/** What moved between two frames but by the reader's own scroll, and what date or name went. After a press on a fold at
 *  `fold`, what stands under it goes down as it opens. */
function drifts(before, after, fold) {
  const faults = [];
  for (const [key, from] of Object.entries(before.parts)) {
    const to = after.parts[key];
    const stands = from.top + after.by;
    if (!to && /SPAN|TIME|mx-chat-name/.test(key) && stands >= after.view[0] && stands < Math.min(after.view[1], fold))
      faults.push({ key, px: 0 });
    for (const edge of ['top', 'bottom']) {
      if (from[edge] === undefined || to?.[edge] === undefined) continue;
      const px = to[edge] - from[edge] - after.by;
      if (Math.abs(px) > DRIFT_PX && !(px > 0 && from[edge] > fold)) faults.push({ key: `${key} ${edge}`, px });
    }
  }
  return faults;
}

/** Nothing shown moves in `frames` but by the reader's own hand, and none is covered. `folds`: by frame, where the fold
 *  pressed stands. */
function assertStands(t, frames, label, folds = []) {
  const faults = frames.slice(1).flatMap((frame, at) => {
    assert.ok(frame.parts, `${label}: frame ${at + 1} is covered`);
    return drifts(frames[at], frame, folds[at + 1] ?? Number.POSITIVE_INFINITY).map((fault) => ({
      at: at + 1,
      ...fault,
    }));
  });
  const most = faults.reduce((px, fault) => Math.max(px, Math.abs(fault.px)), 0);
  t.diagnostic(`${label}: ${frames.length} frames, moved ${most.toFixed(1)}px, ${faults.length} faults`);
  const told = faults.map(({ at, key, px }) => `frame ${at}: ${key} ${px ? `by ${px.toFixed(1)}px` : 'is gone'}`);
  assert.deepEqual(told.slice(0, 12), [], label);
}
/** The frames from the one that first shows `id`. */
function fromSight(t, frames, id, label) {
  const from = frames.findIndex((frame) => frame.session === id);
  assert.ok(from >= 0, `${label}: it is shown`);
  t.diagnostic(`${label}: first seen after ${Math.round(frames[from].at)}ms`);
  return frames.slice(from);
}

async function open(t, place) {
  const { phone } = PLACES[place];
  const held = [];
  const p = await openSwitchPage(await chrome(phone ? 2.6277 : 1), {
    ...PLACES[place],
    virtualTime: true,
    serve: (request) => request.url().endsWith('.woff2') && held.push(request) > 0,
  });
  t.after(async () => {
    const { errors } = p;
    await p.close();
    assert.deepEqual(errors, []);
  });
  await p.page.exposeFunction('fontComes', async () => {
    for (const request of held.splice(0))
      await request.respond({ contentType: 'font/woff2', headers: { 'access-control-allow-origin': '*' }, body: FONT });
  });
  await p.run(installReader);
  return p;
}

const DAY = 86_400_000;
/** Runs in the page: conversation `id`, whose newest 32 items are the end of one turn of today, `lines` long, that fill
 *  the view and little more. Above them, still to be read: turns of the day before, of the bot and of another one. */
function seedLate(id, bot, lines, day) {
  const { core } = window.rig;
  const now = Date.now();
  const said = (text) => [{ type: 'text', text }];
  const then = (n) => (n < 10 ? now - day : now);
  for (let n = 0; n < 14; n += 1) {
    core.record(id, `${id}-p${n}`, [
      { type: 'userMessage', id: `${id}-p${n}`, content: said(`Question ${n}`), meta: { at: then(n) } },
    ]);
    core.record(id, `${id}-a${n}`, [
      {
        type: 'agentMessage',
        id: `${id}-a${n}`,
        text: `Answer ${n}, in \`code\` as well. ${'It goes on for some lines. '.repeat(8)}\n\n![chart](C:/repo/${n}.png)`,
        meta: { at: then(n) },
      },
    ]);
  }
  core.wake(id);
  core.record(id, `${id}-first`, [
    bot
      ? { type: 'agentMessage', id: `${id}-first`, text: 'The first words held.', meta: { at: now } }
      : { type: 'userMessage', id: `${id}-first`, content: said('The first words held.'), meta: { at: now } },
  ]);
  for (let n = 0; n < 29; n += 1) core.tool(id, `${id}-call${n}`);
  core.record(id, `${id}-last`, [
    {
      type: 'agentMessage',
      id: `${id}-last`,
      text: `![late](C:/repo/late.png)\n\n![gone](C:/repo/gone.png)\n\n${'One more line.\n\n'.repeat(lines)}`,
      meta: { at: now },
    },
  ]);
  core.end(id, { at: now });
}

/** The window as tall as shows all but `hidden` px of the newest rows of `id`, a conversation like the one to be opened,
 *  while the page above them is not answered. */
async function fitTo(p, id, hidden) {
  const viewport = p.page.viewport();
  const over = await p.run(
    async (session, answers) => {
      const { core, ws } = window.rig;
      core.hold();
      ws.open(ws.session(session));
      core.release(1);
      core.hold();
      const frames = await window.seen((frame, still) => frame.session === session && still >= answers);
      core.release();
      return frames.at(-1).over;
    },
    id,
    ANSWER_FRAMES
  );
  assert.ok(over > hidden, 'the rows held fill the window');
  await p.act(() => window.rig.ws.open(window.rig.ws.session('A')));
  await p.page.setViewport({ ...viewport, height: viewport.height + over - hidden });
  await p.act(() => {});
}

/** Opens `id` cold and reads it until the pages above it, its picture and its font are in. */
const opening = (p, id) =>
  p.run(
    async (session, answers) => {
      const { core, ws } = window.rig;
      const answer = window.answering(answers);
      let since = 0;
      const frames = await window.seen(
        (frame, still) =>
          frame.session === session &&
          still >= 30 &&
          core.pendingCount() === 0 &&
          document.fonts.status === 'loaded' &&
          window.pictured &&
          window.fontLate,
        (at, frame) => {
          if (at === 0) ws.open(ws.session(session));
          answer();
          if (frame?.session === session) since += 1;
          if (since === 3 * answers) window.pictureComes();
          if (since < 4 * answers || document.fonts.status !== 'loading') return;
          window.fontLate = true;
          void window.fontComes();
        }
      );
      core.release();
      return frames;
    },
    id,
    ANSWER_FRAMES
  );

for (const place of Object.keys(PLACES))
  for (const [kind, id] of [
    ['a bot', BOT],
    ['a coding session', 'B'],
  ])
    test(`${place}: ${kind}'s conversation stands from the frame it is shown, older pages, dates, names, a picture and a font still to come`, async (t) => {
      const p = await open(t, place);
      const lateDesk = () => {
        window.pictured = false;
        const url = `data:image/svg+xml;utf8,${encodeURIComponent('<svg xmlns="http://www.w3.org/2000/svg" width="900" height="700"><rect width="900" height="700"/></svg>')}`;
        const come = new Promise((resolve) => {
          window.pictureComes = () => {
            window.pictured = true;
            resolve({ url });
          };
        });
        Object.assign(window.mixdogDesktop, {
          listProjects: async () => [{ path: 'C:/repo', name: 'repo' }],
          statProjectFile: async () => ({ size: 10, mtimeMs: 1 }),
          resolveLocalPaths: async (paths) =>
            paths.map((path) => ({
              absolutePath: path,
              dir: false,
              name: path,
              size: 10,
              projectPath: 'C:/repo',
              relPath: path.slice(8),
            })),
          previewProjectFile: async (_project, path) => {
            const picture = await come;
            if (path === 'gone.png') throw new Error('unsupported');
            return picture;
          },
        });
        const face = document.createElement('style');
        face.textContent =
          '@font-face { font-family: Late; src: url("/late.woff2"); font-display: block } .message-body code { font-family: Late, monospace !important; font-size: 19px !important }';
        document.head.append(face);
      };
      await p.run(lateDesk);
      // The first row held begins in the view: it is the one that takes its date and name from the rows above it.
      const bot = kind === 'a bot';
      const like = bot ? 'sess_home_like' : 'L';
      await p.run(() => window.rig.core.seed('A', 2));
      await p.run(seedLate, like, bot, 16, DAY);
      await p.run(seedLate, id, bot, 16, DAY);
      await fitTo(p, like, 12);
      const frames = await opening(p, id);
      const label = `${place}, ${kind}`;
      const seen = fromSight(t, frames, id, label);
      assert.ok(
        Object.keys(seen[0].parts).some((key) => key.includes(`${id}-first`)),
        'the first row held is in view'
      );
      assertStands(t, seen, label);
    });

/** Runs in the page: conversation `id`, whose newest 32 items are a turn of today that ends `lines` long, after `ended` the
 *  end of the turn before, whose reply is still to be read; `replies`: the bot's words begin it. The older turns are of
 *  `day` ms before. */
function seedTurn(id, day, lines, ended, replies) {
  const { core } = window.rig;
  const now = Date.now();
  const said = (text) => [{ type: 'text', text }];
  const reply = (key, text, at) => core.record(id, key, [{ type: 'agentMessage', id: key, text, meta: { at } }]);
  const ask = (key, at) =>
    core.record(id, key, [{ type: 'userMessage', id: key, content: said('Go on'), meta: { at } }]);
  for (let n = 0; n < 14; n += 1) {
    ask(`${id}-p${n}`, now - day);
    reply(`${id}-a${n}`, `Answer ${n}. ${'It goes on for some lines. '.repeat(8)}`, now - day);
  }
  if (ended)
    core.record(id, `${id}-ended`, [
      { type: 'turnEnd', id: `${id}-ended`, status: 'done', elapsedMs: 1200, finalAssistantId: `${id}-a13` },
    ]);
  core.wake(id);
  if (replies) reply(`${id}-first`, 'The first words held.', now);
  else ask(`${id}-first`, now);
  for (let n = 0; n < (ended ? 28 : 29); n += 1) core.tool(id, `${id}-call${n}`);
  reply(`${id}-last`, 'One more line.\n\n'.repeat(lines), now);
  core.end(id, { at: now });
}

for (const place of Object.keys(PLACES))
  for (const [kind, id, like] of [
    ['a bot', BOT, 'sess_home_like'],
    ['a coding session', 'B', 'L'],
  ]) {
    test(`${place}: ${kind}'s conversation followed at its end, whose rows begin with the end of a turn, stands as older rows come`, async (t) => {
      const p = await open(t, place);
      await p.run(() => window.rig.core.seed('A', 2));
      await p.run(seedTurn, like, DAY, 16, true, false);
      await p.run(seedTurn, id, DAY, 16, true, false);
      await fitTo(p, like, 4);
      const frames = await p.run(
        (session, answers) => {
          const { core, ws } = window.rig;
          const answer = window.answering(answers);
          return window.seen(
            (frame, still) => frame.session === session && still >= 30 && core.pendingCount() === 0,
            (at) => {
              if (at === 0) ws.open(ws.session(session));
              answer();
            }
          );
        },
        id,
        ANSWER_FRAMES
      );
      const label = `${place}, ${kind} from a turn's end`;
      const seen = fromSight(t, frames, id, label);
      assertStands(t, seen, label);
    });

    for (const ended of [false, true])
      test(`${place}: the first words of ${kind}'s conversation${ended ? ', under the end of a turn,' : ''} stand for a reader off its end as older rows bring their date and name`, async (t) => {
        const p = await open(t, place);
        await p.run(seedTurn, id, DAY, 60, ended, kind === 'a bot' && !ended);
        const frames = await p.run(
          (session, answers) => {
            const { core, ws } = window.rig;
            const answer = window.answering(answers);
            let since = 0;
            return window.seen(
              (frame, still) => frame.session === session && still >= 30 && since > 30 && core.pendingCount() === 0,
              (at, frame) => {
                if (at === 0) ws.open(ws.session(session));
                if (frame?.session === session) since += 1;
                // The page over them waits until the reader stands there.
                if (since === 0 || since > 4) answer();
                if (since !== 2) return 0;
                const view = window.viewShown();
                const from = view.scrollTop;
                window.rig.nudge('pane-1', -from);
                return from - view.scrollTop;
              }
            );
          },
          id,
          ANSWER_FRAMES
        );
        const label = `${place}, ${kind}'s first words${ended ? ` under an end` : ''}`;
        const seen = fromSight(t, frames, id, label);
        assertStands(t, seen, label);
      });
  }

test("a short conversation the phone shows from its store stands as the PC's own state comes, whole", async (t) => {
  for (const id of [BOT, 'B']) {
    const seed = (session) => window.rig.core.seed(session, 1);
    const before = await open(t, 'phone');
    await before.act(seed, id);
    await before.act((session) => window.rig.ws.open(window.rig.ws.session(session)), id);
    const items = await before.run((session) => JSON.stringify(window.rig.store.get(session).items), id);
    const p = await open(t, 'phone');
    await p.run(seed, id);
    const frames = await p.run(
      (session, stored, answers) => {
        const { core, store, ws } = window.rig;
        const snapshot = {
          sessionId: session,
          items: JSON.parse(stored),
          transcriptPreview: true,
          transcriptStored: true,
          transcriptHistory: 'older',
          transcriptHasOlder: true,
        };
        store.apply({ sessionId: session, snapshot, frameSource: 'replay' });
        const answer = window.answering(answers);
        let answered = 0;
        return window.seen(
          (frame, still) => frame.session === session && still >= 30 && answered > 0 && core.pendingCount() === 0,
          (at) => {
            if (at === 0) ws.open(ws.session(session));
            answered = answer();
          }
        );
      },
      id,
      items,
      ANSWER_FRAMES
    );
    const seen = fromSight(t, frames, id, `stored, ${id}`);
    assert.equal(seen[0].over, 0, 'its rows do not fill the view');
    assertStands(t, seen, `stored, ${id}`);
  }
});

/** Another bot's message as it is stored, `{}` in its words' place. */
const SCOUT_SAYS = wrapAgentMessage('{}', { name: 'Scout', agentId: 'scout' });
/** Runs in the page: a long conversation over several days, of prompts, calls (folded in a coding one) and replies, in a
 *  bot's chat messages of another bot (`scoutSays`) and a routine's folded instructions as well, and a turn begun in it. */
function seedLong(id, scoutSays, day) {
  const { core } = window.rig;
  const now = Date.now();
  const words = (n) => 'It goes on for some lines, each as wide as the next one is. '.repeat(1 + ((n * 7) % 9));
  for (let n = 0; n < 90; n += 1) {
    const meta = { at: now - Math.floor((90 - n) / 7) * day - (90 - n) * 60_000 };
    const others = [
      {},
      { details: { fromAgent: 'scout', fromSession: 'sess_home_scout', fromName: 'Scout' } },
      { details: { routineTrigger: { kind: 'schedule', name: 'Morning' } } },
    ];
    const other = scoutSays ? others[n % 3] : {};
    const said = `Question ${n}. ${words(n)}`;
    const content = [{ type: 'text', text: other.details?.fromAgent ? scoutSays.replace('{}', said) : said }];
    core.record(id, `${id}-p${n}`, [{ type: 'userMessage', id: `${id}-p${n}`, content, ...other, meta }]);
    for (let call = 0; call < n % 4; call += 1) core.tool(id, `${id}-c${n}.${call}`);
    const code = n % 3 ? '' : '\n\n```ts\nconst one = 1;\nconst two = 2;\n```\n\nAnd after it.';
    core.record(id, `${id}-a${n}`, [
      { type: 'agentMessage', id: `${id}-a${n}`, text: `Answer ${n}. ${words(n + 3)}${code}`, meta },
    ]);
  }
  core.prompt(id, { id: `${id}-now`, text: 'Go on', at: now });
  core.runtime(id, { spinner: { active: true, startedAt: now, mode: 'responding' } });
}
const streams = (id) => window.rig.core.stream(id, 'A few more words of the reply come in here and go on a little. ');

for (const [kind, id, fold] of [
  ['a bot', BOT, '.mx-routine-trigger .mx-routine-more'],
  ['a coding session', 'B', '[data-tag="TurnWork"] button'],
]) {
  for (const place of Object.keys(PLACES))
    test(`${place}: what a reader above the end of ${kind}'s conversation reads stands while a reply streams, older rows come and a fold opens`, async (t) => {
      const p = await open(t, place);
      await p.act(seedLong, id, kind === 'a bot' ? SCOUT_SAYS : '', DAY);
      await p.act((session) => window.rig.ws.open(window.rig.ws.session(session)), id);
      const { frames, folds, pages } = await p.run(
        async (session, button, stream, answers) => {
          const { core, nudge } = window.rig;
          const says = new Function(`return (${stream})`)();
          const answer = window.answering(answers);
          const folds = [];
          let pages = 0;
          let pressed = null;
          const frames = await window.seen(
            (_frame, still) => still >= 30 && pages > 0 && core.pendingCount() === 0 && folds.length > 120,
            (at) => {
              const view = window.viewShown();
              const port = view.getBoundingClientRect();
              // Near the oldest rows held, where the page over them is asked for, and on to a fold there.
              if (at === 0) nudge('pane-1', 300 - view.scrollTop);
              if (at === 2) {
                pressed = [...view.querySelectorAll(button)].find((one) => one.getBoundingClientRect().top > port.top);
                const from = view.scrollTop;
                nudge('pane-1', pressed.getBoundingClientRect().top - port.top - 260);
                return from - view.scrollTop;
              }
              if (at % 3 === 0 && at < 120) says(session);
              if (at === 120) core.reply(session);
              pages = answer();
              if (at === 24) pressed.click();
              folds[at] = at < 24 ? null : pressed.getBoundingClientRect().bottom;
              return 0;
            }
          );
          core.release();
          return { frames: frames.slice(1), folds: folds.slice(1), pages };
        },
        id,
        fold,
        streams.toString(),
        ANSWER_FRAMES
      );
      assert.ok(pages > 0, 'older rows came');
      assertStands(t, frames, `${place}, reading ${kind}`, folds);
    });

  test(`phone: a fling through ${kind}'s conversation goes as the finger sent it while the keyboard comes, a reply streams and older rows come`, async (t) => {
    const p = await open(t, 'phone');
    await p.act(seedLong, id, kind === 'a bot' ? SCOUT_SAYS : '', DAY);
    await p.act((session) => window.rig.ws.open(window.rig.ws.session(session)), id);
    const { frames, pages } = await p.run(
      async (session, stream, answers) => {
        const { core, nudge } = window.rig;
        const says = new Function(`return (${stream})`)();
        const answer = window.answering(answers);
        const visual = Object.assign(new EventTarget(), {
          width: innerWidth,
          height: innerHeight,
          offsetLeft: 0,
          offsetTop: 0,
          scale: 1,
        });
        Object.defineProperty(window, 'visualViewport', { configurable: true, value: visual });
        window.rig.phoneViewport();
        const target = window.viewShown();
        const finger = (type, y) => {
          const touch = new Touch({ identifier: 1, target, clientX: 200, clientY: y });
          const touches = type === 'touchend' ? [] : [touch];
          const init = { bubbles: true, cancelable: true, touches, targetTouches: touches, changedTouches: [touch] };
          target.dispatchEvent(new TouchEvent(type, init));
        };
        let y = 200;
        let speed = 40;
        let pages = 0;
        const frames = await window.seen(
          (_frame, still) => still >= 30 && core.pendingCount() === 0,
          (at) => {
            const view = window.viewShown();
            // So far under the oldest rows held that the page over them is asked for on the way.
            if (at === 0) nudge('pane-1', 2400 - view.scrollTop);
            pages = answer();
            if (at < 2) return 0;
            at -= 2;
            if (at % 3 === 0 && at < 90) says(session);
            if (at > 12 && at <= 28) {
              visual.height -= 20;
              visual.dispatchEvent(new Event('resize'));
            }
            if (at === 0) return finger('touchstart', y);
            if (at <= 8) {
              y += speed;
              finger('touchmove', y);
            }
            if (at === 9) finger('touchend', y);
            // Slower from frame to frame, as a browser's own fling is, until it stands.
            if (at > 8) speed *= 0.985;
            if (speed < 1) return 0;
            const top = view.scrollTop;
            view.scrollTop = top - speed;
            return top - view.scrollTop;
          }
        );
        core.release();
        return { frames: frames.slice(1), pages };
      },
      id,
      streams.toString(),
      ANSWER_FRAMES
    );
    const way = frames.reduce((px, { by }) => px + by, 0);
    assert.ok(pages > 0 && way > 1500, `${pages} pages came over ${Math.round(way)}px`);
    assertStands(t, frames, `phone, a fling through ${kind}`);
  });
}
