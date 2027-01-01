import { Plus, Terminal, X } from 'lucide-react';
import { useEffect, useLayoutEffect, useRef, useState, useSyncExternalStore } from 'react';

import { ReadyTerminalPane } from './app-shell-components';
import { t } from './i18n';
import { reportBootSurfaceReady, reportBootSurfaceStage } from './boot-metrics';
import { clearTerminalPane, disposeTerminalPane, terminalPaneModule } from './lazy-widgets';
import { getTerminalActivityStates, holdTerminalFocus, subscribeTerminalActivity } from './terminal-activity-store';
import type { TerminalActivityState } from '../shared/terminal-activity';
import { wrappedNavigationIndex } from './list-navigation';
import { useWindowAttention } from './window-attention';
import {
  DockHeaderRow,
  DockOverflowMenu,
  requestPaneDockClose,
  scrollTabListByWheel,
  type DockAction,
  type DockHeaderPart,
  withWindowAction,
} from './pane-dock-chrome';
import {
  moveToPanelActions,
  type SideViewArrangement,
  SideViewArrangementProvider,
  SideViewHeader,
  SideViewScope,
  SideViewTitle,
} from './side-view-title';
import {
  getSessionTerminalTabs,
  followSessionTerminalRoot,
  openSessionTerminalTab,
  renameSessionTerminalTab,
  selectSessionTerminalTab,
  sessionTerminalTabsAway,
  subscribeSessionTerminalTabs,
  takePendingTerminalInput,
  type SessionTerminalTab,
  terminalRootLabel,
} from './session-terminal-tabs';
import { outTabs, panelWindow, useTabsHere } from './separate/out-parts';
import { panelGrip } from './separate/part-menu';
import { requestTerminalFocus } from './terminal-command-request';
import { endTerminalTab } from './terminal-tab-end';
import {
  cachedShellProfiles,
  loadShellProfiles,
  type ShellProfile,
  type ShellProfilesState,
} from './terminal-shell-profiles';
import { type contextMenuRowProps, ScmContextMenu } from './ScmContextMenu';
import { tabCloseItems, useTabMenu } from './tab-close-menu';
import './tab-strip.css';

/** Where the terminal stands: `attachedLeafId`'s side panel, or a dock it can be moved from. */
export type SessionTerminalPlace = { arrangement: SideViewArrangement; attachedLeafId?: string };

const ARROW_OFFSETS: Record<string, number> = { ArrowRight: 1, ArrowLeft: -1 };

/** The default shell's name as last detected, so a terminal opened before
 *  this run's detection answers already names it (no "Default shell" →
 *  "PowerShell" swap in the tab). */
const DEFAULT_SHELL_LABEL_KEY = 'mixdog.desktop.terminal-default-shell-label.v1';

function rememberedDefaultShellLabel(): string {
  try {
    return window.localStorage.getItem(DEFAULT_SHELL_LABEL_KEY) || '';
  } catch {
    return '';
  }
}

function rememberDefaultShellLabel(label: string): void {
  try {
    if (window.localStorage.getItem(DEFAULT_SHELL_LABEL_KEY) !== label) {
      window.localStorage.setItem(DEFAULT_SHELL_LABEL_KEY, label);
    }
  } catch {
    /* the next run detects it again */
  }
}

/** The default tab's shell name: the detected default once profiles answer,
 *  the remembered one while they are still loading. */
export function knownDefaultShellLabel(
  defaultProfile: ShellProfile | null,
  profiles: readonly ShellProfile[] | null,
  remembered: () => string
): string {
  return defaultProfile?.label ?? (profiles ? '' : remembered());
}

export function terminalTabTitles(
  tabs: readonly SessionTerminalTab[],
  profiles: readonly ShellProfile[] | null,
  defaultLabel: string
): Map<string, string> {
  const shellName = (shell: string) =>
    shell ? profiles?.find((profile) => profile.id === shell)?.label || shell : defaultLabel || t('Default shell');
  const nameCounts = new Map<string, number>();
  // Tabs in different roots (project folder vs. a worktree) show their folder.
  const mixedRoots = new Set(tabs.map((tab) => tab.cwd || '')).size > 1;
  return new Map(
    tabs.map((tab) => {
      if (tab.name) return [tab.id, tab.name];
      const name = shellName(tab.shell);
      const count = (nameCounts.get(name) ?? 0) + 1;
      nameCounts.set(name, count);
      const base = count > 1 ? `${name} ${count}` : name;
      return [tab.id, mixedRoots && tab.cwd ? `${base} · ${terminalRootLabel(tab.cwd)}` : base];
    })
  );
}

// ⋯ = "open a new tab with this shell".
function shellMenuActions(
  shells: ShellProfilesState,
  defaultShellLabel: string,
  openTab: (shell: string) => void,
  retry: () => void
): DockAction[] {
  if (shells.status === 'loading') {
    return [{ id: 'shell-detecting', label: t('Detecting shells…'), disabled: true, onSelect() {} }];
  }
  if (shells.status === 'failed') {
    return [
      { id: 'shell-failed', label: t('Could not load shells'), disabled: true, onSelect() {} },
      { id: 'shell-retry', label: t('Try again'), onSelect: retry },
    ];
  }
  if (shells.profiles.length === 0) {
    return [{ id: 'shell-none', label: t('No shells detected'), disabled: true, onSelect() {} }];
  }
  return [
    { id: 'shell-heading', label: t('New tab'), disabled: true, onSelect() {} },
    { id: 'shell-default', label: defaultShellLabel, icon: Plus, onSelect: () => openTab('') },
    ...shells.profiles.map((profile) => ({
      id: `shell-${profile.id}`,
      label: profile.label,
      icon: Plus,
      onSelect: () => openTab(profile.id),
    })),
  ];
}

/** The tab's name edited in place: Enter or leaving the field keeps it, Esc
 *  drops it. `onDone(null)` is a cancel. */
function TerminalTabRename({ title, onDone }: { title: string; onDone(name: string | null): void }) {
  const input = useRef<HTMLInputElement | null>(null);
  const done = useRef(false);
  const finish = (name: string | null) => {
    if (done.current) return;
    done.current = true;
    onDone(name);
  };
  useLayoutEffect(() => {
    input.current?.focus();
    input.current?.select();
  }, []);
  return (
    <div className="browser-tab is-active is-renaming">
      <Terminal size={16} aria-hidden="true" />
      <input
        ref={input}
        className="browser-tab-rename"
        defaultValue={title}
        aria-label={t('Rename')}
        spellCheck={false}
        onKeyDown={(event) => {
          if (event.nativeEvent.isComposing) return;
          if (event.key === 'Enter') {
            event.preventDefault();
            finish(event.currentTarget.value);
          } else if (event.key === 'Escape') {
            event.preventDefault();
            event.stopPropagation();
            finish(null);
          }
        }}
        onBlur={(event) => finish(event.currentTarget.value)}
      />
    </div>
  );
}

function TerminalTabItem({
  id,
  title,
  isActive,
  activity,
  onSelect,
  onClose,
  menuProps,
  onRename,
}: {
  id: string;
  title: string;
  isActive: boolean;
  /** Known command activity; undefined (unknown) or idle shows no dot. */
  activity?: TerminalActivityState;
  onSelect(): void;
  onClose(): void;
  menuProps: ReturnType<typeof contextMenuRowProps>;
  onRename(): void;
}) {
  return (
    // biome-ignore lint/a11y/noStaticElementInteractions: middle-click close and double-click rename are pointer shortcuts; the tab's close button and context menu are the keyboard paths.
    <div
      className={`browser-tab${isActive ? ' is-active' : ''}`}
      onMouseDown={(event) => {
        if (event.button !== 1) return;
        event.preventDefault();
        onClose();
      }}
      onDoubleClick={(event) => {
        if ((event.target as Element).closest('.browser-tab-close')) return;
        onRename();
      }}
      {...menuProps}
    >
      <button
        type="button"
        role="tab"
        data-terminal-id={id}
        aria-selected={isActive}
        tabIndex={isActive ? 0 : -1}
        className="browser-tab-select"
        title={title}
        onClick={onSelect}
      >
        <Terminal size={16} aria-hidden="true" />
        <span>{title}</span>
        {(activity === 'running' || activity === 'finished') && (
          <i
            className={`terminal-tab-activity is-${activity}`}
            data-terminal-activity={activity}
            role="status"
            aria-label={
              activity === 'running'
                ? t('{{name}} is running a command', { name: title })
                : t('{{name}} finished a command', { name: title })
            }
          />
        )}
      </button>
      <button
        type="button"
        className="browser-tab-close"
        aria-label={`${t('Close tab')}: ${title}`}
        data-tooltip={t('Close tab')}
        onClick={onClose}
      >
        <X size={16} aria-hidden="true" />
      </button>
    </div>
  );
}

export function prewarmSessionTerminal(sessionId: string, renderParked: (sessionId: string) => void): void {
  const state = getSessionTerminalTabs(sessionId);
  const shown = state.tabs.find((tab) => tab.id === state.activeId);
  // One in a window of its own, alone or with its panel, gets no pane here that would let go of it again.
  if (!shown || panelWindow('terminal', sessionId) || outTabs('terminal', sessionId).has(shown.id)) return;
  void terminalPaneModule
    .load()
    .then((module) => module.prewarmTerminal(shown.id))
    .then((attached) => {
      if (attached) renderParked(sessionId);
    })
    .catch(() => {});
}

function SessionTerminalPane(props: {
  cwd: string | null;
  terminalId: string;
  shell: string;
  active: boolean;
  attachOnly: boolean;
}) {
  const { terminalId } = props;
  const [direct] = useState(() => {
    const module = terminalPaneModule.peek();
    return module?.terminalPaintsAtOnce(terminalId) ? module : null;
  });
  useEffect(() => {
    if (direct) reportBootSurfaceReady('terminal', terminalId, 'shell');
  }, [direct, terminalId]);
  if (!direct) return <ReadyTerminalPane {...props} />;
  return <direct.default {...props} onReady={() => reportBootSurfaceStage('terminal', terminalId, 'interactive')} />;
}

/** Prefetches shell profiles so the ⋯ shell list is ready when it opens; setting `loading` (retry) re-runs the load. */
function useShellProfiles() {
  const [shells, setShells] = useState<ShellProfilesState>(() => {
    const cached = cachedShellProfiles();
    return cached ? { status: 'ready', profiles: cached } : { status: 'loading' };
  });
  useEffect(() => {
    if (shells.status !== 'loading') return undefined;
    let live = true;
    void loadShellProfiles().then((next) => {
      if (live) setShells(next);
    });
    return () => {
      live = false;
    };
  }, [shells.status]);
  return [shells, setShells] as const;
}

export function SessionTerminalTabs({
  sessionId,
  cwd,
  active,
  attachOnly = false,
  expanded = false,
  onToggleExpanded,
  place,
  onClose,
}: {
  sessionId: string;
  cwd: string | null;
  active: boolean;
  /** Warm-up render: every tab's pane attaches to a shell already running and
   *  never starts or changes one (TerminalPane `attachOnly`). */
  attachOnly?: boolean;
  expanded?: boolean;
  onToggleExpanded?(): void;
  place?: SessionTerminalPlace;
  /** In a window of its own: ends the panel, whose tabs then keep the folders they have. */
  onClose?(): void;
}) {
  const attached = place?.attachedLeafId !== undefined;
  const all = useSyncExternalStore(subscribeSessionTerminalTabs, () => getSessionTerminalTabs(sessionId));
  const tabsHere = useTabsHere('terminal', sessionId, all.tabs);
  // The selected tab can stand in a window of its own.
  const state = {
    tabs: tabsHere,
    activeId: tabsHere.some((tab) => tab.id === all.activeId) ? all.activeId : (tabsHere.at(-1)?.id ?? ''),
  };
  const activity = useSyncExternalStore(subscribeTerminalActivity, getTerminalActivityStates);
  // The selected tab of a shown terminal in a focused, visible window is the
  // one the user is looking at: it holds focus, so it never turns "finished".
  const engaged = useWindowAttention(active);
  useEffect(
    () => (engaged && state.activeId ? holdTerminalFocus(state.activeId) : undefined),
    [engaged, state.activeId]
  );
  const strip = useRef<HTMLDivElement | null>(null);
  const followedRoot = useRef<string | null>(null);
  const hasTabs = state.tabs.length > 0;
  const hasUnboundTab = state.tabs.some((tab) => !tab.cwd);
  // biome-ignore lint/correctness/useExhaustiveDependencies: hasTabs/hasUnboundTab bind newly opened tabs to the session execution root without reselecting.
  useEffect(() => {
    // A window of its own opens no tab as the root moves: only a tab without a folder takes it.
    if (onClose && !hasUnboundTab) return;
    followSessionTerminalRoot(sessionId, cwd, followedRoot.current !== null && followedRoot.current !== cwd);
    followedRoot.current = cwd;
  }, [sessionId, cwd, hasTabs, hasUnboundTab]);
  // Showing a closed terminal creates its fresh tab (in the execution root); a window of its own ends with its last tab.
  useEffect(() => {
    if (active && !onClose && !getSessionTerminalTabs(sessionId).tabs.length)
      openSessionTerminalTab(sessionId, '', cwd ?? '');
  }, [active, sessionId, cwd, onClose]);
  const closePanel = onClose ?? (() => requestPaneDockClose('terminal', sessionId));
  // The dock closes with its last tab; the attached terminal stays, on a new one.
  const leaveEmpty = () => {
    if (attached) openSessionTerminalTab(sessionId, '', cwd ?? '');
    else closePanel();
  };
  const hadTabs = useRef(hasTabs);
  // biome-ignore lint/correctness/useExhaustiveDependencies: the last tab going to another window is the trigger.
  useEffect(() => {
    if (hadTabs.current && !hasTabs && active && !onClose && sessionTerminalTabsAway(sessionId)) leaveEmpty();
    hadTabs.current = hasTabs;
  }, [hasTabs]);
  const [shells, setShells] = useShellProfiles();
  const profiles = shells.status === 'ready' ? shells.profiles : null;
  useEffect(() => {
    if (!active || !expanded || !onToggleExpanded) return undefined;
    const onEscape = (event: KeyboardEvent) => {
      if (event.key !== 'Escape' || event.defaultPrevented || event.isComposing) return;
      event.preventDefault();
      onToggleExpanded();
    };
    window.addEventListener('keydown', onEscape);
    return () => window.removeEventListener('keydown', onEscape);
  }, [active, expanded, onToggleExpanded]);
  // biome-ignore lint/correctness/useExhaustiveDependencies: the selected tab changing is the trigger; the body only reads the DOM.
  useEffect(() => {
    strip.current
      ?.querySelector<HTMLElement>('[aria-selected="true"]')
      ?.scrollIntoView?.({ block: 'nearest', inline: 'nearest' });
  }, [state.activeId]);

  // Surface WHAT the default actually spawns: the OS default terminal.
  const defaultProfile = profiles?.find((profile) => profile.default) ?? null;
  const defaultShellLabel = defaultProfile
    ? t('Default ({{label}})', { label: defaultProfile.label })
    : t('Default shell');
  const knownDefaultLabel = knownDefaultShellLabel(defaultProfile, profiles, rememberedDefaultShellLabel);
  useEffect(() => {
    if (defaultProfile?.label) rememberDefaultShellLabel(defaultProfile.label);
  }, [defaultProfile?.label]);
  const tabTitles = terminalTabTitles(state.tabs, profiles, knownDefaultLabel);
  const closeTab = (id: string) => {
    const ended = endTerminalTab(sessionId, id);
    if (!ended || getSessionTerminalTabs(sessionId).tabs.length) return;
    // A window of its own goes with the panel: only once the shell is ended.
    if (onClose) void ended.finally(onClose);
    else leaveEmpty();
  };
  const tabIds = state.tabs.map((tab) => tab.id);
  const { menu, closeMenu, tabMenuProps } = useTabMenu(tabIds);
  const [renamingId, setRenamingId] = useState('');
  // A restarting tab's pane stays unmounted until its old process is gone, so
  // the remount starts a fresh shell under the same tab.
  const [restartingId, setRestartingId] = useState('');
  useEffect(() => {
    if (!restartingId) return undefined;
    let live = true;
    void disposeTerminalPane(restartingId)
      .catch(() => {})
      .finally(() => {
        if (live) setRestartingId('');
      });
    return () => {
      live = false;
    };
  }, [restartingId]);
  const startRename = (id: string) => {
    selectSessionTerminalTab(sessionId, id);
    setRenamingId(id);
  };
  const endRename = (id: string, name: string | null) => {
    if (name !== null) renameSessionTerminalTab(sessionId, id, name);
    setRenamingId('');
    requestAnimationFrame(() => strip.current?.querySelector<HTMLElement>('[aria-selected="true"]')?.focus());
  };
  const restartTab = (id: string) => {
    takePendingTerminalInput(id);
    selectSessionTerminalTab(sessionId, id);
    setRestartingId(id);
    requestTerminalFocus(sessionId, id);
  };
  const clearTab = (id: string) => {
    selectSessionTerminalTab(sessionId, id);
    void clearTerminalPane(id);
    requestTerminalFocus(sessionId, id);
  };
  const menuItems = (id: string) =>
    tabCloseItems(
      {
        ids: tabIds,
        id,
        activeId: state.activeId,
        before: [
          { id: 'rename', label: t('Rename'), onSelect: () => startRename(id) },
          { id: 'restart', label: t('Restart'), onSelect: () => restartTab(id) },
          { id: 'clear', label: t('Clear'), onSelect: () => clearTab(id) },
        ],
      },
      (closing, show) => {
        if (show) selectSessionTerminalTab(sessionId, show);
        for (const other of closing) closeTab(other);
      }
    );
  const openTab = (shell: string) => {
    const created = openSessionTerminalTab(sessionId, shell, cwd ?? '');
    requestTerminalFocus(sessionId, created.id);
  };
  const shellActions = shellMenuActions(shells, defaultShellLabel, openTab, () => setShells({ status: 'loading' }));

  const toolbar = (
    <div className="browser-tab-toolbar">
      <div
        ref={strip}
        className="browser-tab-list"
        role="tablist"
        aria-label={t('Terminal tabs')}
        onWheel={(event) => scrollTabListByWheel(event, strip.current)}
        onKeyDown={(event) => {
          const offset = ARROW_OFFSETS[event.key] ?? 0;
          if ((!offset && event.key !== 'Home' && event.key !== 'End') || !state.tabs.length) return;
          event.preventDefault();
          const index = state.tabs.findIndex((tab) => tab.id === state.activeId);
          const next = wrappedNavigationIndex(event.key, index, state.tabs.length, offset);
          selectSessionTerminalTab(sessionId, state.tabs[next].id);
          strip.current?.querySelectorAll<HTMLButtonElement>('[role="tab"]')[next]?.focus();
        }}
      >
        {state.tabs.map((tab) =>
          tab.id === renamingId ? (
            <TerminalTabRename
              key={tab.id}
              title={tabTitles.get(tab.id) ?? ''}
              onDone={(name) => endRename(tab.id, name)}
            />
          ) : (
            <TerminalTabItem
              key={tab.id}
              id={tab.id}
              title={tabTitles.get(tab.id) ?? ''}
              isActive={tab.id === state.activeId}
              activity={activity.get(tab.id)}
              onSelect={() => {
                selectSessionTerminalTab(sessionId, tab.id);
                requestTerminalFocus(sessionId, tab.id);
              }}
              onClose={() => closeTab(tab.id)}
              menuProps={tabMenuProps(tab.id, tabTitles.get(tab.id) ?? '')}
              onRename={() => startRename(tab.id)}
            />
          )
        )}
      </div>
      <ScmContextMenu state={menu && { ...menu, items: menuItems(menu.id) }} onClose={closeMenu} />
      <button
        type="button"
        className="browser-tab-new"
        aria-label={t('New tab')}
        data-tooltip={t('New tab')}
        onClick={() => openTab('')}
      >
        <Plus size={16} />
      </button>
    </div>
  );
  const actions: DockAction[] = [
    ...shellActions,
    // A single attached tab has no strip to carry its own menu.
    ...(attached
      ? [
          { id: 'restart', label: t('Restart'), separatorBefore: true, onSelect: () => restartTab(state.activeId) },
          { id: 'clear', label: t('Clear'), onSelect: () => clearTab(state.activeId) },
        ]
      : moveToPanelActions(place?.arrangement, 'terminal')),
  ];

  const part: DockHeaderPart = { kind: 'terminal', sessionId };
  return (
    <div className="session-terminal-tabs">
      {place?.attachedLeafId !== undefined ? (
        <SideViewArrangementProvider value={place.arrangement}>
          <SideViewScope id="terminal" leafId={place.attachedLeafId} active={active}>
            <SideViewHeader className="session-panel-header" editing={renamingId !== ''} {...panelGrip(part)}>
              <SideViewTitle className="session-panel-title">{t('Terminal')}</SideViewTitle>
              {state.tabs.length > 1 && toolbar}
              <div className="session-panel-header-actions">
                <DockOverflowMenu items={withWindowAction(actions, part)} />
              </div>
            </SideViewHeader>
          </SideViewScope>
        </SideViewArrangementProvider>
      ) : (
        <DockHeaderRow
          part={part}
          onClose={closePanel}
          expanded={expanded}
          onToggleExpanded={onToggleExpanded}
          expandLabel={t('Expand terminal')}
          restoreLabel={t('Restore terminal')}
          actions={actions}
          left={toolbar}
        />
      )}
      <div className="session-terminal-tab-panels">
        {state.tabs
          .filter((tab) => tab.id === state.activeId && tab.id !== restartingId)
          .map((tab) => (
            <div key={tab.id} className="session-terminal-tab-panel">
              <SessionTerminalPane
                cwd={tab.cwd || cwd}
                terminalId={tab.id}
                shell={tab.shell}
                active={active}
                attachOnly={attachOnly}
              />
            </div>
          ))}
      </div>
    </div>
  );
}
