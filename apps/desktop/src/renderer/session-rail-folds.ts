// The session panel's folds, remembered per session (which categories and
// to-do groups the user folded or opened against their default), and the
// order of its categories and the ones the user hid, both this device's.
import {
  type MouseEvent,
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  useSyncExternalStore,
} from 'react';
import { OPEN_MODEL_PICKER_EVENT, requestOpenModelPicker } from './model-picker-event';
import { catchUpClocks } from './use-clock';

/** The panel's categories, in the order a panel nobody arranged shows them. */
export const SESSION_RAIL_CATEGORIES = [
  'info',
  'context',
  'goal',
  'todo',
  'agents',
  'shells',
  'outputs',
  'changes',
  'git',
] as const;
export type SessionRailCategory = (typeof SESSION_RAIL_CATEGORIES)[number];

/** The categories a session's panel shows folded until the user opens them; the others start open. */
const FOLDED_BY_DEFAULT: readonly SessionRailCategory[] = ['agents', 'shells', 'changes', 'git'];

const SESSION_RAIL_ORDER_KEY = 'mixdog.desktop.session-rail-order.v1';
const SESSION_RAIL_HIDDEN_KEY = 'mixdog.desktop.session-rail-hidden.v1';

/** The stored arrangement, completed with the categories it does not name (a
 *  category added since it was written): each takes its default place, right
 *  above the first category after it by default that the arrangement holds
 *  (else right below the last one before it). */
export function sessionRailOrder(stored: unknown): SessionRailCategory[] {
  const known = Array.isArray(stored)
    ? stored.filter((id): id is SessionRailCategory => SESSION_RAIL_CATEGORIES.includes(id))
    : [];
  const order = [...new Set(known)];
  for (const [index, id] of SESSION_RAIL_CATEGORIES.entries()) {
    if (order.includes(id)) continue;
    const next = SESSION_RAIL_CATEGORIES.slice(index + 1).find((other) => order.includes(other));
    const previous = SESSION_RAIL_CATEGORIES.slice(0, index).findLast((other) => order.includes(other));
    let at = order.length;
    if (next) at = order.indexOf(next);
    else if (previous) at = order.indexOf(previous) + 1;
    order.splice(at, 0, id);
  }
  return order;
}

/** `moved` placed before or after `target`. */
function movedSessionRailOrder(
  order: readonly SessionRailCategory[],
  moved: SessionRailCategory,
  target: SessionRailCategory,
  after: boolean
): SessionRailCategory[] {
  if (moved === target) return [...order];
  const rest = order.filter((id) => id !== moved);
  rest.splice(rest.indexOf(target) + (after ? 1 : 0), 0, moved);
  return rest;
}

function storedText(key: string): string | null {
  try {
    return window.localStorage.getItem(key);
  } catch {
    return null;
  }
}

/** Hears another window's write of `key`, a cleared storage included. */
function onStoredElsewhere(key: string, listener: () => void): () => void {
  const stored = (event: StorageEvent) => {
    if (event.key === key || event.key === null) listener();
  };
  window.addEventListener('storage', stored);
  return () => window.removeEventListener('storage', stored);
}

/** One choice of this device for every pane's panel in every window: each read is the stored one (parsed once per
 *  stored text), so a change made here starts from what another window chose. */
function deviceChoice<T>(key: string, parse: (stored: unknown) => T) {
  let held: { raw: string | null; value: T } | null = null;
  /** A choice that could not be stored holds in memory for this window. */
  let unstored: { value: T } | null = null;
  const listeners = new Set<() => void>();
  return {
    now(): T {
      if (unstored) return unstored.value;
      const raw = storedText(key);
      if (!held || held.raw !== raw) {
        let stored: unknown = null;
        try {
          stored = JSON.parse(raw || 'null');
        } catch {
          // An unreadable choice is the default one.
        }
        held = { raw, value: parse(stored) };
      }
      return held.value;
    },
    set(value: T): void {
      try {
        window.localStorage.setItem(key, JSON.stringify(value));
        unstored = null;
      } catch {
        unstored = { value };
      }
      for (const listener of listeners) listener();
    },
    subscribe(listener: () => void): () => void {
      listeners.add(listener);
      const stop = onStoredElsewhere(key, () => {
        unstored = null;
        listener();
      });
      return () => {
        listeners.delete(listener);
        stop();
      };
    },
  };
}

const railOrder = deviceChoice(SESSION_RAIL_ORDER_KEY, sessionRailOrder);

/** The arrangement now (what a cancelled drag puts back). */
export function sessionRailOrderNow(): readonly SessionRailCategory[] {
  return railOrder.now();
}

export function moveSessionRailCategory(moved: SessionRailCategory, target: SessionRailCategory, after: boolean): void {
  setSessionRailOrder(movedSessionRailOrder(railOrder.now(), moved, target, after));
}

export function setSessionRailOrder(order: readonly SessionRailCategory[]): void {
  const next = sessionRailOrder(order);
  if (next.every((id, index) => id === railOrder.now()[index])) return;
  railOrder.set(next);
}

export function useSessionRailOrder(): readonly SessionRailCategory[] {
  return useSyncExternalStore(railOrder.subscribe, railOrder.now, railOrder.now);
}

// The sections the user hid, not the ones shown: one added to the app later shows.
const hiddenSections = deviceChoice<readonly SessionRailCategory[]>(SESSION_RAIL_HIDDEN_KEY, (stored) =>
  SESSION_RAIL_CATEGORIES.filter((id) => Array.isArray(stored) && stored.includes(id))
);

export function isSessionRailSectionShown(category: SessionRailCategory): boolean {
  return !hiddenSections.now().includes(category);
}

export function toggleSessionRailSection(category: SessionRailCategory): void {
  const hidden = hiddenSections.now();
  hiddenSections.set(SESSION_RAIL_CATEGORIES.filter((id) => (id === category) !== hidden.includes(id)));
}

export function useHiddenSessionRailSections(): readonly SessionRailCategory[] {
  return useSyncExternalStore(hiddenSections.subscribe, hiddenSections.now, hiddenSections.now);
}

export const SESSION_RAIL_FOLDS_KEY = 'mixdog.desktop.session-rail-folds.v2';
/** The folds every New Task draft's panel shares (no session id starts with a NUL). */
export const SESSION_RAIL_DRAFT_FOLDS = '\u0000new-task';
/** Sessions remembered, the most recently changed kept. */
const REMEMBERED_SESSIONS = 200;

/** A category keeps its default until the user folds it (`closed`) or opens one folded by default (`opened`); a
 *  to-do fold is held once it was set (`groups`). */
type SessionFolds = { closed: SessionRailCategory[]; opened: SessionRailCategory[]; groups: Record<string, boolean> };

const storedFolds = (): string => storedText(SESSION_RAIL_FOLDS_KEY) || '{}';

function parseAll(raw: string): Record<string, SessionFolds> {
  try {
    const stored: unknown = JSON.parse(raw);
    return stored && typeof stored === 'object' && !Array.isArray(stored)
      ? (stored as Record<string, SessionFolds>)
      : {};
  } catch {
    return {};
  }
}

// One record per session for every panel and island that shows it: each read
// is the stored one (parsed once per stored text, so a snapshot keeps its
// identity), each write starts from it, and every reader hears every write.
let parsedRaw = '';
let parsed: Record<string, SessionFolds> = {};
const snapshots = new Map<string, SessionFolds>();
/** A session that is not stored (none yet): its folds hold in memory. */
const unstored = new Map<string, SessionFolds>();
const foldListeners = new Set<() => void>();
const EMPTY_FOLDS: SessionFolds = { closed: [], opened: [], groups: {} };

function foldsOf(sessionId: string): SessionFolds {
  const memory = unstored.get(sessionId);
  if (memory || !sessionId) return memory ?? EMPTY_FOLDS;
  const raw = storedFolds();
  if (raw !== parsedRaw) {
    parsedRaw = raw;
    parsed = parseAll(raw);
    snapshots.clear();
  }
  let folds = snapshots.get(sessionId);
  if (!folds) {
    const stored = parsed[sessionId];
    if (!stored) return EMPTY_FOLDS;
    folds = {
      closed: Array.isArray(stored?.closed) ? stored.closed : [],
      opened: Array.isArray(stored?.opened) ? stored.opened : [],
      groups: stored?.groups && typeof stored.groups === 'object' ? stored.groups : {},
    };
    snapshots.set(sessionId, folds);
  }
  return folds;
}

function changeFolds(sessionId: string, change: (current: SessionFolds) => SessionFolds): void {
  const next = change(foldsOf(sessionId));
  if (!sessionId) {
    unstored.set(sessionId, next);
  } else {
    const all = parseAll(storedFolds());
    delete all[sessionId];
    all[sessionId] = next;
    const ids = Object.keys(all);
    for (const id of ids.slice(0, Math.max(0, ids.length - REMEMBERED_SESSIONS))) delete all[id];
    try {
      window.localStorage.setItem(SESSION_RAIL_FOLDS_KEY, JSON.stringify(all));
      unstored.delete(sessionId);
    } catch {
      // Unstorable: the folds hold in memory for this renderer.
      unstored.set(sessionId, next);
    }
    snapshots.set(sessionId, next);
  }
  for (const listener of foldListeners) listener();
}

function subscribeFolds(listener: () => void): () => void {
  foldListeners.add(listener);
  const stop = onStoredElsewhere(SESSION_RAIL_FOLDS_KEY, listener);
  return () => {
    foldListeners.delete(listener);
    stop();
  };
}

/** A model picker request while Info is folded: the panel takes it, unfolds
 *  Info and asks again once Info's Model row is mounted and listening (a
 *  child's effects run before this one's). */
export function useFoldedModelPickerRequest(answers: boolean, infoOpen: boolean, openInfo: () => void): void {
  const [requested, setRequested] = useState(false);
  const open = useRef(openInfo);
  open.current = openInfo;
  useEffect(() => {
    if (!answers || infoOpen) return undefined;
    const onRequest = (event: Event) => {
      if (event.defaultPrevented) return;
      event.preventDefault();
      setRequested(true);
      open.current();
    };
    window.addEventListener(OPEN_MODEL_PICKER_EVENT, onRequest);
    return () => window.removeEventListener(OPEN_MODEL_PICKER_EVENT, onRequest);
  }, [answers, infoOpen]);
  useEffect(() => {
    if (!requested || !infoOpen) return;
    setRequested(false);
    requestOpenModelPicker();
  }, [requested, infoOpen]);
}

/** A fold's head pressed with the pointer gives its focus up: kept, the next key pressed anywhere would ring it as
 *  keyboard focus. A head reached by keyboard (a click of no pointer) keeps it. */
export function releasePointerFocus(event: MouseEvent<HTMLElement>): void {
  if (event.detail > 0) event.currentTarget.blur();
}

function isCategoryOpen(folds: SessionFolds, category: SessionRailCategory): boolean {
  return FOLDED_BY_DEFAULT.includes(category) ? folds.opened.includes(category) : !folds.closed.includes(category);
}

export function useSessionRailFolds(sessionId: string) {
  const folds = useSyncExternalStore(
    subscribeFolds,
    () => foldsOf(sessionId),
    () => foldsOf(sessionId)
  );
  // A fold moves what stands below it into sight.
  // biome-ignore lint/correctness/useExhaustiveDependencies: the folds are the trigger
  useLayoutEffect(catchUpClocks, [folds]);
  const update = useCallback(
    (change: (current: SessionFolds) => SessionFolds) => changeFolds(sessionId, change),
    [sessionId]
  );
  const toggle = useCallback(
    (category: SessionRailCategory) =>
      update((current) => {
        const field = FOLDED_BY_DEFAULT.includes(category) ? 'opened' : 'closed';
        const list = current[field];
        return {
          ...current,
          [field]: list.includes(category) ? list.filter((id) => id !== category) : [...list, category],
        };
      }),
    [update]
  );
  const setGroups = useCallback(
    (groups: Record<string, boolean>) =>
      update((current) => ({ ...current, groups: { ...current.groups, ...groups } })),
    [update]
  );
  return {
    isOpen: (category: SessionRailCategory) => isCategoryOpen(folds, category),
    toggle,
    /** A to-do fold as the user left it, `byDefault` until they set it. */
    groupOpen: (key: string, byDefault: boolean) => folds.groups[key] ?? byDefault,
    setGroups,
  };
}
