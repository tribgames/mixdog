// What a reader sees when a pane comes to show a session: in a real Chrome, the real PaneWorkspace and PaneConversation
// over the real lane store, every frame from the switch until the panes are at rest. The rig (test-support/
// session-switch-*) follows a thread only while the panes keep it and resumes it with the default tail, as the core
// lanes do; a pane that comes back to a place asks for the window around it itself.
//
// A frame passes only if it paints rows (a cover, a hidden list, or a session's list with no row fails it) and shows
// either the conversation the pane showed before the switch, exactly as it was, or the one switched to, exactly where
// it comes to rest. Resting is the panes' own signals (the rig's `settle`), never a count of frames.
import assert from 'node:assert/strict';
import test from 'node:test';
import { launchSwitchBrowser, openSwitchPage, paneFrames, seededKeys } from './session-switch-rig.mjs';

// One Chrome serves every case of the test file that imports this module, and one more its cases in virtual time.
const browsers = new Map();
test.after(async () => {
  for (const browser of browsers.values()) await (await browser).close();
});

/** A fresh renderer per case; its page errors fail the case. */
export async function rig(t, options = {}) {
  const virtualTime = options.virtualTime ?? false;
  if (!browsers.has(virtualTime)) browsers.set(virtualTime, launchSwitchBrowser({ virtualTime }));
  const page = await openSwitchPage(await browsers.get(virtualTime), options);
  t.after(async () => {
    const { errors } = page;
    await page.close();
    assert.deepEqual(errors, []);
  });
  return page;
}

export const describe = (view) =>
  view.shown === null
    ? `${view.session}: nothing (cover:${view.cover} hidden:${view.hidden} no rows:${view.blank})`
    : `${view.session}: ${view.first?.key}@${view.first?.offset} gap ${view.gap} rows ${view.height}`;

/** Every frame paints rows. */
export function assertPainted(frames, label) {
  for (const [index, view] of frames.entries()) {
    assert.ok(view.shown !== null, `${label}: frame ${index + 1} paints ${describe(view)}`);
  }
}

/** Every frame shows the rows `expected` shows, each at the same offset. */
export function assertStill(frames, expected, label) {
  assertPainted(frames, label);
  frames.forEach((view, index) => {
    assert.equal(view.session, expected.session, `${label}: frame ${index + 1} paints ${describe(view)}`);
    assert.deepEqual(view.shown, expected.shown, `${label}: frame ${index + 1} paints ${describe(view)}`);
  });
}

/** A frame of a conversation whose transcript is covered while it is read: its composer is painted and usable, or, while
 *  its session's lane is still read, the conversation is covered whole (no composer is drawn for another session). */
export function assertCovered(view, label) {
  assert.ok(view.cover && view.shown === null, `${label}: the transcript is covered (${describe(view)})`);
  assert.ok(view.composerUsable || view.laneCover, `${label}: the composer is usable (${describe(view)})`);
}

/** The spinner's delay (18-surface-states.css): a switch not presentable by then hands over to its loading state. */
export const SWITCH_COVER_DELAY_MS = 400;

/** The frames of a switch from the view `from` to the session `to`: the pane shows `from` as it was until it shows
 *  `to` where it rests, or, once the switch outlasts the spinner's delay, `to` covered under its usable composer until
 *  it is read; and `to` from its first painted frame as `expected` has it (default: as it rests, the last entry).
 *  Returns the index of the first painted frame of `to`. */
export function assertHandover(frames, from, to, label, expected = frames.at(-1)) {
  const arrived = frames.findIndex((view) => view.session === to && view.shown !== null);
  assert.ok(arrived >= 0, `${label}: ${to} is shown`);
  const covered = frames.findIndex((view) => view.shown === null);
  const left = covered >= 0 && covered < arrived ? covered : arrived;
  assertStill(frames.slice(0, left), from, `${label}, before the handover`);
  for (const [index, view] of frames.slice(left, arrived).entries()) {
    assertCovered(view, `${label}: frame ${left + index + 1}`);
    if (view.time !== undefined)
      assert.ok(
        view.time - frames[0].time >= SWITCH_COVER_DELAY_MS - 20,
        `${label}: frame ${left + index + 1} is covered ${Math.round(view.time - frames[0].time)} ms into the switch`
      );
  }
  assertPainted(frames.slice(arrived), label);
  assert.equal(expected.session, to);
  // The viewport is as tall as it was when `expected` was taken, or the tab strip above it took a line since: then the
  // rows `expected` shows stand where they did, as far as the viewport reaches.
  if (expected.viewport.height === frames.at(-1).viewport.height) {
    assertStill(frames.slice(arrived), expected, `${label}, from the handover on`);
  } else {
    assertStill(frames.slice(arrived), frames.at(-1), `${label}, from the handover on`);
    assert.equal(frames.at(-1).first.key, expected.first.key, `${label}: the row at the top of the view`);
    assertRowsStayPut(frames.slice(arrived), expected, `${label}, from the handover on`);
  }
  return arrived;
}

/** Every row a frame shares with `expected` is at the same offset, and each frame shares some: the viewport may have
 *  grown or shrunk at its lower edge (the dock under it changed height). */
export function assertRowsStayPut(frames, expected, label) {
  assertPainted(frames, label);
  const offsets = new Map(expected.shown.map((entry) => entry.split('@')));
  frames.forEach((view, index) => {
    const shared = view.shown.map((entry) => entry.split('@')).filter(([key]) => offsets.has(key));
    assert.ok(shared.length > 0, `${label}: frame ${index + 1} shows none of the rows that were on screen`);
    for (const [key, offset] of shared)
      assert.equal(offset, offsets.get(key), `${label}: frame ${index + 1} moved ${key}`);
  });
}

/** The mounted rows are one run of the session's rows, the working band's room at the end aside: none missing, doubled or
 *  out of order. */
export function assertRowsOf(view, keys, label) {
  const mounted = view.mounted.map((entry) => entry.slice(entry.indexOf(':') + 1));
  if (mounted.at(-1)?.endsWith(':band-rest')) mounted.pop();
  const indexes = view.mounted.map((entry) => Number(entry.slice(0, entry.indexOf(':'))));
  assert.ok(mounted.length > 0, `${label}: rows are mounted`);
  assert.equal(new Set(mounted).size, mounted.length, `${label}: no row is doubled`);
  indexes.forEach((index, at) => {
    if (at > 0) assert.equal(index, indexes[at - 1] + 1, `${label}: the mounted rows are consecutive`);
  });
  const from = keys.indexOf(mounted[0]);
  assert.ok(from >= 0, `${label}: ${mounted[0]} is a row of the session`);
  assert.deepEqual(mounted, keys.slice(from, from + mounted.length), `${label}: the rows in order`);
}

/** Every frame shows the session's end, `last` its last row, and follows it. */
export function assertAtEnd(frames, last, label) {
  for (const view of frames) {
    assert.equal(view.last.key, last, `${label}: the last row (${describe(view)})`);
    assert.ok(Math.abs(view.gap) <= 1, `${label}: on the end (${describe(view)})`);
    assert.equal(view.following, true, `${label}: the end is followed (${describe(view)})`);
  }
}

/** Whether a pane asked the core for the window around a record of `id`. */
export const readAroundAsked = (p, id) =>
  p.run((session) => window.rig.core.moves().some((move) => move.id === session && move.kind === 'at'), id);

const LONG = 300;
export const longKeys = seededKeys('A', LONG, { tools: 1 });
export const open = (id) => new Function('rig', `rig.ws.open(rig.ws.session('${id}'))`);
export const one = (p) => p.act(() => {}).then(([view]) => view);

/** Session A (longer than the default tail) shown and at rest (`scroll`: read from that far above its end), then the
 *  sessions `after` opened in tabs of their own, one after another. The pane keeps the two shown before the current one
 *  mounted and followed: with one session after A, A is kept; with three, A is let go and only its tab remains. */
export async function leftLongSession(p, { scroll = 0, after = ['B'] } = {}) {
  await p.act(() => {
    window.rig.core.seed('A', 300, { tools: 1 });
    window.rig.ws.open(window.rig.ws.session('A'));
  });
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
export const COLD = ['B', 'C', 'D'];

/** The frames of switching the pane to `id`, the core answering each request it is asked three frames after the one
 *  before (the thread followed again, the window around the reader, the pages near it). */
export async function switchTo(p, id, { count = 18 } = {}) {
  await p.run(() => window.rig.core.hold());
  const step = ({ core }) => {
    core.release();
    core.hold();
  };
  const at = Object.fromEntries([3, 6, 9, 12].map((frame) => [frame, step]));
  const frames = paneFrames(await p.frames(open(id), { count, at, rest: false }));
  const [rested] = await p.act(() => window.rig.core.release());
  return [...frames, rested];
}

/** What a list mounts: the rows in view and, on each side, those within a viewport height of it
 *  (transcript-list-virtualizer.ts `transcriptMountMargin`): at most a viewport of the shortest row per side. At rest
 *  none lies wholly farther than that but the rows held mounted for what they run (`far`); the rows a frame's records
 *  pushed past it leave in the next. */
export function assertMountedWithinMargin(view, label) {
  const perSide = Math.ceil(view.viewport.height / 24);
  assert.ok(
    view.mounted.length <= view.shown.length + 2 * perSide + 2,
    `${label}: ${view.mounted.length} rows mounted with ${view.shown.length} in view`
  );
}
