import assert from 'node:assert/strict';
import test from 'node:test';
import { paneFrames, seededKeys } from './test-support/session-switch-rig.mjs';
import {
  COLD,
  assertAtEnd,
  assertHandover,
  assertPainted,
  assertRowsOf,
  assertRowsStayPut,
  assertStill,
  describe,
  leftLongSession,
  longKeys,
  one,
  open,
  readAroundAsked,
  rig,
  switchTo,
} from './test-support/session-switch-transcript.mjs';

// ───────────────────────────── a session shown for the first time ─────────────────────────────

test('a session opened from New Task: the draft stays as it was until the session is shown at its end, and nothing moves while older pages arrive', async (t) => {
  const p = await rig(t);
  await p.run(() => window.rig.core.seed('A', 300, { tools: 1 }));
  const draft = await one(p);
  assert.equal(draft.session, 'new-task');
  const frames = await switchTo(p, 'A');
  const arrived = assertHandover(frames, draft, 'A', 'first open');
  assert.ok(arrived >= 2, 'the draft is shown while the session is read');
  const rested = frames.at(-1);
  assert.ok(Math.abs(rested.gap) <= 1, 'it opens on the latest row');
  assert.equal(rested.last.key, 'A:A-r300');
  for (const view of frames.slice(arrived)) assertRowsOf(view, longKeys, 'first open');
  assert.deepEqual([rested.viewport.left, rested.viewport.width], [draft.viewport.left, draft.viewport.width]);
  assert.deepEqual([rested.composer.left, rested.composer.width], [draft.composer.left, draft.composer.width]);
});

test('back to New Task from a session: the draft is shown in the frame of the switch, with no row of the session it left', async (t) => {
  const p = await rig(t);
  await p.act(() => {
    window.rig.core.seed('A', 40, { tools: 1 });
    window.rig.ws.open(window.rig.ws.session('A'));
  });
  const shown = await one(p);
  const back = paneFrames(await p.frames(({ ws }) => ws.open(ws.draft()), { count: 8 }));
  for (const [index, view] of back.entries()) {
    assert.equal(view.session, 'new-task', `frame ${index + 1}`);
    assert.ok(!view.cover && !view.hidden, `frame ${index + 1}: a draft has nothing to load`);
    assert.deepEqual(view.mounted, [], `frame ${index + 1}: no row of the session it left`);
  }
  const again = paneFrames(await p.frames(open('A'), { count: 8 }));
  assertStill(again, shown, 'back to the session');
});

// ───────────────────────────── row sizes learned as a session is shown ─────────────────────────────

/** Every frame that shows the session `to` paints its end: `last` is the last row, on the dock where it rests. */
function assertEndOnDock(frames, to, last, label) {
  const rested = frames.at(-1);
  assert.equal(rested.last?.key, last, `${label}: at rest (${describe(rested)})`);
  const shown = frames.filter((view) => view.session === to && view.shown !== null);
  assert.ok(shown.length > 1, `${label}: ${to} is shown`);
  for (const [index, view] of shown.entries()) {
    assert.equal(
      view.last?.key,
      last,
      `${label}: shown frame ${index + 1} ends on ${view.last?.key} (${describe(view)})`
    );
    assert.equal(
      view.last.bottom,
      rested.last.bottom,
      `${label}: shown frame ${index + 1} leaves a gap under the last row`
    );
  }
}

test('a session opened for the first time, its rows teaching the list their sizes: every frame shows its last row on the dock', async (t) => {
  const p = await rig(t);
  await p.run(() => window.rig.core.seed('A', 300, { tools: 1 }));
  const frames = paneFrames(await p.frames(open('A'), { count: 12 }));
  assertEndOnDock(frames, 'A', 'A:A-r300', 'first open');
});

test('back to a session after one whose cards taught the list other sizes: every frame shows its last row on the dock', async (t) => {
  const p = await rig(t);
  await p.run(() => {
    const { core } = window.rig;
    core.seed('A', 40, {
      tools: 1,
      writes: { 38: ['src/app.ts'], 39: ['src/page.html'], 40: ['src/app.ts', 'src/page.html'] },
    });
    core.seed('B', 20, { tools: 1, writes: { 19: ['src/b.ts'], 20: ['site/index.html'] } });
    core.changes('A-u38', ['src/app.ts']);
    core.changes('A-u40', ['src/app.ts', 'src/page.html']);
    core.changes('B-u19', ['src/b.ts']);
  });
  // Each visit's change cards answer a few frames after it is shown.
  const visit = async (id) => {
    await p.run(() => window.rig.core.holdReads());
    return paneFrames(await p.frames(open(id), { count: 20, at: { 14: ({ core }) => core.answerReads() } }));
  };
  await visit('A');
  await visit('B');
  assertEndOnDock(await visit('A'), 'A', 'A:A-r40', 'back to A');
});

// ───────────────────────────── a return ─────────────────────────────

test('phone: returning while a reply grows restores the row and offset from the first frame after redelivery', async (t) => {
  const p = await rig(t, { width: 360, height: 800, phone: true });
  await p.act(() => {
    const { core, ws } = window.rig;
    core.seed('A', 300, { tools: 1 });
    core.prompt('A');
    core.stream('A', 'First line. '.repeat(36));
    core.seed('B', 12);
    ws.open(ws.session('A'));
  });
  await p.run(() => window.rig.wheel('pane-1', -3000));
  const left = await one(p);
  assert.ok(left.first && !left.following && left.gap > 0, `reading above the end: ${describe(left)}`);
  await p.act(() => window.rig.ws.open(window.rig.ws.session('B')));
  assert.deepEqual(await p.run(() => window.rig.core.followed()), ['B']);
  await p.run(() => {
    window.rig.core.hold();
    window.rig.core.stream('A', 'More. '.repeat(70));
  });
  const frames = paneFrames(await p.frames(open('A'), { at: { 8: ({ core }) => core.release() } }));
  const arrived = frames.findIndex((view) => view.session === 'A' && view.shown !== null);
  assert.ok(arrived >= 0, 'the session is shown again');
  for (const view of frames.slice(arrived)) {
    assert.equal(view.first?.key, left.first.key, `back on the same row: ${describe(view)}`);
    assert.ok(Math.abs(view.first.offset - left.first.offset) <= 1, `left at ${left.first.offset}: ${describe(view)}`);
    assert.equal(view.following, false, `still reading: ${describe(view)}`);
  }
  for (const view of frames.slice(0, arrived)) assert.equal(view.session, 'A', 'loading A is not a new task');
});

test('phone: a notification opens the latest reply instead of restoring the saved row on delayed redelivery', async (t) => {
  const p = await rig(t, { width: 360, height: 800, phone: true });
  const left = await leftLongSession(p, { scroll: -3000 });
  assert.ok(left.first && !left.following && left.gap > 0, `reading above the end: ${describe(left)}`);
  assert.deepEqual(await p.run(() => window.rig.core.followed()), ['B']);
  await p.run(() => {
    const { core, ws } = window.rig;
    core.seed('A', 40, { tools: 1 });
    core.hold();
    ws.open(ws.session('A'));
    window.dispatchEvent(new CustomEvent('mixdog:notification-jump-latest', { detail: 'A' }));
  });
  const frames = paneFrames(await p.frames(({ core }) => core.release()));
  const arrived = frames.findIndex((view) => view.session === 'A' && view.shown !== null);
  assert.ok(arrived >= 0, 'the notification session is shown');
  assertAtEnd(frames.slice(arrived), 'A:A-r340', 'notification return');
  assert.equal(await readAroundAsked(p, 'A'), false, 'the notification supersedes the saved history read');
});

for (const scroll of [0, -3000]) {
  const place = scroll ? 'read from above' : 'at its end';
  test(`back to a session the pane kept, ${place}: the frame of the switch shows it where its reader was`, async (t) => {
    const p = await rig(t);
    const left = await leftLongSession(p, { scroll });
    assert.equal(left.following, !scroll);
    const frames = paneFrames(await p.frames(open('A'), { count: 12 }));
    assertStill(frames, left, 'kept session');
    for (const view of frames) assertRowsOf(view, longKeys, 'kept session');
    assert.equal(await p.run(() => window.rig.core.resumes('A')), 1, 'a session the pane keeps stays followed');
  });

  test(`back to a session the pane let go, ${place}: the pane shows what it showed until the session is read, then its end, followed`, async (t) => {
    const p = await rig(t);
    await leftLongSession(p, { scroll, after: COLD });
    assert.deepEqual(await p.run(() => window.rig.core.followed().sort()), ['B', 'C', 'D'], 'A is no longer followed');
    const before = await one(p);
    const frames = await switchTo(p, 'A');
    const arrived = assertHandover(frames, before, 'A', 'session let go');
    assert.ok(arrived >= 2, 'the session is read again before it is shown');
    assertAtEnd(frames.slice(arrived), 'A:A-r300', 'session let go');
    for (const view of frames.slice(arrived)) assertRowsOf(view, longKeys, 'session let go');
    assert.ok(!(await readAroundAsked(p, 'A')), 'no read around the place the reader left is asked');
    assert.equal(await p.run(() => window.rig.core.resumes('A')), 2);
  });

  test(`back to a session whose kept state was dropped, ${place}: no cover, and its end, followed`, async (t) => {
    const p = await rig(t);
    await leftLongSession(p, { scroll, after: COLD });
    await p.run(() => window.rig.store.evictInactive());
    assert.equal(await p.run(() => window.rig.store.get('A')), null, 'nothing is held of A');
    const before = await one(p);
    const frames = await switchTo(p, 'A');
    const arrived = assertHandover(frames, before, 'A', 'dropped session');
    assertAtEnd(frames.slice(arrived), 'A:A-r300', 'dropped session');
  });
}

/** The pane has one tab: each opened session takes the place of the one before. A, read from `scroll` above its end,
 *  then B; `left`: A as it was left. */
async function leftReplacedSession(p, scroll) {
  await p.act(() => {
    window.rig.core.seed('A', 300, { tools: 1 });
    window.rig.ws.replace(window.rig.ws.session('A'));
  });
  if (scroll) await p.run((by) => window.rig.wheel('pane-1', by), scroll);
  const left = await one(p);
  await p.act(() => {
    window.rig.core.seed('B', 12);
    window.rig.ws.replace(window.rig.ws.session('B'));
  });
  return left;
}
const replaceWithA = ({ ws }) => ws.replace(ws.session('A'));

test('back to a session another took the tab of, left at its end: the frame of the switch shows it as it was left', async (t) => {
  const p = await rig(t);
  const left = await leftReplacedSession(p, 0);
  const frames = paneFrames(await p.frames(replaceWithA, { count: 12 }));
  assertStill(frames, left, 'replaced session');
  assertAtEnd(frames, 'A:A-r300', 'replaced session');
  assert.equal(await p.run(() => window.rig.core.resumes('A')), 1, 'it stayed followed');
});

test('back to a session another took the tab of, read from above: it was let go, and is entered at its end, followed', async (t) => {
  const p = await rig(t);
  await leftReplacedSession(p, -3000);
  assert.deepEqual(await p.run(() => window.rig.core.followed()), ['B'], 'A is no longer followed');
  const before = await one(p);
  const frames = paneFrames(await p.frames(replaceWithA));
  const arrived = assertHandover(frames, before, 'A', 'replaced, read from above');
  assertAtEnd(frames.slice(arrived), 'A:A-r300', 'replaced, read from above');
});

test('a conversation the pane keeps mounted: the scroll made just before leaving is the place it shows when it is shown again', async (t) => {
  const p = await rig(t);
  await p.act(() => {
    window.rig.core.seed('A', 300, { tools: 1 });
    window.rig.core.seed('B', 12);
    window.rig.ws.open(window.rig.ws.session('A'));
  });
  await p.run(() => window.rig.wheel('pane-1', -3000));
  const earlier = await one(p);
  // A last notch and the switch in one task: no scroll event, no frame and no report lies between them.
  await p.act(() => {
    window.rig.jump('pane-1', document.querySelector('.transcript').scrollTop - 700);
    window.rig.ws.open(window.rig.ws.session('B'));
  });
  assert.equal((await one(p)).session, 'B');
  const frames = paneFrames(await p.frames(open('A'), { count: 12 }));
  assertPainted(frames, 'kept, last scroll');
  const moved = new Map(
    earlier.shown.map((entry) => entry.split('@')).map(([key, offset]) => [key, Number(offset) + 700])
  );
  for (const view of frames) {
    assert.equal(view.session, 'A', `the kept session is shown from the frame of the switch (${describe(view)})`);
    assert.equal(view.following, false, 'its reader is off the end');
    const shared = view.shown.map((entry) => entry.split('@')).filter(([key]) => moved.has(key));
    assert.ok(shared.length > 0, `rows that were on screen before the last scroll are on screen (${describe(view)})`);
    for (const [key, offset] of shared) assert.equal(Number(offset), moved.get(key), `${key} is 700px lower`);
  }
  assert.equal(await p.run(() => window.rig.core.resumes('A')), 1, 'a session the pane keeps stays followed');
});

// Rows above the view are measured again at the new size once shown: the end is kept, and the rows on screen move by
// no more than the scroll offset's whole-pixel rounding of that change (the view reads their offsets to 0.1 px).
test('back to a conversation the pane keeps: its rows are the ones it was left with, none mounts by the first frame, and the one it hides is not laid out', async (t) => {
  const p = await rig(t);
  await p.act(() => {
    for (const id of ['A', 'B']) window.rig.core.seed(id, 40, { tools: 2, long: true });
    window.rig.ws.open(window.rig.ws.session('A'));
  });
  await p.act(() => window.rig.ws.open(window.rig.ws.session('B')));
  const work = await p.run(async () => {
    const list = () =>
      [...document.querySelectorAll('.conversation-persistent-surface')].find((host) =>
        host.querySelector('[data-session-key$="A"]')
      );
    const rows = () => [...(list()?.querySelectorAll('.transcript-virtual-row') ?? [])];
    const left = rows();
    const measured = new Set();
    const mounted = new Set();
    const watch = (owner, name) => {
      const native = Object.getOwnPropertyDescriptor(owner, name);
      const read = function (...args) {
        if (this.closest?.('[data-retained]')) measured.add(`${name} of ${this.className || this.tagName}`);
        return (native.get ?? native.value).apply(this, args);
      };
      Object.defineProperty(owner, name, native.get ? { ...native, get: read } : { ...native, value: read });
      return () => Object.defineProperty(owner, name, native);
    };
    const restore = [
      watch(Element.prototype, 'getBoundingClientRect'),
      watch(Element.prototype, 'scrollHeight'),
      watch(Element.prototype, 'clientHeight'),
      watch(HTMLElement.prototype, 'offsetHeight'),
    ];
    const observer = new MutationObserver((records) => {
      for (const record of records)
        for (const node of record.addedNodes) {
          if (!(node instanceof Element)) continue;
          for (const row of [node, ...node.querySelectorAll('*')])
            if (row.classList.contains('transcript-virtual-row')) mounted.add(row.dataset.timelineKey);
        }
    });
    observer.observe(document.body, { childList: true, subtree: true });
    window.rig.ws.open(window.rig.ws.session('A'));
    for (let frame = 0; frame < 4; frame += 1) await new Promise((resolve) => requestAnimationFrame(resolve));
    observer.disconnect();
    for (const undo of restore) undo();
    return {
      left: left.length,
      kept: rows().filter((row) => left.includes(row)).length,
      mounted: [...mounted],
      measured: [...measured],
    };
  });
  assert.ok(work.left > 0, 'the conversation it hides keeps its rows');
  assert.deepEqual(work.mounted, [], 'no row mounts');
  assert.equal(work.kept, work.left, 'the rows are the ones it was left with');
  assert.deepEqual(work.measured, [], 'nothing of the conversation it hides is measured');
});

test('a long reply left at its end and opened again at its record, as a search hit does: every frame that shows it has its blocks in view drawn', async (t) => {
  const p = await rig(t);
  await p.act(() => {
    window.rig.core.seed('A', 4);
    window.rig.core.seed('B', 4);
    window.rig.core.prompt('A');
    window.rig.core.reply('A', {
      body: Array.from({ length: 90 }, (_, n) => `Paragraph ${n} ${'of a long settled reply '.repeat(14)}`).join('\n\n'),
    });
    window.rig.core.end('A');
    window.rig.ws.open(window.rig.ws.session('A'));
  });
  for (let round = 0; round < 6; round += 1) await p.act(() => {});
  const parked = await p.run(() => document.querySelectorAll('.transcript [data-md-parked]').length);
  assert.ok(parked > 0, 'the blocks far above the end are parked');
  await p.act(() => window.rig.ws.open(window.rig.ws.session('B')));
  // Opened between frames, as by a key: each frame is read as it is about to paint.
  const [view] = await p.act(() => {
    window.rig.watchParked();
    window.rig.openAt('A', 'A-r5');
  });
  const seen = await p.run(() => window.rig.parkedSeen());
  assert.equal(view.session, 'A');
  assert.ok(seen.shown > 0, 'frames that show it were read');
  assert.deepEqual(seen.blank, [], 'no frame shows a block it does not draw');
});

test('the chat text size changed while away, the reader above the end: the return is the end, followed, its rows on screen kept as rows above are measured again', async (t) => {
  const p = await rig(t);
  await leftLongSession(p, { scroll: -3000, after: COLD });
  await p.act(() => window.rig.setTextSize('large'));
  const before = await one(p);
  const frames = await switchTo(p, 'A');
  const arrived = frames.findIndex((view) => view.session === 'A' && view.shown !== null);
  assert.ok(arrived >= 0, 'A is shown');
  for (const view of frames.slice(0, arrived)) {
    // Until A's lane is read the conversation is covered whole; then its own composer takes input under the cover.
    const held =
      view.shown !== null
        ? view.session === before.session
        : view.session === 'A'
          ? view.composerUsable
          : view.laneCover || view.session === before.session;
    assert.ok(held, `before A: ${describe(view)} lane:${view.laneCover} composer:${view.composerUsable}`);
  }
  assertAtEnd(frames.slice(arrived), 'A:A-r300', 'text size');
  const shown = frames[arrived];
  const keys = (view) => view.shown.map((entry) => entry.split('@')[0]);
  t.diagnostic(
    frames
      .slice(arrived)
      .map(
        (view, at) =>
          `frame ${arrived + at + 1}: rows ${view.height}, top ${view.top}, ${view.first.key}@${view.first.offset}`
      )
      .join('; ')
  );
  for (const [at, view] of frames.slice(arrived).entries()) {
    const label = `text size, frame ${arrived + at + 1}`;
    assert.deepEqual(keys(view), keys(shown), `${label}: the same rows on screen`);
    for (const [key, offset] of Object.entries(view.offsets)) {
      assert.ok(
        Math.abs(offset - shown.offsets[key]) < 0.5,
        `${label}: ${key} at ${offset}, shown at ${shown.offsets[key]}`
      );
    }
  }
});

test('a kept session whose pane narrowed while away: every frame of the return shows the reader on the row it left, where it left it', async (t) => {
  const p = await rig(t, { width: 1456, height: 792 });
  await p.act(() => {
    window.rig.panelShown(false);
    window.rig.dock();
    window.rig.core.seed('A', 40, { tools: 1, rich: true });
    window.rig.core.seed('B', 12);
    window.rig.ws.open(window.rig.ws.session('A'));
  });
  // Read a little above the end.
  await p.run(() => window.rig.wheel('pane-1', -400));
  const left = await one(p);
  assert.equal(left.following, false, 'the reader is off the end');
  await p.act(() => window.rig.ws.open(window.rig.ws.session('B')));
  // The side dock opens while A is away: A's rows were measured at another width, and are laid out at this one only as
  // the list shows them again.
  await p.act(() => window.rig.openDock(true));
  const frames = await switchTo(p, 'A');
  const arrived = frames.findIndex((view) => view.session === 'A' && view.shown !== null);
  const anchor = left.first.key;
  t.diagnostic(
    `left ${anchor}@${left.offsets[anchor]}; ${frames
      .slice(arrived)
      .map(
        (view, at) =>
          `frame ${arrived + at + 1}: ${anchor}@${view.offsets[anchor]} ${describe(view)} following ${view.following}`
      )
      .join('; ')}`
  );
  assert.ok(arrived >= 0, 'A is shown');
  for (const [at, view] of frames.slice(arrived).entries()) {
    assert.ok(
      Math.abs(view.offsets[anchor] - left.offsets[anchor]) < 0.5,
      `frame ${arrived + at + 1}: ${anchor} at ${view.offsets[anchor]}, left at ${left.offsets[anchor]}`
    );
  }
});

test('row sizes learned at another text size, then the size set back: the return is the end, followed, and it stays', async (t) => {
  const p = await rig(t);
  await leftLongSession(p, { scroll: -3000, after: COLD });
  // Sessions read at the large size teach the list sizes that are not those of the rows the reader comes back to.
  await p.act(() => window.rig.setTextSize('large'));
  for (const id of ['E', 'F']) {
    await p.act((session) => {
      window.rig.core.seed(session, 60, { tools: 1 });
      window.rig.ws.open(window.rig.ws.session(session));
    }, id);
    await p.run(() => window.rig.wheel('pane-1', -2000));
  }
  await p.act(() => window.rig.setTextSize('default'));
  const before = await one(p);
  const frames = await switchTo(p, 'A');
  const arrived = assertHandover(frames, before, 'A', 'sizes learned elsewhere');
  assertAtEnd(frames.slice(arrived), 'A:A-r300', 'sizes learned elsewhere');
});

test('a kept session at another text size: the frame of the switch shows the reader on the row it was on', async (t) => {
  const p = await rig(t);
  const left = await leftLongSession(p, { scroll: -3000 });
  await p.act(() => window.rig.setTextSize('large'));
  const before = await one(p);
  const frames = paneFrames(await p.frames(open('A'), { count: 12 }));
  const arrived = assertHandover(frames, before, 'A', 'text size, kept');
  for (const view of frames.slice(arrived)) {
    assert.equal(view.first.key, left.first.key);
    // Rows at the large size have fractional heights: the row is put back within a pixel of where it stood.
    assert.ok(Math.abs(view.first.offset - left.first.offset) <= 1, `its offset (${describe(view)})`);
  }
});

// ───────────────────────────── what changed while the session was not shown ─────────────────────────────

/** Session S (`turns` turns, short enough to be held whole) shown and at rest, then other sessions opened. */
async function leftSession(p, { turns = 30, scroll = 0, before = null, after = ['B'] } = {}) {
  await p.act((count) => {
    window.rig.core.seed('S', count, { tools: 1 });
    window.rig.ws.open(window.rig.ws.session('S'));
  }, turns);
  if (before) await p.act(before);
  if (scroll) await p.run((by) => window.rig.wheel('pane-1', by), scroll);
  const left = await one(p);
  for (const id of after) {
    await p.act((session) => {
      window.rig.core.seed(session, 12);
      window.rig.ws.open(window.rig.ws.session(session));
    }, id);
  }
  return left;
}

for (const after of [['B'], COLD]) {
  const kept = after.length === 1 ? 'kept' : 'let go';
  test(`turns ran while away (session ${kept}), the reader at the end: the first frame of the session is its new end, never the old one`, async (t) => {
    const p = await rig(t);
    const left = await leftSession(p, { after });
    await p.run(() => window.rig.core.seed('S', 3, { tools: 1 }));
    const before = await one(p);
    const frames = await switchTo(p, 'S');
    const arrived = assertHandover(frames, before, 'S', 'new end');
    for (const view of frames.slice(arrived)) {
      assert.equal(view.last.key, 'S:S-r33', 'the newest reply is the last row');
      assert.ok(Math.abs(view.gap) <= 1, `on the end (off by ${view.gap})`);
      assertRowsOf(view, seededKeys('S', 33, { tools: 1 }), 'new end');
    }
    assert.notDeepEqual(frames.at(-1).shown, left.shown);
  });

  test(`a turn started while away and still runs (session ${kept}): the session's first frame is the running end, with no gap under it`, async (t) => {
    const p = await rig(t);
    await leftSession(p, { after });
    await p.run(() => {
      const { core } = window.rig;
      core.prompt('S');
      core.tool('S', 'S-t31.0');
      core.reply('S', { storedId: 'S-n31.0', body: 'A short note between two tool calls.' });
      core.tool('S', 'S-t31.1');
      core.reply('S', { storedId: 'S-n31.1', body: 'Another note, before the next call.' });
      core.tool('S', 'S-t31.2');
      core.reply('S', { storedId: 'S-n31.2', body: 'A third note.' });
    });
    const before = await one(p);
    const frames = await switchTo(p, 'S');
    const arrived = assertHandover(frames, before, 'S', 'running on return');
    for (const view of frames.slice(arrived)) {
      assert.ok(view.busy, 'the turn reads as running');
      assert.ok(Math.abs(view.gap) <= 1, `on the end (off by ${view.gap})`);
      assert.ok(
        view.shown.some((entry) => entry.startsWith('S:S-n31.2@')),
        'the rows that ran while away are shown'
      );
    }
  });
}

test('turns ran while away (session kept), the reader scrolled up: the rows on screen stand where they were, the new ones below', async (t) => {
  const p = await rig(t);
  const left = await leftSession(p, { scroll: -2500, after: ['B'] });
  await p.run(() => window.rig.core.seed('S', 3, { tools: 1 }));
  const before = await one(p);
  const frames = await switchTo(p, 'S');
  const arrived = assertHandover(frames, before, 'S', 'rows while away', left);
  for (const view of frames.slice(arrived)) assertRowsOf(view, seededKeys('S', 33, { tools: 1 }), 'rows while away');
  assert.ok(frames.at(-1).height > left.height, 'the turns that ran are in the list');
});

test('more turns ran while away than the tail holds, the reader scrolled up: the return is the new end, followed', async (t) => {
  const p = await rig(t);
  await leftSession(p, { scroll: -2500, after: COLD });
  await p.run(() => window.rig.core.seed('S', 20, { tools: 1 }));
  const before = await one(p);
  const frames = await switchTo(p, 'S');
  const arrived = assertHandover(frames, before, 'S', 'a tail longer than held');
  assertAtEnd(frames.slice(arrived), 'S:S-r50', 'a tail longer than held');
  for (const view of frames.slice(arrived))
    assertRowsOf(view, seededKeys('S', 50, { tools: 1 }), 'a tail longer than held');
});

test('a reply streaming when the session was left and finished while away: one reply row under the key it streamed with, then its end', async (t) => {
  const p = await rig(t);
  const left = await leftSession(p, {
    before: () => {
      window.rig.core.prompt('S');
      window.rig.core.stream('S', 'The first line of the reply.\nThe second line of it.\n');
    },
  });
  assert.ok(left.busy && left.liveBand, 'the turn was running when the session was left');
  await p.run(() => {
    window.rig.core.stream('S', 'A third line, written while away.\n');
    window.rig.core.reply('S');
    window.rig.core.end('S');
  });
  const before = await one(p);
  const frames = await switchTo(p, 'S');
  assertHandover(frames, before, 'S', 'finished while away');
  const rested = frames.at(-1);
  assert.equal(rested.busy, false);
  assert.equal(rested.liveBand, false, 'no activity band under a finished turn');
  assert.match(rested.mounted.at(-2), /:S:S-r31$/, "the reply keeps its row, the rest of the band's room under it");
  assert.ok(Math.abs(rested.gap) <= 1);
  assertRowsOf(
    rested,
    [...seededKeys('S', 30, { tools: 1 }), 'S:gap:S-u31', 'S:S-u31', 'S:S-r31'],
    'finished while away'
  );
});

for (const kind of ['question', 'approval']) {
  test(`a ${kind} raised while away: it waits on return, and the transcript column is where it was`, async (t) => {
    const p = await rig(t);
    const left = await leftSession(p, { scroll: -2500 });
    await p.run((asked) => {
      window.rig.core.prompt('S');
      window.rig.core.ask('S', asked);
    }, kind);
    const before = await one(p);
    const frames = await switchTo(p, 'S');
    assertPainted(frames, kind);
    const arrived = frames.findIndex((view) => view.session === 'S');
    assertStill(frames.slice(0, arrived), before, `${kind}, before the handover`);
    // A question is brought into view when it arrives (question-card-keys.ts); an approval waits in the dock, which
    // takes its height from the lower edge of the transcript.
    if (kind === 'approval') assertRowsStayPut(frames.slice(arrived), left, kind);
    for (const view of frames.slice(arrived)) {
      assert.deepEqual(view.column, left.column, 'the transcript column does not move');
      assert.deepEqual([view.viewport.left, view.viewport.width], [left.viewport.left, left.viewport.width]);
    }
    assert.ok(await p.run(() => window.rig.store.get('S').toolApproval), 'the lane holds the pending request');
    if (kind === 'question') assert.ok(frames.at(-1).question, 'the question card is shown');
  });
}
