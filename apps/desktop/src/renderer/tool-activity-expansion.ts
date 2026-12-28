import { useEffect, useState } from 'react';
import type { TranscriptItem } from './desktop-types';
import { desktopToolActivitySurface } from './transcript-tool-core';
import { forgetShutWork } from './chosen-work';

/** Which groups of a turn's calls start open, as a press on their line opens
 *  them, each call shut: none, those with command runs or file changes, or all. */
export type ToolActivityExpansion = 'collapsed' | 'commands' | 'all';

const STORAGE_KEY = 'mixdog.desktop.tool-activity-expansion.v1';
const CHANGE_EVENT = 'mixdog:tool-activity-expansion';
const EXPANDING_CALLS = new Set([
  'shell',
  'bash',
  'bash_session',
  'shell_command',
  'job_wait',
  'git',
  'worktree',
  'edit',
  'apply_patch',
]);

/** The mode rows open by, and the key their remembered toggles live under:
 *  every Ctrl+O press starts a fresh view, so rows closed by hand in an
 *  earlier one never keep "everything" from opening. */
export interface ToolActivityView {
  /** `whole`: every call and thought is open, too. */
  mode: ToolActivityExpansion | 'whole';
  key: string;
}

// Ctrl+O flips this window's view without touching the saved setting.
let override: ToolActivityView | null = null;
let overrideCount = 0;
let currentView: ToolActivityView | null = null;

export function storedToolActivityExpansion(): ToolActivityExpansion {
  try {
    const value = window.localStorage.getItem(STORAGE_KEY);
    return value === 'commands' || value === 'all' ? value : 'collapsed';
  } catch {
    return 'collapsed';
  }
}

/** The expansion the transcript renders with, Ctrl+O included. Stable while nothing changed, so a re-read never re-renders
 *  the transcript. */
export function effectiveToolActivityView(): ToolActivityView {
  const stored = storedToolActivityExpansion();
  const next = override ?? { mode: stored, key: stored };
  if (currentView?.mode !== next.mode || currentView.key !== next.key) currentView = next;
  return currentView;
}

function publish(): void {
  forgetShutWork();
  window.dispatchEvent(new window.CustomEvent(CHANGE_EVENT));
}

export function setToolActivityExpansion(value: ToolActivityExpansion): void {
  override = null;
  try {
    window.localStorage.setItem(STORAGE_KEY, value);
  } catch (error) {
    console.warn('Could not persist tool activity expansion', error);
  }
  publish();
}

/** Everything open, or back to the saved setting. */
export function toggleToolActivityExpandAll(): void {
  overrideCount += 1;
  override = override ? null : { mode: 'whole', key: `whole~${overrideCount}` };
  publish();
}

function useExpansionValue<T>(read: () => T): T {
  const [value, setValue] = useState(read);
  useEffect(() => {
    const sync = () => setValue(read());
    const stored = (event: StorageEvent) => {
      if (event.key === STORAGE_KEY || event.key === null) sync();
    };
    window.addEventListener(CHANGE_EVENT, sync);
    window.addEventListener('storage', stored);
    return () => {
      window.removeEventListener(CHANGE_EVENT, sync);
      window.removeEventListener('storage', stored);
    };
  }, [read]);
  return value;
}

export function useToolActivityView(): ToolActivityView {
  return useExpansionValue(effectiveToolActivityView);
}

/** The saved setting, as Settings shows it. */
export function useStoredToolActivityExpansion(): ToolActivityExpansion {
  return useExpansionValue(storedToolActivityExpansion);
}

/** Whether a group of these calls starts open; one of thoughts alone holds none. */
export function toolActivityGroupExpands(calls: readonly TranscriptItem[], mode: ToolActivityView['mode']): boolean {
  if (mode === 'commands')
    return calls.some(({ name, args }) => EXPANDING_CALLS.has(desktopToolActivitySurface(name, args).normalizedName));
  return mode === 'whole' || (mode === 'all' && calls.length > 0);
}
