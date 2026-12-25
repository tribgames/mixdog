import { useSyncExternalStore } from 'react';

import type { VisualizePaneView, VisualizeTabView } from '../shared/visualize';
import { parseVisualizeTweaks, sanitizeTweakValue, type VisualizeTweak } from '../shared/visualize-tweaks';

export type VisualizeTweakDefs = { tweaks: VisualizeTweak[] } | { error: string };

const paneKey = (sessionId: string, tabId: string, pane: number): string => `${sessionId}\0${tabId}\0${pane}`;
const valuesKey = (sessionId: string, tabId: string, pane: number, version: number): string =>
  `${paneKey(sessionId, tabId, pane)}\0${version}`;

/** The version a pane's values belong to: a kept version's number, else the
 *  tab's newest (the live files). */
export const visualizeTweakVersion = (tab: VisualizeTabView, pane: VisualizePaneView): number =>
  pane.version ?? tab.versions?.at(-1)?.n ?? 0;

let defs = new Map<string, VisualizeTweakDefs>();
let values = new Map<string, Record<string, string>>();
/** Panes whose declared controls are remembered, the least recently declared going first: a page declares them again as it
 *  loads. */
const TWEAK_DEFS_LIMIT = 64;
/** Versions of panes whose changed values are remembered: the user's own choices, a few short texts each. */
const TWEAK_VALUES_LIMIT = 256;
let revision = 0;

/** A copy of `map` with `key` last, without its oldest entries past `limit`. */
function withRecent<V>(map: ReadonlyMap<string, V>, key: string, value: V, limit: number): Map<string, V> {
  const next = new Map(map);
  next.delete(key);
  next.set(key, value);
  while (next.size > limit) next.delete(next.keys().next().value as string);
  return next;
}
const listeners = new Set<() => void>();

function changed(): void {
  revision += 1;
  for (const listener of listeners) listener();
}

/** Re-renders on any tweak change; the value is only a change counter. */
export function useVisualizeTweaksRevision(): number {
  return useSyncExternalStore(
    (listener) => {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    () => revision,
    () => 0
  );
}

/** A page reported its `mx-tweaks` block text (null: it has none). */
export function setVisualizeTweakDefs(
  sessionId: string,
  tabId: string,
  pane: number,
  raw: string | null
): VisualizeTweakDefs | null {
  const key = paneKey(sessionId, tabId, pane);
  const next = raw === null ? null : parseVisualizeTweaks(raw);
  if (next) defs = withRecent(defs, key, next, TWEAK_DEFS_LIMIT);
  else {
    defs = new Map(defs);
    defs.delete(key);
  }
  changed();
  return next;
}

/** The controls the pane declared; empty when none or malformed. */
export function visualizePaneTweaks(sessionId: string, tabId: string, pane: number): VisualizeTweak[] {
  const found = defs.get(paneKey(sessionId, tabId, pane));
  return found && 'tweaks' in found ? found.tweaks : [];
}

export function visualizeTweakValues(
  sessionId: string,
  tabId: string,
  pane: number,
  version: number
): Record<string, string> {
  return values.get(valuesKey(sessionId, tabId, pane, version)) ?? {};
}

/** Set one control; an unacceptable value is refused. A value equal to the
 *  default is stored as no override. */
export function setVisualizeTweakValue(
  sessionId: string,
  tabId: string,
  pane: number,
  version: number,
  tweak: VisualizeTweak,
  raw: unknown
): boolean {
  const value = sanitizeTweakValue(tweak, raw);
  if (value === null) return false;
  const key = valuesKey(sessionId, tabId, pane, version);
  const next = { ...(values.get(key) ?? {}) };
  if (value === tweak.default) delete next[tweak.id];
  else next[tweak.id] = value;
  if (Object.keys(next).length) values = withRecent(values, key, next, TWEAK_VALUES_LIMIT);
  else {
    values = new Map(values);
    values.delete(key);
  }
  changed();
  return true;
}

/** Back to the defaults: one control, or all of the pane's. */
export function resetVisualizeTweaks(
  sessionId: string,
  tabId: string,
  pane: number,
  version: number,
  id?: string
): void {
  const key = valuesKey(sessionId, tabId, pane, version);
  const current = values.get(key);
  if (!current) return;
  const map = new Map(values);
  if (id === undefined) map.delete(key);
  else {
    const { [id]: _dropped, ...rest } = current;
    if (Object.keys(rest).length) map.set(key, rest);
    else map.delete(key);
  }
  values = map;
  changed();
}

/** The values the user set on the session's pages, by the key they are kept under. */
export function visualizeTweakValuesOf(sessionId: string): Array<[string, Record<string, string>]> {
  return [...values].filter(([key]) => key.startsWith(`${sessionId}\0`));
}

/** The session's values as another window left them, in place of those held here for the tabs `moved` names. */
export function takeVisualizeTweakValues(
  sessionId: string,
  taken: ReadonlyArray<[string, Record<string, string>]>,
  moved: (tabId: string) => boolean
): void {
  const kept = [...values].filter(([key]) => {
    const [session, tab] = key.split('\0');
    return session !== sessionId || !moved(tab);
  });
  values = new Map([...kept, ...taken]);
  changed();
}

function dropTweaks(shouldDrop: (key: string) => boolean): void {
  const nextDefs = new Map([...defs].filter(([key]) => !shouldDrop(key)));
  const nextValues = new Map([...values].filter(([key]) => !shouldDrop(key)));
  if (nextDefs.size === defs.size && nextValues.size === values.size) return;
  defs = nextDefs;
  values = nextValues;
  changed();
}

/** A tab closed (every pane), a compare pane went away (`fromPane`), or the
 *  session was deleted (no tab): what those panes declared and set goes. */
export function releaseVisualizeTweaks(sessionId: string, tabId?: string, fromPane = 0): void {
  dropTweaks((key) => {
    const [session, tab, pane] = key.split('\0');
    if (session !== sessionId) return false;
    return tabId === undefined || (tab === tabId && Number(pane) >= fromPane);
  });
}

/** Forgets what the pages of the named sessions declared; their values stay. */
export function dropVisualizeTweakDefs(drops: (sessionId: string) => boolean): void {
  const next = new Map([...defs].filter(([key]) => !drops(key.slice(0, key.indexOf('\0')))));
  if (next.size === defs.size) return;
  defs = next;
  changed();
}

export function visualizeTweakStats(): { defs: number; values: number } {
  return { defs: defs.size, values: values.size };
}

/** Reconcile a session's stored tweaks against its surviving `tabs`: drops any
 *  tab absent from `tabs` and any pane index `>= tab.panes.length`. */
export function pruneVisualizeTweaks(sessionId: string, tabs: readonly Pick<VisualizeTabView, 'id' | 'panes'>[]): void {
  if (!tabs.length) {
    releaseVisualizeTweaks(sessionId);
    return;
  }
  const paneCounts = new Map(tabs.map((tab) => [tab.id, tab.panes.length]));
  dropTweaks((key) => {
    const [session, tab, pane] = key.split('\0');
    if (session !== sessionId) return false;
    const count = paneCounts.get(tab);
    return count === undefined || Number(pane) >= count;
  });
}

/** Test seam. */
export function resetVisualizeTweakStore(): void {
  defs = new Map();
  values = new Map();
  changed();
}
/** Whether any pane of the tab declared (valid) tweaks. */
export const visualizeTabHasTweaks = (sessionId: string, tab: VisualizeTabView): boolean =>
  tab.panes.some((_, index) => visualizePaneTweaks(sessionId, tab.id, index).length > 0);
