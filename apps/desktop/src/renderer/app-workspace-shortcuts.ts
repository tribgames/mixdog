import { useEffect, useRef } from 'react';

import { stepUiScale } from './appearance/font-settings';
import { isMonacoChordPending } from './monaco-chord-state';
import type { WorkspaceTab } from './navigation';
import { openSessionSearch } from './session-search';
import { getSessionTabMode, isSingleTabView } from './session-tab-mode';
import { isTextNavigationTarget, modalDialogPresented } from './surface-input-focus';
import { toggleToolActivityExpandAll } from './tool-activity-expansion';
import { zoomTargetClaimsKey } from './zoom-target';

/** Surfaces with their own back/forward or word motion: the in-app browser and the terminal. */
const OWN_HISTORY_SURFACES = '.browser-pane, .browser-isolated-view, .xterm';

export type WorkspaceShortcutGroup = 'Tasks and tabs' | 'Find and move' | 'Layout' | 'Conversation';

interface WorkspaceShortcutSpec {
  readonly id: string;
  readonly group: WorkspaceShortcutGroup;
  readonly keys: readonly string[];
  readonly label: string;
  resolve(ctx: ShortcutContext, actionsRef: ActionsRef): (() => void) | null;
}

/** Pane-split shortcut owned by the task lifecycle listener (`use-app-task-lifecycle.ts`),
 *  defined beside the keymap so Settings cannot drift from the live handler. */
export const PANE_SPLIT_SHORTCUT = {
  keys: ['Ctrl+\\'] as readonly string[],
  label: 'Split pane',
  matches(event: globalThis.KeyboardEvent): boolean {
    return Boolean((event.ctrlKey || event.metaKey) && !event.altKey && event.key === '\\');
  },
} as const;

interface ShortcutContext {
  event: globalThis.KeyboardEvent;
  mod: boolean;
  plain: boolean;
  key: string;
  target: Partial<Element> | null;
  inEditor: boolean;
  ownsHistoryKeys: boolean;
}

interface WorkspaceShortcutActions {
  tabs: WorkspaceTab[];
  activeTabKey: string;
  navigateTab: (tab: WorkspaceTab) => void;
  startTask: () => void;
  /** Ctrl+Alt+N: a new task with No project (this draft only). */
  startProjectlessTask: () => void;
  openSettings: () => void;
  toggleSidebar: () => void;
  toggleDock: () => void;
  togglePanel: () => void;
  openQuickAccess: () => void;
  openCommandPalette: () => void;
  openFindInFiles: () => void;
  /** Ctrl+Tab: open or advance the MRU tab switcher. */
  openTabSwitcher: (offset: number) => void;
  /** Move focus to the previous/next pane in visual row-major order. */
  focusSiblingPane: (offset: number) => void;
  /** Move focus to the nearest pane directly above/below. */
  focusVerticalPane: (direction: 'up' | 'down') => void;
  navigateBack: () => void;
  navigateForward: () => void;
}

type ActionsRef = { current: WorkspaceShortcutActions };

function cycleTab(actionsRef: ActionsRef, offset: number, crossPaneBoundary = false) {
  const { tabs, activeTabKey, navigateTab } = actionsRef.current;
  const index = tabs.findIndex((tab) => tab.key === activeTabKey);
  if (index < 0) return;
  const nextIndex = index + offset;
  const next = crossPaneBoundary ? tabs[nextIndex] : tabs[(nextIndex + tabs.length) % tabs.length];
  if (next) navigateTab(next);
  else if (crossPaneBoundary) actionsRef.current.focusSiblingPane(offset);
}
function closeActiveTab() {
  // The workspace handles keyboard and pointer close through one path.
  window.dispatchEvent(new window.CustomEvent('mixdog:close-active-tab'));
}

/** The live workbench keymap table: both `resolveShortcut` and Settings read this list,
 *  so no bound key can be omitted from Settings. Zoom entries precede bracket codes
 *  because some layouts type `+` on `BracketRight`. */
export const WORKSPACE_SHORTCUT_SPECS: readonly WorkspaceShortcutSpec[] = [
  {
    id: 'newTask',
    group: 'Tasks and tabs',
    keys: ['Ctrl+N'],
    label: 'New task',
    resolve: ({ mod, plain, key }, actionsRef) =>
      mod && plain && key === 'n' ? () => actionsRef.current.startTask() : null,
  },
  {
    id: 'newProjectlessTask',
    group: 'Tasks and tabs',
    keys: ['Ctrl+Alt+N'],
    label: 'New task without a project',
    resolve: ({ event, mod, key }, actionsRef) =>
      // Where Ctrl+Alt is AltGr the key types a character (Polish ń), so that layout keeps it.
      mod &&
      event.altKey &&
      !event.shiftKey &&
      (event.code === 'KeyN' || key === 'n') &&
      !event.getModifierState?.('AltGraph')
        ? () => actionsRef.current.startProjectlessTask()
        : null,
  },
  {
    id: 'closeTab',
    group: 'Tasks and tabs',
    keys: ['Ctrl+W', 'Ctrl+Q'],
    label: 'Close tab',
    resolve: ({ mod, plain, key }, actionsRef) => {
      if (!mod || !plain || (key !== 'w' && key !== 'q')) return null;
      const { tabs, activeTabKey } = actionsRef.current;
      const shown = tabs.find((tab) => tab.key === activeTabKey);
      // A single tab's conversation is not closed. Still taken: left alone, Ctrl+W is the window menu's own Close.
      if (getSessionTabMode() === 'single' && !isSingleTabView(shown?.selection.kind ?? '')) return () => undefined;
      return closeActiveTab;
    },
  },
  {
    id: 'tabSwitcher',
    group: 'Tasks and tabs',
    keys: ['Ctrl+Tab', 'Ctrl+Shift+Tab'],
    label: 'Switch recently used tabs',
    resolve: ({ event, mod }, actionsRef) => {
      if (!mod || event.altKey || event.key !== 'Tab') return null;
      const offset = event.shiftKey ? -1 : 1;
      return () => actionsRef.current.openTabSwitcher(offset);
    },
  },
  {
    id: 'goToTab',
    group: 'Tasks and tabs',
    keys: ['Ctrl+1–8', 'Ctrl+9'],
    label: 'Go to tab / last tab',
    resolve: ({ event, mod, plain }, actionsRef) => {
      if (!mod || !plain || !/^[1-9]$/.test(event.key)) return null;
      const { tabs, navigateTab } = actionsRef.current;
      const tab = event.key === '9' ? tabs[tabs.length - 1] : tabs[Number(event.key) - 1];
      return tab ? () => navigateTab(tab) : null;
    },
  },
  {
    id: 'quickOpen',
    group: 'Find and move',
    keys: ['Ctrl+P'],
    label: 'Quick Open',
    resolve: ({ mod, plain, key }, actionsRef) =>
      mod && plain && key === 'p' ? () => actionsRef.current.openQuickAccess() : null,
  },
  {
    id: 'commandPalette',
    group: 'Find and move',
    keys: ['Ctrl+Shift+P', 'Ctrl+K', 'Ctrl+/'],
    label: 'Command Palette',
    resolve: ({ event, mod, plain, key, target, inEditor }, actionsRef) => {
      if (!mod || event.altKey) return null;
      if (event.shiftKey && key === 'p') return () => actionsRef.current.openCommandPalette();
      if (plain && (key === 'k' || key === '/')) {
        if (inEditor || target?.closest?.('.xterm')) return null;
        return () => actionsRef.current.openCommandPalette();
      }
      return null;
    },
  },
  {
    id: 'findInFiles',
    group: 'Find and move',
    keys: ['Ctrl+Shift+F'],
    label: 'Find in files',
    resolve: ({ event, mod, key }, actionsRef) =>
      mod && !event.altKey && event.shiftKey && key === 'f' ? () => actionsRef.current.openFindInFiles() : null,
  },
  {
    id: 'searchSessions',
    group: 'Find and move',
    keys: ['Ctrl+F'],
    label: 'Search sessions (no tab open)',
    resolve: ({ mod, plain, key }, actionsRef) =>
      mod && plain && key === 'f' && actionsRef.current.tabs.length === 0 ? openSessionSearch : null,
  },
  {
    id: 'switchTabOrPane',
    group: 'Find and move',
    keys: ['Ctrl+PageUp', 'Ctrl+PageDown'],
    label: 'Switch tab / pane',
    resolve: ({ event, mod, plain }, actionsRef) => {
      if (!mod || !plain || (event.key !== 'PageUp' && event.key !== 'PageDown')) return null;
      const offset = event.key === 'PageDown' ? 1 : -1;
      return () => cycleTab(actionsRef, offset, true);
    },
  },
  {
    id: 'focusVerticalPane',
    group: 'Find and move',
    keys: ['Ctrl+↑', 'Ctrl+↓'],
    label: 'Focus pane above / below',
    resolve: ({ event, mod, plain, target, inEditor }, actionsRef) => {
      if (!mod || !plain || (event.key !== 'ArrowUp' && event.key !== 'ArrowDown')) return null;
      if (inEditor) return null;
      // Cmd+Up/Down in a text field is the macOS jump to the start/end of the text.
      if (event.metaKey && target?.closest?.('textarea, input, [contenteditable="true"]')) return null;
      const direction = event.key === 'ArrowUp' ? 'up' : 'down';
      return () => actionsRef.current.focusVerticalPane(direction);
    },
  },
  {
    id: 'toggleSidebar',
    group: 'Layout',
    keys: ['Ctrl+Shift+B'],
    label: 'Toggle left side bar',
    resolve: ({ event, mod, key }, actionsRef) =>
      mod && !event.altKey && event.shiftKey && key === 'b' ? () => actionsRef.current.toggleSidebar() : null,
  },
  {
    id: 'toggleDock',
    group: 'Layout',
    keys: ['Ctrl+B'],
    label: 'Toggle right utility panel',
    resolve: ({ mod, plain, key }, actionsRef) =>
      mod && plain && key === 'b' ? () => actionsRef.current.toggleDock() : null,
  },
  {
    id: 'togglePanel',
    group: 'Layout',
    keys: ['Ctrl+J'],
    label: 'Toggle bottom panel',
    resolve: ({ mod, plain, key }, actionsRef) =>
      mod && plain && key === 'j' ? () => actionsRef.current.togglePanel() : null,
  },
  {
    id: 'openSettings',
    group: 'Layout',
    keys: ['Ctrl+,'],
    label: 'Open settings',
    resolve: ({ mod, plain, key }, actionsRef) =>
      mod && plain && key === ',' ? () => actionsRef.current.openSettings() : null,
  },
  {
    id: 'zoomIn',
    group: 'Layout',
    keys: ['Ctrl+='],
    label: 'Zoom in',
    resolve: ({ event, mod }) =>
      mod && !event.altKey && (event.key === '=' || event.key === '+') ? () => stepUiScale(1) : null,
  },
  {
    id: 'zoomOut',
    group: 'Layout',
    keys: ['Ctrl+-'],
    label: 'Zoom out',
    resolve: ({ event, mod }) => (mod && !event.altKey && event.key === '-' ? () => stepUiScale(-1) : null),
  },
  {
    id: 'resetZoom',
    group: 'Layout',
    keys: ['Ctrl+0'],
    label: 'Reset zoom',
    resolve: ({ event, mod }) => (mod && !event.altKey && event.key === '0' ? () => stepUiScale(0) : null),
  },
  {
    id: 'nextTab',
    group: 'Tasks and tabs',
    keys: ['Ctrl+Shift+]'],
    label: 'Next tab',
    resolve: ({ event, mod, inEditor }, actionsRef) =>
      mod && !event.altKey && event.shiftKey && event.code === 'BracketRight' && !inEditor
        ? () => cycleTab(actionsRef, 1)
        : null,
  },
  {
    id: 'previousTab',
    group: 'Tasks and tabs',
    keys: ['Ctrl+Shift+['],
    label: 'Previous tab',
    resolve: ({ event, mod, inEditor }, actionsRef) =>
      mod && !event.altKey && event.shiftKey && event.code === 'BracketLeft' && !inEditor
        ? () => cycleTab(actionsRef, -1)
        : null,
  },
  {
    id: 'navigateHistory',
    group: 'Tasks and tabs',
    keys: ['Alt+←', 'Alt+→', 'Ctrl+[', 'Ctrl+]'],
    label: 'Go back / forward',
    resolve: ({ event, mod, inEditor, ownsHistoryKeys }, actionsRef) => {
      // On macOS Option+Left/Right is word motion in text fields and Monaco; elsewhere Alt+Left/Right has no text meaning.
      if (event.altKey && !mod && !event.shiftKey && (event.key === 'ArrowLeft' || event.key === 'ArrowRight')) {
        if (ownsHistoryKeys) return null;
        if (/Mac/i.test(navigator.platform) && (inEditor || isTextNavigationTarget(event.target))) return null;
        return event.key === 'ArrowLeft'
          ? () => actionsRef.current.navigateBack()
          : () => actionsRef.current.navigateForward();
      }
      if (mod && !event.altKey && !event.shiftKey && (event.code === 'BracketLeft' || event.code === 'BracketRight')) {
        // The browser page keeps its own back/forward; in a terminal Ctrl+[ is Escape.
        if (inEditor || ownsHistoryKeys) return null;
        return event.code === 'BracketLeft'
          ? () => actionsRef.current.navigateBack()
          : () => actionsRef.current.navigateForward();
      }
      return null;
    },
  },
  {
    id: 'toggleToolActivity',
    group: 'Conversation',
    keys: ['Ctrl+O'],
    label: 'Expand or collapse all tool activity',
    resolve: ({ mod, plain, key, target, inEditor }) => {
      if (!mod || !plain || key !== 'o') return null;
      if (inEditor || target?.closest?.('.xterm')) return null;
      return toggleToolActivityExpandAll;
    },
  },
];

const ZOOM_KEYS = new Set(['=', '+', '-', '0']);

/** The keymap itself: returns the command for an event, or null. */
function resolveShortcut(event: globalThis.KeyboardEvent, actionsRef: ActionsRef) {
  const target = event.target as Partial<Element> | null;
  const inEditor = Boolean(target?.closest?.('.monaco-editor'));
  if (inEditor && isMonacoChordPending()) return null;
  const ctx: ShortcutContext = {
    event,
    mod: event.ctrlKey || event.metaKey,
    plain: !event.shiftKey && !event.altKey,
    key: event.key.toLowerCase(),
    target,
    inEditor,
    ownsHistoryKeys: Boolean(target?.closest?.(OWN_HISTORY_SURFACES)),
  };
  // A zoom key its surface owns is that surface's alone: no later row may take it
  // (Ctrl++ is BracketRight on German, Spanish and Italian layouts).
  if (ctx.mod && !event.altKey && ZOOM_KEYS.has(event.key) && (ctx.ownsHistoryKeys || zoomTargetClaimsKey()))
    return null;
  for (const spec of WORKSPACE_SHORTCUT_SPECS) {
    const command = spec.resolve(ctx, actionsRef);
    if (command) return command;
  }
  return null;
}

export function useWorkspaceShortcuts(actions: WorkspaceShortcutActions) {
  // The listener binds once; every render refreshes the callbacks it reads so
  // a shortcut always acts on the current tab set.
  const actionsRef = useRef(actions);
  actionsRef.current = actions;

  useEffect(() => {
    // A side button steps back or forward only when it was pressed in this window and no key went down before its release: one
    // squeezed while typing must not take away the conversation being written in. Heard before the shortcuts, which stop theirs.
    let pressed = -1;
    const dropPress = () => {
      pressed = -1;
    };
    window.addEventListener('keydown', dropPress, true);
    const onShortcutCapture = (event: globalThis.KeyboardEvent) => {
      if (event.defaultPrevented) return;
      // An IME composition owns its own keystrokes until it commits.
      if (event.isComposing || event.keyCode === 229) return;
      // Save/discard and other modal confirmations own every key until they
      // settle, even if focus momentarily remains in the covered editor. Only a
      // PRESENTED dialog counts: Settings and the command surfaces stay mounted
      // while parked, and treating those as modal killed the whole keymap.
      // The keymap is resolved first (it reads the event plus the zoom
      // targets, focus and hover): a plain keystroke matches nothing and never
      // asks about dialogs.
      const run = resolveShortcut(event, actionsRef);
      if (!run || modalDialogPresented()) return;
      event.preventDefault();
      // Capture + stopImmediatePropagation: xterm, Monaco and the composer
      // never see a workbench shortcut, so the SAME key does the SAME thing on
      // every surface. Keys outside this table stay untouched.
      event.stopImmediatePropagation();
      run();
    };
    window.addEventListener('keydown', onShortcutCapture, true);
    // Event routes for surfaces that reach the workbench without a keystroke
    // (Monaco commands inside a modal diff, menus, mouse back/forward).
    const onCycle = (event: Event) => {
      const offset = Number((event as CustomEvent).detail) || 1;
      cycleTab(actionsRef, offset);
    };
    window.addEventListener('mixdog:cycle-tab', onCycle);
    const onSwitcher = (event: Event) => {
      const offset = Number((event as CustomEvent).detail) || 1;
      actionsRef.current.openTabSwitcher(offset);
    };
    window.addEventListener('mixdog:tab-switcher', onSwitcher);
    const onNavigateHistory = (event: Event) => {
      const offset = Number((event as CustomEvent).detail) || -1;
      if (offset < 0) actionsRef.current.navigateBack();
      else actionsRef.current.navigateForward();
    };
    window.addEventListener('mixdog:navigate-history', onNavigateHistory);
    // Electron's `app-command` misses presses over page content and cannot be cancelled.
    const onMousePress = (event: globalThis.MouseEvent) => {
      const target = event.target as Partial<Element> | null;
      pressed = target?.closest?.(OWN_HISTORY_SURFACES) ? -1 : event.button;
    };
    const onMouseNavigate = (event: globalThis.MouseEvent) => {
      if (event.button !== 3 && event.button !== 4) return;
      const armed = pressed === event.button;
      dropPress();
      const target = event.target as Partial<Element> | null;
      if (target?.closest?.(OWN_HISTORY_SURFACES) || modalDialogPresented()) return;
      // Cancelled either way: Chromium's own history step comes on the release.
      event.preventDefault();
      if (!armed) return;
      window.dispatchEvent(new window.CustomEvent('mixdog:navigate-history', { detail: event.button === 3 ? -1 : 1 }));
    };
    window.addEventListener('mousedown', onMousePress, true);
    window.addEventListener('blur', dropPress);
    window.addEventListener('mouseup', onMouseNavigate, true);
    return () => {
      window.removeEventListener('mousedown', onMousePress, true);
      window.removeEventListener('keydown', dropPress, true);
      window.removeEventListener('blur', dropPress);
      window.removeEventListener('mouseup', onMouseNavigate, true);
      window.removeEventListener('keydown', onShortcutCapture, true);
      window.removeEventListener('mixdog:cycle-tab', onCycle);
      window.removeEventListener('mixdog:tab-switcher', onSwitcher);
      window.removeEventListener('mixdog:navigate-history', onNavigateHistory);
    };
  }, []);
}
