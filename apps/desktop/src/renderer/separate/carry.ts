// A part held by its title, its tab or its row: inside its strip or its window it is moved as before, clear of it it stands
// in a window of its own, under the pointer from then on.
import type { PointerEvent as ReactPointerEvent } from 'react';

import {
  type SeparateBegun,
  type SeparateCarry,
  type SeparateHandover,
  type SeparatePart,
  type SeparatePoint,
  separateKey,
} from '../../shared/separate-window';
import { holdAppDrag } from '../app-drag';
import { type Aim, aimAt, atAnEdge, type Landing, markPlace } from './aim';
import { carriesNative, type InnerCarry } from './native-carry';
import { keepClosed, outPart, panelShut, separateWindows } from './out-parts';
import { collectPart, restorePart } from './part-state';
import { canSeparate, loadSeparateSurface } from './surfaces';
import './carry.css';

const BEGIN_PX = 10;
const OPENS_BEGIN_PX = 4;
const CLEAR_PX = 15;
const CLEAR_TOUCH_PX = 50;
/** How far into a window the pointer holds it, where what was grabbed has no place in it. */
const LOOSE_GRIP = { x: 60, y: 18 };
/** A window can be narrower than the part it is made of: the pointer stays on its title. */
const GRIP_REACH_PX = 200;

export interface Grip {
  part: SeparatePart;
  /** What stands where the part is: its picture fills the window at first. */
  from?: Element | null;
  /** Clear of this the part comes off; without one, past the window's edge. */
  strip?: Element | null;
  inner?: InnerCarry;
  /** A press alone opens it: only a drag makes its window ready, and let go where it came from it is as it was. */
  opens?: boolean;
}

type Workspace = Parameters<typeof aimAt>[3];
let workspace: Workspace | null = null;
/** The panes the held parts are aimed at. */
export function setCarryWorkspace(current: Workspace | null): void {
  workspace = current;
}

/** What each part leaves with, for the main window to wait for before it lets go of the part. */
const readings = new Map<string, Promise<SeparateHandover>>();
export function readPart(part: SeparatePart): Promise<SeparateHandover> {
  const reading = collectPart(part);
  readings.set(separateKey(part), reading);
  return reading;
}
export async function partRead(key: string): Promise<SeparateHandover> {
  const handover = await readings.get(key);
  readings.delete(key);
  return handover ?? {};
}

const landings = new Map<string, Landing>();
export function takeLanding(key: string): Landing | undefined {
  const landing = landings.get(key);
  landings.delete(key);
  return landing;
}

function aim(key: string, part: SeparatePart, point: SeparatePoint): Aim | null {
  return workspace ? aimAt(key, part, point, workspace) : null;
}

/** The part whose place is marked. */
let aimed = '';
function mark(key: string, target: Aim | null): void {
  markPlace(target);
  const next = target ? key : '';
  if (next === aimed) return;
  if (aimed) separateWindows()?.aimed(aimed, false);
  if (next) separateWindows()?.aimed(next, true);
  aimed = next;
}

/** The window of its conversation the held panel is over, and whether that takes it there. */
let heldIn: { window: string; takes: boolean } | null = null;

/** Marks the place under a window that is held over this one; null once it is not. Over its conversation's window
 *  (`within`), that window marks it, where `over` says that it takes it. */
export function holdOver(part: SeparatePart, over: SeparatePoint | null, within?: string): void {
  const key = separateKey(part);
  heldIn = within ? { window: within, takes: over !== null } : null;
  const point = within ? null : over;
  if (heldIn || key !== carried) mark(key, point && aim(key, part, point));
}

/** A window was let go over this one: it goes where the mark was, or stays. */
export function dropOver(part: SeparatePart, point: SeparatePoint, within?: string): void {
  const key = separateKey(part);
  mark(key, null);
  if (within) {
    separateWindows()?.putBack(key, { window: within });
    return;
  }
  const target = aim(key, part, point);
  if (!target) return;
  landings.set(key, target.landing);
  separateWindows()?.putBack(key, target.place);
}

/** What a part would have left with goes on here: it has no window after all. */
async function keepPart(part: SeparatePart, reading: Promise<SeparateHandover>): Promise<void> {
  await restorePart(part, await reading);
}

export function openPartWindow(part: SeparatePart): void {
  const api = separateWindows();
  if (!api) return;
  if (outPart(separateKey(part))) {
    api.focus(separateKey(part));
    return;
  }
  const reading = readPart(part);
  api.open(part, reading).catch(() => keepPart(part, reading));
}

/** The part this window's pointer carries. */
let carried = '';
let release: (() => void) | null = null;
/** The part ended while it was held. */
export function endCarryOf(key: string): void {
  if (carried === key) release?.();
}

const pointOf = ({ clientX, clientY }: { clientX: number; clientY: number }) => ({ x: clientX, y: clientY });

function clearOf(strip: DOMRect | undefined, off: number, { x, y }: SeparatePoint): boolean {
  if (!strip) return x < 0 || y < 0 || x >= window.innerWidth || y >= window.innerHeight;
  return x < strip.left - off || x > strip.right + off || y < strip.top - off || y > strip.bottom + off;
}

/** Just off its strip an item still moves along it, level with where it was grabbed, and not over what lies beside. */
function along(strip: DOMRect | undefined, start: SeparatePoint, at: SeparatePoint): SeparatePoint {
  if (!strip || !clearOf(strip, -1, at)) return at;
  return strip.width > strip.height
    ? { x: Math.max(strip.left, Math.min(at.x, strip.right - 1)), y: start.y }
    : { x: start.x, y: Math.max(strip.top, Math.min(at.y, strip.bottom - 1)) };
}

/** The pointer that went down on `grip` holds it until it is let go. */
export function hold(down: PointerEvent, grip: Grip): void {
  release?.();
  const api = separateWindows();
  if (!api) return;
  const { part, inner } = grip;
  const key = separateKey(part);
  const { pointerId, pointerType } = down;
  const start = pointOf(down);
  const strip = grip.strip?.getBoundingClientRect();
  const shut = part.kind !== 'conversation' && 'sessionId' in part && panelShut(part.kind, part.sessionId);
  const off = pointerType === 'touch' ? CLEAR_TOUCH_PX : CLEAR_PX;
  const begins = grip.opens ? OPENS_BEGIN_PX : BEGIN_PX;
  let ready = !grip.opens;
  let phase: 'pressed' | 'inside' | 'out' = 'pressed';
  let at = start;
  let begun: SeparateBegun | null = null;
  let dropped = false;
  /** Off the edges once: those it comes off beside do not take it straight back. */
  let free = false;
  /** Without a window under the pointer no event says that the part is back. */
  let canceled: () => void = () => {};
  let settleDrag: (() => void) | undefined;

  const root = document.documentElement;
  const abort = new window.AbortController();
  const listen = <K extends keyof WindowEventMap>(type: K, listener: (event: WindowEventMap[K]) => void) =>
    window.addEventListener(type, listener, { capture: true, signal: abort.signal });

  function end(): void {
    if (abort.signal.aborted) return;
    abort.abort();
    release = null;
    carried = '';
    mark(key, null);
    delete root.dataset.partHeld;
    settleDrag?.();
    // The window made ready for a part that stays.
    if (phase !== 'out') separateWindows()?.cancel();
    try {
      document.body.releasePointerCapture(pointerId);
    } catch {
      // Released with the pointer.
    }
    if (phase === 'pressed') return;
    const swallow = (event: MouseEvent) => {
      event.preventDefault();
      event.stopPropagation();
    };
    window.addEventListener('click', swallow, true);
    setTimeout(() => window.removeEventListener('click', swallow, true), 0);
  }
  const aimHere = (): Aim | null => {
    if (heldIn) return null;
    const target = aim(key, part, at);
    free ||= !target?.edge && !atAnEdge(at);
    return target?.edge && !free ? null : target;
  };
  const begin = () => {
    phase = 'inside';
    root.dataset.partHeld = '';
    settleDrag = holdAppDrag();
    try {
      // On the body: what was grabbed can leave the page while it is held.
      document.body.setPointerCapture(pointerId);
    } catch {
      // A pointer that is gone sends no more moves either.
    }
    inner?.begin(start);
  };
  const takeOut = () => {
    if (outPart(key)) {
      inner?.cancel();
      end();
      api.focus(key);
      return;
    }
    const box = grip.from?.getBoundingClientRect();
    inner?.cancel();
    phase = 'out';
    carried = key;
    const carry: SeparateCarry = {
      part,
      grip: box
        ? { x: Math.min(Math.max(start.x - box.left, 6), GRIP_REACH_PX), y: Math.max(start.y - box.top, 4) }
        : LOOSE_GRIP,
      ...(box?.width ? { from: { x: box.left, y: box.top, width: box.width, height: box.height } } : {}),
    };
    const reading = readPart(part);
    const stay = async () => {
      landings.delete(key);
      if (shut) keepClosed({ part, handover: await reading, along: [] });
      else await keepPart(part, reading);
    };
    canceled = () => {
      dropped = true;
      if (begun === 'on-release') void stay();
    };
    void api.begin(carry, reading).then(
      (answer) => {
        begun = answer;
        if (answer === 'open') end();
        else if (answer === 'on-release' && dropped) void stay();
      },
      () => {
        end();
        void stay();
      }
    );
  };
  const follow = (event: PointerEvent) => {
    at = pointOf(event);
    if (phase === 'pressed') {
      if (Math.hypot(at.x - start.x, at.y - start.y) <= begins) return;
      if (!ready) prepare(part);
      ready = true;
      if (!inner && !clearOf(strip, off, at)) return;
      begin();
    }
    if (phase === 'inside') {
      if (!clearOf(strip, off, at)) {
        inner?.move(along(strip, start, at));
        return;
      }
      takeOut();
      if (abort.signal.aborted) return;
    }
    if (pointerType !== 'mouse') api.move({ x: event.screenX, y: event.screenY });
    mark(key, aimHere());
  };
  const letGo = () => {
    if (phase === 'inside') inner?.drop(along(strip, start, at));
    if (phase === 'out') {
      const target = aimHere();
      if (grip.opens && strip && !target && !heldIn && !clearOf(strip, 0, at)) {
        cancel();
        return;
      }
      if (target) landings.set(key, target.landing);
      api.drop(heldIn?.takes ? { window: heldIn.window } : (target?.place ?? null));
    }
    end();
  };
  const cancel = () => {
    if (phase === 'inside') inner?.cancel();
    if (phase === 'out') {
      if (shut) landings.set(key, { to: 'shut' });
      api.cancel();
      canceled();
    }
    end();
  };

  listen('pointermove', (event) => {
    if (event.pointerId !== pointerId) return;
    // Its release was not heard, wherever that was.
    if (event.buttons === 0) cancel();
    else follow(event);
  });
  listen('pointerup', (event) => {
    if (event.pointerId !== pointerId) return;
    if (phase !== 'pressed') follow(event);
    letGo();
  });
  listen('pointercancel', (event) => {
    if (event.pointerId === pointerId) cancel();
  });
  listen('lostpointercapture', (event) => {
    // What a finger went down on gives it up to the body.
    if (event.pointerId === pointerId && event.target === document.body) cancel();
  });
  // Another window took the pointer, which the page hears of no sooner.
  listen('blur', (event) => {
    if (event.target === window) cancel();
  });
  listen('keydown', (event) => {
    if (event.key !== 'Escape' || phase === 'pressed') return;
    event.preventDefault();
    event.stopPropagation();
    cancel();
  });
  listen('dragstart', (event) => {
    if (carriesNative()) return;
    event.preventDefault();
    event.stopPropagation();
  });
  release = () => {
    if (phase === 'inside') inner?.cancel();
    end();
  };
  if (ready) prepare(part);
}

function prepare(part: SeparatePart): void {
  separateWindows()?.prepare(part);
  loadSeparateSurface(part.kind)?.catch(() => {});
}

/** The props of an element a part is taken out by; none where its kind has no window. `gripAt` says what the pointer went
 *  down on, null for nothing that is held. */
export function gripProps(
  kind: SeparatePart['kind'],
  gripAt: (target: Element, event: ReactPointerEvent<HTMLElement>) => Grip | null
): { onPointerDown?(event: ReactPointerEvent<HTMLElement>): void; 'data-part-grip'?: string } {
  if (!canSeparate(kind)) return {};
  return {
    'data-part-grip': kind,
    onPointerDown(event) {
      if (event.button !== 0 || !event.isPrimary) return;
      const grip = gripAt(event.target as Element, event);
      if (grip) hold(event.nativeEvent, grip);
    },
  };
}
