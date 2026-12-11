// One line in desktop-diagnostics.jsonl (`renderer-view-change`, its time the line's `at`) for each change of the focused
// pane's shown tab that no gesture in the page made, written by the code that makes the change: from, to and why.
import { useEffect } from 'react';

import type { DesktopViewChangeCause, ViewTabKind } from '../shared/contract-workspace';
import type { WorkspaceSelection } from './navigation';
import { navigationKey } from './text-format';

/** The focused pane's shown tab as the panes last committed it (`useShownView`). */
let shown = '';

/** How a tab is named in the log: a session by its id, any other tab by its kind and a digest of its key (FNV-1a), so
 *  two files are told apart while no path or title reaches the log. */
export function viewLabel(selection: WorkspaceSelection | null | undefined): string {
  if (!selection) return '';
  if (selection.kind === 'session') return `session:${selection.id}`;
  // A kind main does not know fails to compile here, not to log there.
  const kind: ViewTabKind = selection.kind;
  const key = navigationKey(selection);
  let hash = 0x811c9dc5;
  for (let index = 0; index < key.length; index += 1) hash = Math.imul(hash ^ key.charCodeAt(index), 0x01000193);
  return `${kind}:${(hash >>> 0).toString(16).padStart(8, '0')}`;
}

/** Keeps `from` for the changes logged while `label` (from `viewLabel`) is the focused pane's shown tab. */
export function useShownView(label: string): void {
  useEffect(() => {
    shown = label;
  }, [label]);
}

/** The focused pane's shown tab now, for a change whose `from` must be read before it is made. */
export function shownView(): string {
  return shown;
}

/** Code about to move the shown tab to `to` with no gesture in the page behind it logs the move as it makes it. */
export function logViewChange(cause: DesktopViewChangeCause, to: string, from = shown): void {
  if (!to || from === to) return;
  window.mixdogDesktop?.rendererDiagnostic?.({ kind: 'view-change', from, to, cause });
}
