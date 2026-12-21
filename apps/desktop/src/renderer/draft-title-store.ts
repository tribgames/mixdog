import { useSyncExternalStore } from 'react';
import { normalizeSessionTitle } from '../shared/session-title.mjs';
import { t } from './i18n';

/** Titles the user gave New task drafts before their first prompt, by the
 *  draft tab's key (`new:<draftId>`). In memory only: a draft keeps its title
 *  until it promotes to a session or its tab leaves every pane. */
const titles = new Map<string, string>();
const listeners = new Set<() => void>();
let snapshot: ReadonlyMap<string, string> = new Map();

function publish(): void {
  snapshot = new Map(titles);
  for (const listener of listeners) listener();
}

export function draftTitle(draftKey: string): string {
  return titles.get(draftKey) ?? '';
}

/** Sets the draft's title; an empty one, or the default "New task" label,
 *  drops it so the draft reads as a plain New task again. */
export function setDraftTitle(draftKey: string, title: string): void {
  if (!draftKey) return;
  const next = normalizeSessionTitle(title, '');
  const custom = next && next !== t('New task') ? next : '';
  if (draftTitle(draftKey) === custom) return;
  if (custom) titles.set(draftKey, custom);
  else titles.delete(draftKey);
  publish();
}

/** The draft's title, handed over once: the draft no longer carries it. */
export function takeDraftTitle(draftKey: string): string {
  const title = draftTitle(draftKey);
  if (title) {
    titles.delete(draftKey);
    publish();
  }
  return title;
}

/** Drops the titles of drafts `live` no longer reports. */
export function retainDraftTitles(live: (draftKey: string) => boolean): void {
  let changed = false;
  for (const draftKey of [...titles.keys()]) {
    if (live(draftKey)) continue;
    titles.delete(draftKey);
    changed = true;
  }
  if (changed) publish();
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

const readSnapshot = () => snapshot;

export function useDraftTitles(): ReadonlyMap<string, string> {
  return useSyncExternalStore(subscribe, readSnapshot, readSnapshot);
}
