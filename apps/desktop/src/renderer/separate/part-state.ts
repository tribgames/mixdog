import {
  type SeparateHandover,
  type SeparatePanelKind,
  type SeparatePart,
  separateKey,
} from '../../shared/separate-window';
import type { NavigationSelection } from '../nav-types';
import { collectPanels, type PanelPart, panelsIn } from './conversation-panels';
import { conversationTab, draftOf } from './draft-part';
import { loadSeparateSurface, separateSurfaceNow } from './surfaces';
import type { SeparateReturn, SeparateSurface } from './surface';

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

function restoreOne(
  part: SeparatePart,
  handover: SeparateHandover,
  how: SeparateReturn = 'shown'
): Promise<void> | undefined {
  const restore = (surface: SeparateSurface) => {
    try {
      surface.restore(part, handover, how);
    } catch {
      // The part is shown all the same, as the core has it.
    }
    // What waited of it was this, or older.
    if (closedParts().has(separateKey(part))) changeClosed((next) => next.delete(separateKey(part)));
  };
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
  return closedNow;
}

let panelsChanged = (): void => undefined;
/** Told of each panel that is closed whole, and of each that is no longer. */
export function onClosedPanels(listener: () => void): void {
  panelsChanged = listener;
}
const panelKeys = (parts: ReadonlyMap<string, ClosedPart>): string =>
  [...parts].flatMap(([key, { part }]) => (part.kind === 'conversation' ? [] : [key])).join();

function changeClosed(change: (next: Map<string, ClosedPart>) => void): void {
  const before = closedParts();
  const next = new Map(before);
  change(next);
  closedNow = next;
  try {
    if (next.size) window.sessionStorage.setItem(CLOSED_PARTS_KEY, JSON.stringify([...next.values()]));
    else window.sessionStorage.removeItem(CLOSED_PARTS_KEY);
  } catch {
    // Too much for the store: it waits for as long as this page does.
  }
  if (panelKeys(before) !== panelKeys(next)) panelsChanged();
}

const partsOf = ({ part, handover, along }: ClosedPart): SeparatePart[] => [
  part,
  ...(panelsIn(handover)?.held ?? []).map((panel) => panel.part),
  ...along,
];

/** Null once what restores these parts is loaded. */
function loadParts(parts: readonly SeparatePart[]): Promise<unknown> | null {
  const missing = [...new Set(parts.map(({ kind }) => kind))].flatMap((kind) =>
    separateSurfaceNow(kind) ? [] : (loadSeparateSurface(kind) ?? [])
  );
  return missing.length ? Promise.all(missing) : null;
}

/** A closed part is restored before it is drawn: what does that is loaded ahead, with that of `others`. */
export const loadClosedParts = (others: readonly SeparatePart[]): Promise<unknown> | null =>
  loadParts([...[...closedParts().values()].flatMap(partsOf), ...others]);

/** Runs `restore` at the call where the parts are loaded. Without them, what they had goes on waiting. */
function restoreLoaded(parts: readonly SeparatePart[], restore: () => void): void {
  const loading = loadParts(parts);
  if (loading) loading.then(restore, () => {});
  else restore();
}

export function keepClosedPart(entry: ClosedPart): void {
  changeClosed((next) => {
    for (const { part } of panelsIn(entry.handover)?.held ?? []) next.delete(separateKey(part));
    next.set(separateKey(entry.part), entry);
  });
  loadParts(partsOf(entry))?.catch(() => {});
  const { part, handover } = entry;
  restoreLoaded([part], () => {
    if (closedParts().get(separateKey(part)) === entry) separateSurfaceNow(part.kind)?.store?.(part, handover);
  });
}

/** The session was deleted: none of its closed parts is opened again. */
export function forgetClosedParts(sessionId: string): void {
  const keys = [...closedParts()].flatMap(([key, { part }]) =>
    'sessionId' in part && part.sessionId === sessionId ? [key] : []
  );
  if (!keys.length) return;
  changeClosed((next) => {
    for (const key of keys) next.delete(key);
  });
}

/** Closes the tabs `part` had in its window as their own ✕ does. */
export async function endPart(part: SeparatePart, handover: SeparateHandover): Promise<void> {
  try {
    await (await loadSeparateSurface(part.kind))?.end?.(part, handover);
  } catch {
    // What could not be closed is listed again.
  }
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
  restoreLoaded(partsOf(entry), () => {
    if (closedParts().get(key) !== entry) return;
    void restorePart(entry.part, entry.handover, entry.along);
    reopened?.(entry.part, entry.handover);
  });
}

/** A draft that was closed with its window and stands in no list: the next new task goes on with it. */
export function reopenDraft(): NavigationSelection | null {
  for (const [key, { part }] of closedParts()) {
    if (part.kind !== 'conversation' || !draftOf(part.sessionId)) continue;
    reopenTab(key);
    return conversationTab(part.sessionId);
  }
  return null;
}

/** Called before this window shows the panel, all of it that waits: closed by itself, or with its conversation. */
export function reopenPanel(kind: SeparatePanelKind, sessionId: string, how?: SeparateReturn): void {
  const waits = [...closedParts().values()].some((entry) =>
    partsOf(entry).some((part) => part.kind === kind && 'sessionId' in part && part.sessionId === sessionId)
  );
  if (waits) restoreLoaded([{ kind, sessionId }], () => restorePanel(kind, sessionId, how));
}

function restorePanel(kind: SeparatePanelKind, sessionId: string, how?: SeparateReturn): void {
  for (const [key, { part, handover, along }] of closedParts()) {
    if (!('sessionId' in part) || part.sessionId !== sessionId) continue;
    if (part.kind === kind) {
      void restoreOne(part, handover, how);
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
      if (own) void restoreOne(own.part, own.handover);
      else if (left) void restoreOne(left, {});
      changeClosed((next) => next.set(key, rest));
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
