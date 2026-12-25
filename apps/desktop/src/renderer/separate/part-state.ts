import {
  type SeparateHandover,
  type SeparatePanelKind,
  type SeparatePart,
  separateKey,
} from '../../shared/separate-window';
import { collectPanels, type PanelPart, panelsIn } from './conversation-panels';
import { loadSeparateSurface, separateSurfaceNow } from './surfaces';
import type { SeparateSurface } from './surface';

/** What `part` holds that its window cannot read by itself; nothing where that cannot be told. */
export async function collectPart(part: SeparatePart): Promise<SeparateHandover> {
  const closed = closedParts().get(separateKey(part));
  const [handover, panels] = await Promise.all([
    collectOne(part),
    part.kind === 'conversation' && !(closed && panelsIn(closed.handover))
      ? collectPanels(part.sessionId, collectOne)
      : null,
  ]);
  return panels ? { ...handover, panels } : handover;
}

async function collectOne(part: SeparatePart): Promise<SeparateHandover> {
  const waiting = takeClosedHandover(separateKey(part));
  if (waiting) return waiting;
  if (part.kind === 'terminal' || part.kind === 'browser' || part.kind === 'visualize')
    reopenPanel(part.kind, part.sessionId);
  try {
    return (await (await loadSeparateSurface(part.kind))?.collect(part)) ?? {};
  } catch {
    return {};
  }
}

/** `along` are the panels that left with a conversation: one that does not come back with it is this window's as well.
 *  Done at the call where the parts are loaded. */
export async function restorePart(
  part: SeparatePart,
  handover: SeparateHandover,
  along: readonly SeparatePart[] = []
): Promise<void> {
  const held = part.kind === 'conversation' ? (panelsIn(handover)?.held ?? []) : [];
  await Promise.all([
    restoreOne(part, handover),
    ...held.map((panel) => restoreOne(panel.part, panel.handover)),
    ...along
      .filter(({ kind }) => !held.some((panel) => panel.part.kind === kind))
      .map((panel) => restoreOne(panel, {})),
  ]);
}

function restoreOne(part: SeparatePart, handover: SeparateHandover): Promise<void> | undefined {
  const restore = (surface: SeparateSurface) => {
    try {
      surface.restore(part, handover);
    } catch {
      // The part is shown all the same, as the core has it.
    }
  };
  // What waited of it is older.
  if (closedParts().has(separateKey(part))) changeClosed((next) => next.delete(separateKey(part)));
  const surface = separateSurfaceNow(part.kind);
  if (!surface) return loadSeparateSurface(part.kind)?.then(restore, () => {});
  restore(surface);
  return undefined;
}

/** A part that was closed with its window, and what it had there: that waits until the part is opened again. */
interface ClosedPart {
  part: SeparatePart;
  handover: SeparateHandover;
  along: readonly PanelPart[];
}

/** Outlives a reload of the page, as the windows do. */
const CLOSED_PARTS_KEY = 'mixdog.desktop.closed-parts.v1';
let closedNow: ReadonlyMap<string, ClosedPart> | null = null;

function closedParts(): ReadonlyMap<string, ClosedPart> {
  if (closedNow) return closedNow;
  closedNow = new Map();
  const bridge = window.mixdogDesktop?.separate;
  if (!bridge || bridge.self) return closedNow;
  try {
    const stored = JSON.parse(window.sessionStorage.getItem(CLOSED_PARTS_KEY) || '[]') as ClosedPart[];
    closedNow = new Map(stored.map((entry) => [separateKey(entry.part), entry]));
  } catch {
    // Nothing waits.
  }
  for (const entry of closedNow.values()) loadFor(entry);
  return closedNow;
}

function changeClosed(change: (next: Map<string, ClosedPart>) => void): void {
  const next = new Map(closedParts());
  change(next);
  closedNow = next;
  try {
    if (next.size) window.sessionStorage.setItem(CLOSED_PARTS_KEY, JSON.stringify([...next.values()]));
    else window.sessionStorage.removeItem(CLOSED_PARTS_KEY);
  } catch {
    // Too much for the store: it waits for as long as this page does.
  }
}

/** Loaded ahead: the part is restored before it is drawn. */
function loadFor({ part, handover, along }: ClosedPart): void {
  const kinds = [part, ...(panelsIn(handover)?.held ?? []).map((panel) => panel.part), ...along].map(
    ({ kind }) => kind
  );
  for (const kind of new Set(kinds)) loadSeparateSurface(kind)?.catch(() => {});
}

export function keepClosedPart(entry: ClosedPart): void {
  changeClosed((next) => {
    for (const { part } of panelsIn(entry.handover)?.held ?? []) next.delete(separateKey(part));
    next.set(separateKey(entry.part), entry);
  });
  loadFor(entry);
  const { part, handover } = entry;
  void loadSeparateSurface(part.kind)?.then(
    (surface) => {
      if (closedParts().get(separateKey(part)) === entry) surface.keep?.(part, handover);
    },
    () => {}
  );
}

/** What the closed part had, for a window it goes to now; null for a part that is not waiting. */
export function takeClosedHandover(key: string): SeparateHandover | null {
  const entry = closedParts().get(key);
  if (!entry) return null;
  changeClosed((next) => next.delete(key));
  return entry.handover;
}

type Reopened = (part: SeparatePart, handover: SeparateHandover) => void;
let reopened: Reopened | null = null;
/** Told of a conversation or the Studio that this window is about to show again. */
export function onReopened(listener: Reopened | null): void {
  reopened = listener;
}

/** Called before this window shows the conversation or the Studio `key`. */
export function reopenTab(key: string): void {
  const entry = closedParts().get(key);
  if (!entry) return;
  changeClosed((next) => next.delete(key));
  void restorePart(entry.part, entry.handover, entry.along);
  reopened?.(entry.part, entry.handover);
}

/** Called before this window shows the panel, all of it that waits: closed by itself, or with its conversation. */
export function reopenPanel(kind: SeparatePanelKind, sessionId: string): void {
  for (const [key, { part, handover, along }] of closedParts()) {
    if (!('sessionId' in part) || part.sessionId !== sessionId) continue;
    if (part.kind === kind) {
      changeClosed((next) => next.delete(key));
      void restoreOne(part, handover);
    } else if (part.kind === 'conversation') {
      const panels = panelsIn(handover);
      const own = panels?.held.find((panel) => panel.part.kind === kind);
      const left = own ? null : along.find((panel) => panel.kind === kind);
      if (!own && !left) continue;
      const rest = {
        part,
        handover: panels
          ? { ...handover, panels: { ...panels, held: panels.held.filter((panel) => panel !== own) } }
          : handover,
        along: along.filter((panel) => panel.kind !== kind),
      };
      changeClosed((next) => next.set(key, rest));
      if (own) void restoreOne(own.part, own.handover);
      else if (left) void restoreOne(left, {});
    }
  }
}

/** The panels of a session that were closed whole, each in its own window. */
export const closedPanels = (sessionId: string): SeparatePanelKind[] =>
  [...closedParts().values()].flatMap(({ part }) =>
    (part.kind === 'terminal' || part.kind === 'browser' || part.kind === 'visualize') &&
    part.sessionId === sessionId &&
    !part.tabIds
      ? [part.kind]
      : []
  );

/** Test seam: forgets what was read from this page's store. */
export function resetClosedParts(): void {
  closedNow = null;
}
