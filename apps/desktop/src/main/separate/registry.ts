// The parts of the app that stand in windows of their own: one window per part, from the pointer that takes it out to its
// return or its end. The windows themselves are windows.ts's; this is their life, and what the main window is told of it.
import type { Rectangle } from 'electron';

import {
  SEPARATE_EDGE_PX,
  type SeparateBegun,
  type SeparateCarry,
  type SeparateEvent,
  type SeparateHandover,
  type SeparateMessage,
  type SeparatePanelKind,
  type SeparatePart,
  type SeparatePlace,
  type SeparatePoint,
  type SeparateSelfEvent,
  type SeparateSize,
  type SeparateWindowInfo,
  separateKey,
} from '../../shared/separate-window';
import { rendererRecoveryDecision } from '../renderer-recovery';
import { carriedSize, openingBounds, restingBounds, type SeparateBounds, type SeparateScreens } from './bounds';

/** What a window held over another needs of the one under it. */
interface SeparateGround {
  /** On a screen, not minimised. */
  visible(): boolean;
  contentBounds(): Rectangle;
  zoom(): number;
  raise(): void;
}

/** One separate window, as its life needs it. */
export interface SeparateWindow extends SeparateGround {
  readonly contentsId: number;
  /** Its frame has painted. */
  readonly painted: Promise<void>;
  /** As it stands when it is not maximised. */
  bounds(): Rectangle;
  /** As it stands now. */
  frame(): Rectangle;
  setBounds(bounds: Rectangle): void;
  show(options: { active: boolean }): void;
  hide(): void;
  focus(): void;
  /** Above every other window while the pointer holds it. */
  hold(held: boolean): void;
  /** Lets the window under it show through. */
  veil(on: boolean): void;
  toggleMaximize(): void;
  /** No smaller than `size` from now on, in the page's own pixels, nor than its kind's least. */
  needs(size: SeparateSize | null): void;
  send(event: SeparateSelfEvent): void;
  reload(): void;
  /** Closed as the app's own window is: its page stores what it does as it goes. */
  leave(): Promise<void>;
  destroy(): void;
}

/** The app's main window, as separate windows see it. */
export interface SeparateMainWindow extends SeparateGround {
  bounds(): Rectangle;
  /** To the front with the keyboard, whatever it was. */
  focus(): void;
  send(event: SeparateEvent): void;
  /** A picture of `rect` (CSS px of its page) as the `srcset` of an image, or null. */
  capture(rect: Rectangle): Promise<string | null>;
}

export interface SeparateWindowsDeps {
  main(): SeparateMainWindow | null;
  create(part: SeparatePart, bounds: Rectangle, events: SeparateWindowEvents): SeparateWindow;
  bounds: SeparateBounds;
  screens: SeparateScreens;
  cursor(): SeparatePoint;
  /** False where the system lets no app place its windows (native Wayland). */
  placeable: boolean;
  diagnose(event: string, fields: Record<string, unknown>): void;
}

/** What the system does to a separate window. */
export interface SeparateWindowEvents {
  /** The window's own X (or Alt+F4, the taskbar's close). */
  close(): void;
  /** Moved by its title bar, by hand; `end` once it is let go. */
  moved(phase: 'move' | 'end'): void;
  resized(): void;
  crashed(reason: string): void;
  /** Gone without being asked (its page closed itself, the system took it). */
  lost(): void;
}

/** For main's own parts of a window (browser pages, terminals): `live` once its page is up, also a page loaded again;
 *  `closed` comes while the window still stands. */
export interface SeparateChange {
  type: 'opened' | 'live' | 'resized' | 'closed';
  part: SeparatePart;
  contentsId: number;
}

/** How often the frame under a pointer is put where the pointer is: once a frame of a 120 Hz screen. */
const FOLLOW_MS = 8;
/** A content that hangs does not keep its window's X from working. */
const COLLECT_MS = 1_000;
/** The title rows of a conversation's window, in its page's own pixels. */
const TITLE_ROWS = 80;
/** How far a press on a title bar goes before it moves the window: the system's own measure (SM_CXDRAG). */
const DRAG_START = 4;

interface Entry {
  key: string;
  part: SeparatePart;
  readonly window: SeparateWindow;
  phase: 'prepared' | 'carried' | 'open' | 'ending';
  /** What the content starts from: as given by the main window, later as last collected. */
  handover: Promise<SeparateHandover>;
  picture: Promise<string | null>;
  /** Gives a page that was prepared what it starts from. */
  settle(): void;
  /** The main window was told that the part has left it. */
  announced: Promise<void>;
  live: boolean;
  /** What it was given while its page loaded. */
  later: SeparateHandover[];
  /** The part itself is gone: nothing of it is kept. */
  dropped: boolean;
  crashes: number[];
  /** When it was asked for, for the diagnostics. */
  askedAt: number;
  shownAt: number;
  ended: Promise<void>;
  finish(): void;
}

interface Carry {
  entry: Entry;
  grip: SeparatePoint;
  size: { width: number; height: number };
  timer: ReturnType<typeof setInterval>;
  /** Pressed at its own title bar, not taken out of the main window: where, and whether it moves by now. */
  own?: { from: SeparatePoint; moves: boolean };
  /** Where a touch or a pen is, which moves no cursor. */
  pointer: SeparatePoint | null;
  at: SeparatePoint | null;
}

export function createSeparateWindows(deps: SeparateWindowsDeps) {
  const entries = new Map<string, Entry>();
  let prepared: Entry | null = null;
  let carry: Carry | null = null;
  /** Taken out where no window can be placed: it comes off at `drop`. */
  let waiting: { id: number; carry: SeparateCarry; handover: Promise<SeparateHandover> } | null = null;
  /** The handovers still on their way from the main window, by the id of the request they belong to. */
  const awaited = new Map<number, (handover: SeparateHandover) => void>();
  const collecting = new Map<number, { entry: Entry; answer(handover: SeparateHandover): void }>();
  let collectIds = 0;
  /** The window held over the main one, or over its conversation's (`to`), and where; null where that takes it not. */
  let over: { entry: Entry; to: Entry | null; point: SeparatePoint | null } | null = null;
  const watchers = new Set<(change: SeparateChange) => void>();

  const changed = (entry: Entry, type: SeparateChange['type']): void => {
    for (const watcher of [...watchers]) watcher({ type, part: entry.part, contentsId: entry.window.contentsId });
  };
  const add = (entry: Entry): void => {
    entries.set(entry.key, entry);
    changed(entry, 'opened');
  };

  const tell = (event: SeparateEvent): void => deps.main()?.send(event);

  const awaitHandover = (id: number): Promise<SeparateHandover> =>
    new Promise((resolve) => {
      awaited.set(id, resolve);
    });

  function make(part: SeparatePart, bounds: Rectangle): Entry {
    let finish!: () => void;
    const ended = new Promise<void>((resolve) => {
      finish = resolve;
    });
    let settle!: () => void;
    const taken = new Promise<void>((resolve) => {
      settle = resolve;
    });
    const entry: Entry = {
      key: separateKey(part),
      part,
      window: deps.create(part, bounds, {
        close: () => void end(entry.key, true),
        moved: (phase) => movedByHand(entry, phase),
        resized: () => {
          remember(entry);
          if (entries.get(entry.key) === entry) changed(entry, 'resized');
        },
        crashed: (reason) => crashed(entry, reason),
        lost: () => lost(entry),
      }),
      phase: 'prepared',
      handover: taken.then(() => entry.handover),
      picture: taken.then(() => entry.picture),
      settle,
      announced: Promise.resolve(),
      live: false,
      later: [],
      dropped: false,
      crashes: [],
      askedAt: Date.now(),
      shownAt: 0,
      ended,
      finish,
    };
    return entry;
  }

  /** The prepared frame of this part, or a new one. */
  function take(part: SeparatePart, bounds: Rectangle): Entry {
    const ready = prepared?.key === separateKey(part) ? prepared : null;
    if (ready) prepared = null;
    dropPrepared();
    if (!ready) return make(part, bounds);
    ready.askedAt = Date.now();
    ready.window.setBounds(bounds);
    return ready;
  }

  function dropPrepared(): void {
    prepared?.window.destroy();
    prepared = null;
  }

  function show(entry: Entry, active: boolean): void {
    void entry.window.painted.then(() => {
      if (entry.phase === 'ending' || entry.shownAt) return;
      entry.window.show({ active });
      entry.shownAt = Date.now();
      deps.diagnose('separate-window-shown', { kind: entry.part.kind, durationMs: entry.shownAt - entry.askedAt });
    });
  }

  function remember(entry: Entry): void {
    if (entry.phase === 'open') deps.bounds.remember(entry.part.kind, entry.window.bounds());
  }

  function place(part: SeparatePart): Rectangle {
    const main = deps.main()?.bounds() ?? { x: 0, y: 0, width: 0, height: 0 };
    return openingBounds(part.kind, { main, last: deps.bounds.last(part.kind), open: entries.size }, deps.screens);
  }

  // ── held over another window ──

  /** The window of the conversation a panel belongs to, once its page stands. */
  function conversationOf(part: SeparatePart): Entry | null {
    if (!('sessionId' in part) || part.kind === 'conversation') return null;
    const entry = entries.get(separateKey({ kind: 'conversation', sessionId: part.sessionId }));
    return entry?.phase === 'open' && entry.live ? entry : null;
  }

  function pointIn(ground: SeparateGround | null | undefined, point: SeparatePoint): SeparatePoint | null {
    if (!ground?.visible()) return null;
    const area = ground.contentBounds();
    const x = point.x - area.x;
    const y = point.y - area.y;
    if (x < 0 || y < 0 || x >= area.width || y >= area.height) return null;
    const zoom = ground.zoom();
    return { x: Math.round(x / zoom), y: Math.round(y / zoom) };
  }

  /** Where the window of a conversation takes a panel: at its titles, and at the side its panels stand on. */
  function takesPanel({ window }: Entry, point: SeparatePoint): SeparatePoint | null {
    const edge = window.contentBounds().width / window.zoom() - SEPARATE_EDGE_PX;
    return point.y < TITLE_ROWS || point.x >= edge ? point : null;
  }

  function hold(entry: Entry, at: SeparatePoint | null): void {
    const conversation = at && conversationOf(entry.part);
    const inside = at && pointIn(conversation?.window, at);
    const to = inside ? conversation : null;
    const main = at && entry.part.kind !== 'settings' ? pointIn(deps.main(), at) : null;
    const point = to ? inside && takesPanel(to, inside) : main;
    const was = over;
    if (!to && !point) {
      if (!was) return;
      over = null;
      was.entry.window.veil(false);
      tell({ type: 'held', key: was.entry.key, part: was.entry.part, point: null });
      was.to?.window.send({ type: 'held', part: was.entry.part, point: null });
      return;
    }
    const same = was?.entry === entry && was.to === to;
    if (same && was.point?.x === point?.x && was.point?.y === point?.y) return;
    if (was && !same) hold(was.entry, null);
    if (to && point && !(same && was.point)) showUnder(entry, to.window);
    else if (to && !point && same) entry.window.veil(false);
    over = { entry, to, point };
    const { key, part } = entry;
    tell({ type: 'held', key, part, point, ...(to ? { window: to.key } : {}) });
    to?.window.send({ type: 'held', part, point });
  }
  /** The place it can go to is seen under it, whatever stood over that window. */
  function showUnder(entry: Entry, ground: SeparateGround | null): void {
    ground?.raise();
    entry.window.raise();
    entry.window.veil(true);
  }

  function aimed(key: string, on: boolean): void {
    const entry = entries.get(key);
    if (!entry || (over?.entry !== entry && carry?.entry !== entry) || over?.to) return;
    if (on) showUnder(entry, deps.main());
    else entry.window.veil(false);
  }

  /** Let go: where it was held is asked of the main window. */
  function letDown(entry: Entry, release: () => void): void {
    const held = over?.entry === entry ? over : null;
    release();
    if (!held?.point) return;
    const { key, part } = entry;
    tell({ type: 'dropped', key, part, point: held.point, ...(held.to ? { window: held.to.key } : {}) });
  }

  function movedByHand(entry: Entry, phase: 'move' | 'end'): void {
    if (entry.phase !== 'open') return;
    if (phase === 'move') {
      hold(entry, deps.cursor());
      return;
    }
    letDown(entry, () => {
      hold(entry, null);
      remember(entry);
    });
  }

  /** The page of a window moves it by its title bar, where the system would not say when it is let go. */
  function grab(entry: Entry): void {
    if (entry.phase !== 'open' || carry || !deps.placeable) return;
    const at = deps.cursor();
    const { x, y, width: shown } = entry.window.frame();
    const { width, height } = entry.window.bounds();
    carry = {
      entry,
      own: { from: at, moves: false },
      // A maximised window comes down to its own size under the pointer.
      grip: { x: Math.round(((at.x - x) * width) / shown), y: at.y - y },
      size: { width, height },
      timer: setInterval(follow, FOLLOW_MS),
      pointer: null,
      at,
    };
  }

  function ungrab(entry: Entry): void {
    if (!carry?.own || carry.entry !== entry) return;
    letDown(entry, () => rest(false));
  }

  /** A part on its way back is back first. */
  async function ending(key: string): Promise<void> {
    const entry = entries.get(key);
    if (entry?.phase === 'ending') await entry.ended;
  }

  // ── under the pointer ──

  const under = (at: SeparatePoint, held: Pick<Carry, 'grip' | 'size'>): Rectangle => ({
    x: Math.round(at.x - held.grip.x),
    y: Math.round(at.y - held.grip.y),
    ...held.size,
  });

  function follow(): void {
    if (!carry) return;
    const at = carry.pointer ?? deps.cursor();
    if (carry.at?.x === at.x && carry.at.y === at.y) return;
    carry.at = at;
    const { own } = carry;
    if (own && !own.moves) {
      if (Math.hypot(at.x - own.from.x, at.y - own.from.y) < DRAG_START) return;
      own.moves = true;
    }
    carry.entry.window.setBounds(under(at, carry));
    hold(carry.entry, at);
  }

  /** The pointer is off the window; where the window goes is its caller's. */
  function letGo(): Entry | null {
    if (!carry) return null;
    const { entry, timer } = carry;
    clearInterval(timer);
    carry = null;
    hold(entry, null);
    entry.window.hold(false);
    return entry;
  }

  /** The window stays where the pointer left it. */
  function rest(active: boolean): void {
    const pressed = carry?.own?.moves === false;
    const entry = letGo();
    if (!entry || pressed) return;
    entry.phase = 'open';
    entry.window.setBounds(restingBounds(entry.window.bounds(), deps.screens));
    remember(entry);
    if (active) void entry.window.painted.then(() => entry.phase === 'open' && entry.window.focus());
  }

  async function begin(id: number, request: SeparateCarry): Promise<SeparateBegun> {
    rest(false);
    waiting = null;
    const key = separateKey(request.part);
    const handover = awaitHandover(id);
    await ending(key);
    const there = entries.get(key);
    if (there) {
      dropPrepared();
      there.window.focus();
      return 'open';
    }
    if (!deps.placeable) {
      waiting = { id, carry: request, handover };
      return 'on-release';
    }
    const zoom = deps.main()?.zoom() ?? 1;
    const asked = request.size && { width: request.size.width * zoom, height: request.size.height * zoom };
    const held = {
      grip: { x: request.grip.x * zoom, y: request.grip.y * zoom },
      size: carriedSize(request.part.kind, asked, deps.bounds.last(request.part.kind)),
    };
    const at = deps.cursor();
    const entry = take(request.part, under(at, held));
    add(entry);
    entry.phase = 'carried';
    entry.handover = handover;
    const { from } = request;
    entry.picture = from ? (deps.main()?.capture(from) ?? Promise.resolve(null)) : Promise.resolve(null);
    // The main window lets go of the part once its picture is taken.
    entry.settle();
    entry.announced = entry.picture.then(() => tell({ type: 'opened', key, part: entry.part }));
    carry = { entry, ...held, timer: setInterval(follow, FOLLOW_MS), pointer: null, at: null };
    entry.window.hold(true);
    show(entry, false);
    follow();
    await entry.announced;
    return 'carried';
  }

  function drop(to: SeparatePlace | null): void {
    if (waiting) {
      const { carry: request, handover } = waiting;
      waiting = null;
      if (to) {
        void handover.then((value) => {
          const { part } = request;
          const key = separateKey(part);
          tell({ type: 'opened', key, part });
          giveBack(key, part, value, to);
        });
      } else start(request.part, handover);
      return;
    }
    if (!carry || carry.own) return;
    if (!to) {
      rest(true);
      return;
    }
    const entry = letGo();
    if (!entry) return;
    entry.phase = 'open';
    void putBack(entry.key, to);
  }

  function cancel(): void {
    dropPrepared();
    waiting = null;
    if (carry?.own) return;
    const entry = letGo();
    if (!entry) return;
    entry.phase = 'ending';
    entry.window.hide();
    void Promise.all([entry.handover, entry.announced]).then(([handover]) => {
      gone(entry);
      tell({ type: 'putBack', key: entry.key, part: entry.part, handover, place: null, canceled: true });
    });
  }

  // ── opened and ended ──

  function start(part: SeparatePart, handover: Promise<SeparateHandover>): Entry {
    const entry = take(part, place(part));
    add(entry);
    entry.phase = 'open';
    entry.handover = handover;
    entry.picture = Promise.resolve(null);
    entry.settle();
    show(entry, true);
    tell({ type: 'opened', key: entry.key, part });
    return entry;
  }

  async function open(id: number, part: SeparatePart, given: boolean): Promise<void> {
    const handover = given ? awaitHandover(id) : null;
    await ending(separateKey(part));
    const shown = entries.get(separateKey(part));
    if (!shown) {
      start(part, handover ?? Promise.resolve({}));
      return;
    }
    dropPrepared();
    if (part.kind === 'settings') shown.window.setBounds(place(part));
    shown.window.focus();
    if (!handover) return;
    if (shown.live) shown.window.send({ type: 'handover', handover: await handover });
    // Settings begin with what was asked last; what another part begins with is its own, and this comes after it.
    else if (part.kind === 'settings') shown.handover = handover;
    else shown.later.push(await handover);
  }

  function forget(entry: Entry): void {
    if (entries.get(entry.key) === entry) {
      changed(entry, 'closed');
      entries.delete(entry.key);
    }
    entry.finish();
  }

  function gone(entry: Entry): void {
    forget(entry);
    entry.window.destroy();
  }

  /** What the content would leave with now; as last known where it cannot say. */
  async function collect(entry: Entry): Promise<SeparateHandover> {
    if (!entry.live) return entry.handover;
    const id = ++collectIds;
    const answer = await new Promise<SeparateHandover | null>((resolve) => {
      const limit = setTimeout(() => resolve(null), COLLECT_MS);
      collecting.set(id, {
        entry,
        answer(handover) {
          clearTimeout(limit);
          resolve(handover);
        },
      });
      entry.window.send({ type: 'collect', id });
    });
    collecting.delete(id);
    if (!answer) return entry.handover;
    entry.handover = Promise.resolve(answer);
    return answer;
  }

  async function putBack(key: string, to: SeparatePlace | null): Promise<void> {
    if (carry?.entry.key === key) rest(false);
    const entry = entries.get(key);
    if (!entry || entry.phase !== 'open') return;
    remember(entry);
    entry.phase = 'ending';
    if (over?.entry === entry) hold(entry, null);
    const [handover] = await Promise.all([collect(entry), entry.announced]);
    gone(entry);
    giveBack(entry.key, entry.part, handover, to);
  }

  /** To the window of its conversation where `place` names it and it still stands, else to the main one. */
  function giveBack(key: string, part: SeparatePart, handover: SeparateHandover, place: SeparatePlace | null): void {
    const to = place?.window ? conversationOf(part) : null;
    if (place && to) {
      to.window.send({ type: 'panel', part, handover, place });
      tell({ type: 'moved', key, part, to: to.key });
      to.window.focus();
      return;
    }
    tell({ type: 'putBack', key, part, handover, place });
    giveFocusBack();
  }

  /** The window goes on with another part of its kind, and is that one's from now on: for main's own parts as well. */
  function become(entry: Entry, part: SeparatePart, left: SeparateHandover | null): void {
    const { key: formerKey, part: former } = entry;
    const key = separateKey(part);
    if (entries.get(formerKey) !== entry || part.kind !== former.kind || entries.has(key)) return;
    changed(entry, 'closed');
    entries.delete(formerKey);
    Object.assign(entry, { key, part, handover: Promise.resolve({}) });
    add(entry);
    if (entry.live) changed(entry, 'live');
    tell({ type: 'became', key: formerKey, part: former, to: part, ...(left ? { handover: left } : {}) });
  }

  /** The system gives the keyboard of a closed window to whichever window lies under it, of any app. */
  function giveFocusBack(): void {
    const main = deps.main();
    if (main?.visible()) main.focus();
  }

  /** With `keeps` the user closed the window or archived its conversation: the main one is given what it had, for the
   *  part's next opening there. */
  async function end(key: string, keeps = false): Promise<void> {
    if (carry?.entry.key === key) letGo();
    const entry = entries.get(key);
    if (!entry) return;
    if (!keeps || entry.part.kind === 'settings') entry.dropped = true;
    if (entry.phase === 'ending') return;
    remember(entry);
    entry.phase = 'ending';
    if (over?.entry === entry) hold(entry, null);
    const [handover] = await Promise.all([entry.dropped ? {} : collect(entry), entry.announced]);
    gone(entry);
    tell({ type: 'closed', key: entry.key, part: entry.part, ...(entry.dropped ? {} : { handover }) });
    giveFocusBack();
  }

  /** The content starts again in the same frame, from what it last had. */
  function crashed(entry: Entry, reason: string): void {
    if (prepared === entry) {
      dropPrepared();
      return;
    }
    if (entry.phase === 'ending') return;
    // The page that would say when its title bar is let go is gone.
    if (carry?.own && carry.entry === entry) rest(false);
    const { failures, action } = rendererRecoveryDecision(entry.crashes, reason);
    entry.crashes = failures;
    entry.live = false;
    deps.diagnose('separate-window-crashed', { kind: entry.part.kind, reason, recovery: action });
    if (action === 'reload') entry.window.reload();
    else if (entry.part.kind === 'settings') void end(entry.key);
    else void putBack(entry.key, null);
  }

  function lost(entry: Entry): void {
    if (prepared === entry) prepared = null;
    entry.live = false;
    if (entry.part.kind === 'settings') void end(entry.key);
    else void putBack(entry.key, null);
  }

  const holders = (matches: (part: SeparatePart) => boolean): number[] =>
    [...entries.values()]
      .filter(({ phase, part }) => phase !== 'ending' && matches(part))
      .map(({ window }) => window.contentsId);
  const holder = (matches: (part: SeparatePart) => boolean): number | null => holders(matches)[0] ?? null;
  const listeners = (matches: (part: SeparatePart) => boolean): number[] =>
    holders(matches).filter((contentsId) => ofContents(contentsId)?.live);

  /** The main window's pointer holds nothing any more; a window pressed at its own title bar is held by its own page. */
  function mainLetsGo(): void {
    dropPrepared();
    if (!carry?.own) rest(false);
  }

  const ofContents = (contentsId: number): Entry | null => {
    for (const entry of entries.values()) if (entry.window.contentsId === contentsId) return entry;
    return prepared?.window.contentsId === contentsId ? prepared : null;
  };

  return {
    prepare(part: SeparatePart): void {
      const key = separateKey(part);
      if (entries.has(key) || prepared?.key === key || !deps.main()) return;
      dropPrepared();
      prepared = make(part, place(part));
    },
    begin,
    move(screen: SeparatePoint): void {
      if (carry) carry.pointer = screen;
    },
    aimed,
    drop,
    cancel,
    open,
    handover(id: number, handover: SeparateHandover): void {
      awaited.get(id)?.(handover);
      awaited.delete(id);
    },
    focus(key: string): void {
      entries.get(key)?.window.focus();
    },
    putBack,
    end,
    list: (): SeparateWindowInfo[] =>
      [...entries.values()].filter(({ phase }) => phase !== 'ending').map(({ key, part }) => ({ key, part })),

    /** The page whose window holds the first part that `matches`. */
    holder,
    /** The pages that stand, of every part that `matches`: one still loading hears nothing and is told at its `live`. */
    listeners,
    /** The page that shows a panel of the session (its tab `tabId`): that of the panel's own window, else of its
     *  conversation's; null for the main window's. */
    panelHolder: (kind: SeparatePanelKind, sessionId: string, tabId?: string): number | null =>
      holder(
        (part) =>
          part.kind === kind &&
          part.sessionId === sessionId &&
          (!part.tabIds || (tabId !== undefined && part.tabIds.includes(tabId)))
      ) ?? holder((part) => part.kind === 'conversation' && part.sessionId === sessionId),
    watch(watcher: (change: SeparateChange) => void): () => void {
      watchers.add(watcher);
      return () => {
        watchers.delete(watcher);
      };
    },

    /** The window of a part, as its own page asks for it. */
    own: {
      shows: (contentsId: number): SeparatePart | null => ofContents(contentsId)?.part ?? null,
      become(contentsId: number, part: SeparatePart, left: SeparateHandover | null): void {
        const entry = ofContents(contentsId);
        if (entry) become(entry, part, left);
      },
      handover: async (contentsId: number): Promise<SeparateHandover> => (await ofContents(contentsId)?.handover) ?? {},
      picture: async (contentsId: number): Promise<string | null> => (await ofContents(contentsId)?.picture) ?? null,
      live(contentsId: number): void {
        const entry = ofContents(contentsId);
        if (!entry || entry.live) return;
        entry.live = true;
        entry.picture = Promise.resolve(null);
        if (entries.get(entry.key) === entry) changed(entry, 'live');
        for (const handover of entry.later.splice(0)) entry.window.send({ type: 'handover', handover });
        deps.diagnose('separate-window-live', { kind: entry.part.kind, durationMs: Date.now() - entry.askedAt });
      },
      collected(contentsId: number, id: number, handover: SeparateHandover): void {
        const asked = collecting.get(id);
        if (asked && asked.entry === ofContents(contentsId)) asked.answer(handover);
      },
      tell(contentsId: number, message: SeparateMessage): void {
        const entry = ofContents(contentsId);
        if (!entry) return;
        if (message.raise) deps.main()?.focus();
        tell({ type: 'message', key: entry.key, part: entry.part, message });
      },
      putBack(contentsId: number): void {
        const entry = ofContents(contentsId);
        if (entry) void putBack(entry.key, null);
      },
      end(contentsId: number): void {
        const entry = ofContents(contentsId);
        if (entry) void end(entry.key, true);
      },
      toggleMaximize(contentsId: number): void {
        ofContents(contentsId)?.window.toggleMaximize();
      },
      needs(contentsId: number, size: SeparateSize | null): void {
        ofContents(contentsId)?.window.needs(size);
      },
      grab(contentsId: number): void {
        const entry = ofContents(contentsId);
        if (entry) grab(entry);
      },
      letGo(contentsId: number): void {
        const entry = ofContents(contentsId);
        if (entry) ungrab(entry);
      },
      /** The page starts over and keeps what its content has (another language). */
      async reload(contentsId: number): Promise<void> {
        const entry = ofContents(contentsId);
        if (entry?.phase !== 'open') return;
        await collect(entry);
        if (entry.phase !== 'open') return;
        entry.live = false;
        entry.window.reload();
      },
    },

    /** The main window's page starts over or ended: nobody holds a window any more, and no handover arrives. */
    mainLeft(): void {
      mainLetsGo();
      waiting = null;
      for (const settle of awaited.values()) settle({});
      awaited.clear();
    },
    /** The main window went to the tray: settings are its own, the other parts stay. */
    mainHidden(): void {
      mainLetsGo();
      void end('settings');
    },
    /** The main window is gone, or the app quits: its parts go with it, and are in it again when it is made anew.
     *  Resolves once their pages have stored what they had and their places are written. */
    async dispose(): Promise<void> {
      dropPrepared();
      waiting = null;
      letGo();
      const left = [...entries.values()].map((entry) => {
        remember(entry);
        entry.phase = 'ending';
        forget(entry);
        return entry.window.leave();
      });
      awaited.clear();
      collecting.clear();
      await Promise.all([deps.bounds.flush(), ...left]);
    },
  };
}

export type SeparateWindows = ReturnType<typeof createSeparateWindows>;
