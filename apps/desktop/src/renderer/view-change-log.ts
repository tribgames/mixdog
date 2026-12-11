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

const INPUTS_KEPT = 3;
const inputs: Array<{ what: string; at: number }> = [];

function noteInput(what: string): void {
  inputs.unshift({ what, at: performance.now() });
  inputs.length = Math.min(inputs.length, INPUTS_KEPT);
}

/** The pressed element by tag and first class: enough to tell a session row from a tab or the transcript. */
function elementName(target: EventTarget | null): string {
  const element = target as Partial<Element> | null;
  const tag = String(element?.tagName || '').toLowerCase();
  const named = element?.closest?.('[class]');
  return `${tag}.${String(named?.classList?.[0] || '')}`;
}

if (typeof window !== 'undefined') {
  window.addEventListener(
    'pointerdown',
    (event) => {
      if (event.isTrusted) noteInput(`pointer${event.button}:${elementName(event.target)}`);
    },
    true
  );
  window.addEventListener(
    'keydown',
    (event) => {
      if (!event.isTrusted) return;
      const chord = event.ctrlKey || event.altKey || event.metaKey;
      // A typed character is text, not a command: only its being typed is kept.
      const key = event.key.length > 1 || chord ? event.key : 'char';
      noteInput(`key:${event.ctrlKey ? 'C-' : ''}${event.altKey ? 'A-' : ''}${event.metaKey ? 'M-' : ''}${key}`);
    },
    true
  );
}

/** One line (`renderer-view-observed`) for every change of the focused pane's shown tab, written where the panes change:
 *  what was pressed before it and the code that changed it, so a change nobody asked for names its source. */
export function logViewObserved(from: string, to: string): void {
  if (!to || from === to) return;
  const now = performance.now();
  window.mixdogDesktop?.rendererDiagnostic?.({
    kind: 'view-observed',
    from,
    to,
    input: inputs.map((entry) => `${entry.what}@${Math.round(now - entry.at)}`).join('|'),
    windowFocused: document.hasFocus(),
    stack: String(new Error('view').stack || ''),
  });
}

/** Code about to move the shown tab to `to` with no gesture in the page behind it logs the move as it makes it. */
export function logViewChange(cause: DesktopViewChangeCause, to: string, from = shown): void {
  if (!to || from === to) return;
  window.mixdogDesktop?.rendererDiagnostic?.({ kind: 'view-change', from, to, cause });
}
