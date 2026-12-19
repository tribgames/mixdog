import { useSyncExternalStore } from 'react';

/** The reader's place moving this far in one frame or scroll event, with no reader input, is recorded. */
const JUMP_PX = 200;
const EVENT_SLOTS = 16;
const RECORD_EVENTS = 10;
const VISIBLE_KEYS = 12;
const STORAGE_KEY = 'mixdog.transcript-scroll-jump-log';

type JumpEvent = { at: number; kind: string; key: string; a: number; b: number };

function readStored(): boolean {
  try {
    return globalThis.localStorage?.getItem(STORAGE_KEY) === '1';
  } catch {
    return false;
  }
}

let enabled = readStored();
const listeners = new Set<() => void>();
// Taken only while the log is on: off, nothing is kept and nothing is allocated.
let events: JumpEvent[] | null = null;
let nextSlot = 0;
let filled = 0;
// The views whose next move the list made on purpose, each its own.
let excused = new WeakSet<Element>();

export function scrollJumpLogEnabled(): boolean {
  return enabled;
}

export function setScrollJumpLogEnabled(on: boolean): void {
  if (on === enabled) return;
  enabled = on;
  try {
    if (on) globalThis.localStorage?.setItem(STORAGE_KEY, '1');
    else globalThis.localStorage?.removeItem(STORAGE_KEY);
  } catch {
    /* storage unavailable: the switch holds for this window */
  }
  if (!on) {
    events = null;
    nextSlot = 0;
    filled = 0;
    excused = new WeakSet();
  }
  for (const listener of listeners) listener();
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

export function useScrollJumpLogEnabled(): boolean {
  return useSyncExternalStore(subscribe, scrollJumpLogEnabled, () => false);
}

/** One transcript list event the next jump record carries (prepend, a row's height, a width change, an anchor put…). */
export function noteScrollJumpEvent(kind: string, key?: unknown, a = 0, b = 0): void {
  if (!enabled) return;
  events ??= Array.from({ length: EVENT_SLOTS }, () => ({ at: 0, kind: '', key: '', a: 0, b: 0 }));
  const slot = events[nextSlot];
  slot.at = Math.round(performance.now());
  slot.kind = kind;
  slot.key = key === undefined || key === null ? '' : String(key);
  slot.a = Math.round(a);
  slot.b = Math.round(b);
  nextSlot = (nextSlot + 1) % EVENT_SLOTS;
  filled = Math.min(filled + 1, EVENT_SLOTS);
}

/** A move `view` makes on purpose (a find match, a jump to the end, a reader's place put back): its next move is no
 *  jump. */
export function excuseScrollJump(view: Element | null | undefined, kind: string, key?: unknown): void {
  if (!enabled || !view) return;
  excused.add(view);
  noteScrollJumpEvent(kind, key);
}

/** Rows that came or went, and how many came above the first row that stays (an older page). */
export function noteScrollJumpRows(previous: readonly { key: unknown }[], rows: readonly { key: unknown }[]): void {
  if (!enabled || previous === rows) return;
  const first = previous[0]?.key;
  const above = first === undefined ? 0 : rows.findIndex((row) => row.key === first);
  if (above > 0) noteScrollJumpEvent('prepend', first, above);
  if (rows.length !== previous.length) noteScrollJumpEvent('rows', rows.at(-1)?.key, previous.length, rows.length);
}

function recentEvents(): JumpEvent[] {
  if (!events) return [];
  const out: JumpEvent[] = [];
  const count = Math.min(filled, RECORD_EVENTS);
  for (let back = count; back >= 1; back -= 1) {
    const slot = events[(nextSlot - back + EVENT_SLOTS) % EVENT_SLOTS];
    out.push({ ...slot });
  }
  return out;
}

interface Sample {
  session: string;
  key: string;
  offset: number;
  scrollTop: number;
  scrollHeight: number;
  clientHeight: number;
  following: boolean;
  visible: string[];
}

export interface ScrollJumpWatch {
  sessionKey(): string;
  following(): boolean;
  /** Wheel, touch, scroll keys or a dragged scrollbar move the view now (or their momentum still does). */
  readerInput(): boolean;
  /** Where a record goes; the desktop log by default. */
  write?(record: Record<string, unknown>): void;
}

const rowKey = (row: HTMLElement) => row.dataset.timelineKey ?? row.dataset.index ?? '';

function sampleOf(root: HTMLElement, watch: ScrollJumpWatch): Sample | null {
  if (!root.isConnected) return null;
  const view = root.getBoundingClientRect();
  if (view.height <= 0) return null;
  let top: { key: string; offset: number } | null = null;
  const visible: string[] = [];
  for (const row of root.querySelectorAll<HTMLElement>('.transcript-virtual-row')) {
    const rect = row.getBoundingClientRect();
    if (rect.height <= 0 || rect.bottom <= view.top + 1 || rect.top >= view.bottom) continue;
    top ??= { key: rowKey(row), offset: rect.top - view.top };
    if (visible.length < VISIBLE_KEYS) visible.push(rowKey(row));
  }
  if (!top) return null;
  return {
    session: watch.sessionKey(),
    key: top.key,
    offset: top.offset,
    scrollTop: root.scrollTop,
    scrollHeight: root.scrollHeight,
    clientHeight: root.clientHeight,
    following: watch.following(),
    visible,
  };
}

function offsetOf(root: HTMLElement, key: string): number | null {
  for (const row of root.querySelectorAll<HTMLElement>('.transcript-virtual-row')) {
    if (rowKey(row) !== key) continue;
    return row.getBoundingClientRect().top - root.getBoundingClientRect().top;
  }
  return null;
}

const place = (sample: Sample) => ({
  scrollTop: Math.round(sample.scrollTop),
  scrollHeight: Math.round(sample.scrollHeight),
  clientHeight: Math.round(sample.clientHeight),
  anchorKey: sample.key,
  anchorOffset: Math.round(sample.offset),
});

function writeDesktopLog(record: Record<string, unknown>): void {
  (
    globalThis as { mixdogDesktop?: { rendererDiagnostic?(payload: unknown): void } }
  ).mixdogDesktop?.rendererDiagnostic?.(record);
}

/** While on: each scroll event and each frame, how far the row at the top of `root` moved. A move past `JUMP_PX` with
 *  no reader input, from a view that was not following its end, is written as one record. Returns the detach. */
export function watchScrollJumps(root: HTMLElement, watch: ScrollJumpWatch): () => void {
  const view = root.ownerDocument.defaultView;
  if (!view) return () => {};
  let previous: Sample | null = null;
  const check = () => {
    const now = sampleOf(root, watch);
    const before = previous;
    previous = now;
    const wasExcused = excused.delete(root);
    if (!now || !before || before.session !== now.session) return;
    const moved = before.key === now.key ? now.offset : offsetOf(root, before.key);
    const delta = moved === null ? before.scrollTop - now.scrollTop : moved - before.offset;
    if (Math.abs(delta) <= JUMP_PX || before.following || wasExcused || watch.readerInput()) return;
    (watch.write ?? writeDesktopLog)({
      kind: 'scroll-jump',
      at: Date.now(),
      session: now.session,
      delta: Math.round(delta),
      following: now.following,
      before: place(before),
      after: place(now),
      events: recentEvents(),
      visible: now.visible,
    });
  };
  const onFocus = (event: FocusEvent) => {
    const target = event.target;
    if (target instanceof HTMLElement) noteScrollJumpEvent('focus', target.className || target.tagName);
  };
  let frame = 0;
  const tick = () => {
    check();
    frame = view.requestAnimationFrame(tick);
  };
  root.addEventListener('scroll', check, { passive: true });
  root.addEventListener('focusin', onFocus);
  frame = view.requestAnimationFrame(tick);
  return () => {
    view.cancelAnimationFrame(frame);
    root.removeEventListener('scroll', check);
    root.removeEventListener('focusin', onFocus);
  };
}
