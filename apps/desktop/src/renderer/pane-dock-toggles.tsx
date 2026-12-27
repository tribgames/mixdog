import { startTransition, useCallback, useEffect, useRef, useState, useSyncExternalStore } from 'react';
import type { ReactNode } from 'react';
import { ScmContextMenu, type ScmContextMenuItem } from './ScmContextMenu';
import { getTerminalActivityStates, subscribeTerminalActivity } from './terminal-activity-store';
import {
  acknowledgeTerminalRuns,
  subscribeTerminalRuns,
  terminalDockDotState,
  terminalRunStateLabel,
  terminalRunsVersion,
} from './terminal-run-status';
import { FolderTree, MoreHorizontal, PanelRightClose, PanelRightOpen, Search } from 'lucide-react';
import { usePaneConversationFind } from './conversation-find-store';
import { useTouchPrimaryPointer } from './surface-input-focus';
import { t } from './i18n';
import { useDockVisibilityMenu } from './dock-icon-visibility';
import { isMobileRemoteSurface, useMobileRemoteSurface } from './mobile-surface';
import { useSessionPanelShown, useSidePanelPlacement } from './pane-side-dock-hooks';
import { useSessionRailSlot } from './session-rail-layout';
import { useSessionRailSectionItems } from './session-rail-section-menu';
import { holdSideView } from './side-view-drag';
import { attachableTo } from './side-view-groups';
import { useSideViewArrangement } from './side-view-title';
import { usePanelShut, usePanelWindow } from './separate/out-parts';
import { toggleGrip } from './separate/part-menu';
import { setSessionPanelShown } from './side-panel-preferences';
import type {
  WorkbenchSideViewDescriptor,
  WorkbenchSideViewGroup,
  WorkbenchSideViewId,
} from './workbench-side-view-layout';

/** Session-owned surfaces need a session behind the pane; a New Task draft
 *  keeps their toggles visible but inert so the strip never reflows. */
export const SESSION_BOUND_VIEWS: readonly WorkbenchSideViewId[] = [
  'routines',
  'room',
  'session-diff',
  'visualize',
  'browser',
  'terminal',
  'agent-session',
];

type ToggleTarget = WorkbenchSideViewId | 'files';

const NO_VIEWS: readonly WorkbenchSideViewId[] = [];

/** Phone tap feedback: the pressed state is the strip's own, set on the tap,
 *  while the dock opens in a transition behind it, so the heavy pane render
 *  never gates the toggle's first frame. The tap is dropped when the shell
 *  answers (`activeRoot` / `filesActive` change) or after a second. */
function useTapFeedback(activeRoot: WorkbenchSideViewId | null, filesActive: boolean | undefined) {
  const [tapped, setTapped] = useState<{ root: ToggleTarget; pressed: boolean } | null>(null);
  // biome-ignore lint/correctness/useExhaustiveDependencies: the shell's answer is the settle trigger; the body does not read it
  useEffect(() => setTapped(null), [activeRoot, filesActive]);
  useEffect(() => {
    if (!tapped) return undefined;
    const timer = window.setTimeout(() => setTapped(null), 1000);
    return () => window.clearTimeout(timer);
  }, [tapped]);
  const pressedOf = (root: ToggleTarget, shellPressed: boolean) =>
    tapped ? tapped.pressed && tapped.root === root : shellPressed;
  const press = (root: ToggleTarget, pressed: boolean, apply: () => void) => {
    if (!isMobileRemoteSurface()) return apply();
    setTapped({ root, pressed });
    startTransition(apply);
  };
  return { pressedOf, press };
}

export function PaneDockToggles({
  groups,
  descriptors,
  activeRoot,
  sessionBound,
  files,
  sessionPanel = false,
  dockOpen = false,
  panelViews = NO_VIEWS,
  sessionId = '',
  leafId = '',
  onSelect,
  onClose,
}: {
  /** The pane whose session panel the toggle switches (its slot says whether the pane has room for it). */
  leafId?: string;
  /** The pane's session: its terminal toggle carries the agent's unseen runs. */
  sessionId?: string;
  groups: readonly WorkbenchSideViewGroup[];
  descriptors: ReadonlyMap<WorkbenchSideViewId, WorkbenchSideViewDescriptor>;
  /** The child the pane's dock is showing, or null while it is folded. */
  activeRoot: WorkbenchSideViewId | null;
  sessionBound: boolean;
  /** The project Files tree child (the phone sheet header). Absent, no toggle. */
  files?: { active: boolean; onOpen(): void };
  /** The pane shows a session or a draft, which get the session panel: its toggle ends the strip. */
  sessionPanel?: boolean;
  /** The pane's dock is open; at the pane's side it covers the session panel. */
  dockOpen?: boolean;
  /** What is attached in the side panel: its toggle leads there and reads lit while it shows. */
  panelViews?: readonly WorkbenchSideViewId[];
  onSelect(id: WorkbenchSideViewId): void;
  onClose(): void;
}) {
  const toggles = groups.flatMap((group) => {
    const root = group[0];
    const descriptor = root === undefined ? undefined : descriptors.get(root);
    return root !== undefined && descriptor ? [{ root, descriptor }] : [];
  });
  const { pressedOf, press } = useTapFeedback(activeRoot, files?.active);
  const filesLabel = t('Files');
  // The phone has no session panel to toggle.
  const phone = useMobileRemoteSurface();
  const panelToggle = sessionPanel && !phone;
  const sections = useSessionRailSectionItems();
  const { isVisible, menuProps, menu } = useDockVisibilityMenu(
    [
      ...(files ? [{ id: 'files', label: filesLabel }] : []),
      ...toggles.map(({ root, descriptor }) => ({ id: root, label: descriptor.tooltip || descriptor.label })),
    ],
    'Utility panel',
    panelToggle ? { id: 'session-panel', label: t('Side panel'), children: sections } : undefined
  );
  // A dock at the pane's side covers the panel and a pane too narrow for it
  // hides it (paneDockRailLayout), so the toggle reads what is on screen; with
  // no room it cannot show it.
  const panelShown = useSessionPanelShown();
  const placement = useSidePanelPlacement();
  const dockCovers = dockOpen && placement !== 'bottom';
  const railCovered = useSessionRailSlot(leafId).covered === true;
  const noRoom = panelShown && !dockCovers && railCovered;
  const panelOnScreen = panelShown && !dockCovers && !noRoom;
  // A touch-first device (a phone, a tablet in either layout) has no Ctrl+F: the strip opens the find bar of the
  // conversation the pane shows.
  const touch = useTouchPrimaryPointer();
  const find = usePaneConversationFind(phone || touch ? leafId : '');
  const arrangement = useSideViewArrangement();
  const away = {
    terminal: usePanelWindow('terminal', sessionId),
    browser: usePanelWindow('browser', sessionId),
    visualize: usePanelWindow('visualize', sessionId),
  };
  const terminalShut = usePanelShut('terminal', sessionId);
  if (toggles.length === 0 && !files && !panelToggle && !find.available) return null;
  const shown = toggles
    .filter(({ root }) => isVisible(root))
    .map(({ root, descriptor }) => {
      const active = activeRoot !== null && (groups.find((group) => group[0] === root)?.includes(activeRoot) ?? false);
      const unavailable = !sessionBound && SESSION_BOUND_VIEWS.includes(root);
      const toggle = () => {
        if (unavailable) return;
        if (active) press(root, false, onClose);
        else press(root, true, () => onSelect(root));
      };
      const standsAway = (root === 'terminal' || root === 'browser' || root === 'visualize') && away[root] !== null;
      const shut = root === 'terminal' && terminalShut;
      const inPanel = sessionBound && panelOnScreen && !active && !standsAway && !shut && panelViews.includes(root);
      return {
        root,
        descriptor,
        active,
        away: standsAway,
        inPanel,
        unavailable,
        label: descriptor.tooltip || descriptor.label,
        toggle,
      };
    });
  // The phone header keeps Visualize beside the find opener; every other toggle it would show goes under ⋯.
  const inStrip = phone ? shown.filter(({ root }) => root === 'visualize') : shown;
  const overflow = phone ? shown.filter(({ root }) => root !== 'visualize') : [];
  const terminalDot = (open: boolean) => (sessionId ? <TerminalDockDot sessionId={sessionId} open={open} /> : null);
  const overflowItems: ScmContextMenuItem[] = overflow.map(
    ({ root, descriptor, active, unavailable, label, toggle }) => {
      const Icon = descriptor.icon;
      const pressed = pressedOf(root, active);
      return {
        id: root,
        label,
        icon: <Icon size={16} aria-hidden="true" />,
        checked: pressed,
        checkRole: 'menuitemcheckbox',
        active: pressed,
        disabled: unavailable,
        onPrefetch: descriptor.onPrefetch,
        onSelect: toggle,
        trailing: root === 'terminal' ? terminalDot(active) : undefined,
      };
    }
  );
  const toggleFiles = (shown: { active: boolean; onOpen(): void }) => {
    if (shown.active) press('files', false, onClose);
    else press('files', true, shown.onOpen);
  };
  if (phone && files && isVisible('files')) {
    const pressed = pressedOf('files', files.active);
    overflowItems.unshift({
      id: 'files',
      label: filesLabel,
      icon: <FolderTree size={16} aria-hidden="true" />,
      checked: pressed,
      checkRole: 'menuitemcheckbox',
      active: pressed,
      onSelect: () => toggleFiles(files),
    });
  }
  const overflowTerminal = overflow.find(({ root }) => root === 'terminal');
  return (
    // biome-ignore lint/a11y/useSemanticElements: a <fieldset> brings its own border, padding and min-width into the toggle strip.
    <div
      className="pane-dock-toggles"
      role="group"
      aria-label={t('Utility panel')}
      {...menuProps}
      style={{ minWidth: 28, minHeight: 28 }}
    >
      {find.available && (
        <button
          type="button"
          className="pane-dock-toggle"
          data-view="conversation-find"
          aria-pressed={find.open}
          aria-label={t('Find in conversation')}
          data-tooltip={t('Find in conversation')}
          onClick={find.toggle}
        >
          <Search size={16} aria-hidden="true" />
        </button>
      )}
      {files && isVisible('files') && !phone && (
        <button
          type="button"
          className="pane-dock-toggle"
          aria-pressed={pressedOf('files', files.active)}
          aria-label={filesLabel}
          data-tooltip={
            files.active ? t('Close {{label}}', { label: filesLabel }) : t('Open {{label}}', { label: filesLabel })
          }
          onClick={() => toggleFiles(files)}
        >
          <FolderTree size={16} aria-hidden="true" />
        </button>
      )}
      {inStrip.map(({ root, descriptor, active, away, inPanel, unavailable, label, toggle }) => {
        const Icon = descriptor.icon;
        const openLabel = inPanel || away ? label : t('Open {{label}}', { label });
        const grip =
          sessionId && !unavailable && (root === 'terminal' || root === 'browser' || root === 'visualize')
            ? toggleGrip(root, sessionId)
            : {};
        const movable = !grip.onPointerDown && arrangement !== null && !unavailable && attachableTo(root, 'panel');
        return (
          <button
            key={root}
            type="button"
            className="pane-dock-toggle"
            data-view={root}
            aria-pressed={pressedOf(root, active || inPanel || away)}
            aria-disabled={unavailable || undefined}
            aria-label={label}
            data-tooltip={active ? t('Close {{label}}', { label }) : openLabel}
            onPointerEnter={descriptor.onPrefetch}
            onFocus={descriptor.onPrefetch}
            data-part-grip={grip['data-part-grip']}
            onPointerDown={(event) => {
              if (event.button === 0) descriptor.onPrefetch?.();
              grip.onPointerDown?.(event);
            }}
            draggable={movable}
            data-drag-handle={movable || grip.onPointerDown ? '' : undefined}
            onDragStart={(event) =>
              holdSideView(event.nativeEvent, { id: root, by: 'icon', picture: event.currentTarget })
            }
            onClick={toggle}
          >
            <Icon size={16} aria-hidden="true" />
            {root === 'terminal' && terminalDot(active || inPanel || away)}
          </button>
        );
      })}
      {overflowItems.length > 0 && (
        <PanelOverflowMenu
          items={overflowItems}
          pressed={overflowItems.some((item) => item.checked)}
          dot={overflowTerminal && terminalDot(overflowTerminal.active)}
        />
      )}
      {panelToggle && (
        <SessionPanelToggle
          shown={panelOnScreen}
          unavailable={noRoom}
          onShow={() => {
            // The dock covering the panel folds, as its own strip button would.
            if (dockCovers) onClose();
            setSessionPanelShown(true);
          }}
        />
      )}
      {menu}
    </div>
  );
}

/** The agent ran commands in this session's terminal while it was closed: a
 *  blue dot while one runs, green once they ended, until the terminal opens. */
function TerminalDockDot({ sessionId, open }: { sessionId: string; open: boolean }) {
  const version = useSyncExternalStore(subscribeTerminalRuns, terminalRunsVersion, terminalRunsVersion);
  const activity = useSyncExternalStore(
    subscribeTerminalActivity,
    getTerminalActivityStates,
    getTerminalActivityStates
  );
  // biome-ignore lint/correctness/useExhaustiveDependencies: a run noted while the terminal is open is seen at once.
  useEffect(() => {
    if (open) acknowledgeTerminalRuns(sessionId);
  }, [open, sessionId, version]);
  const state = open ? null : terminalDockDotState(sessionId, activity);
  if (!state) return null;
  return <i className={`pane-dock-dot is-${state}`} role="status" aria-label={terminalRunStateLabel(state)} />;
}

/** The phone header's ⋯: the strip's other panels as one menu. It reads pressed
 *  while one of them is open and carries the terminal's run dot. With no rows
 *  it stays in its slot, dimmed. */
export function PanelOverflowMenu({
  items,
  pressed = false,
  dot,
  menuLabel = t('Utility panel'),
}: {
  items: ScmContextMenuItem[];
  pressed?: boolean;
  dot?: ReactNode;
  menuLabel?: string;
}) {
  const anchor = useRef<HTMLButtonElement>(null);
  const [point, setPoint] = useState<{ x: number; y: number; flipY: number } | null>(null);
  const close = useCallback(() => setPoint(null), []);
  const label = t('More');
  const inert = items.length === 0;
  return (
    <>
      <button
        ref={anchor}
        type="button"
        className="pane-dock-toggle"
        data-view="more"
        aria-pressed={pressed}
        aria-disabled={inert || undefined}
        aria-haspopup="menu"
        aria-expanded={point !== null}
        aria-label={label}
        data-tooltip={label}
        onClick={(event) => {
          if (point) return close();
          if (inert) return;
          const rect = event.currentTarget.getBoundingClientRect();
          setPoint({ x: rect.right, y: rect.bottom, flipY: rect.top });
        }}
      >
        <MoreHorizontal size={16} aria-hidden="true" />
        {dot}
      </button>
      <ScmContextMenu
        anchorRef={anchor}
        onClose={close}
        state={point && { ...point, alignEnd: true, label: menuLabel, items }}
      />
    </>
  );
}

/** The side panel's toggle, its one switch: it shows the panel or hides it
 *  (the composer island takes its controls back), in every pane.
 *  `shown`: the panel is on screen; `unavailable`: the pane has no room for
 *  it beside the conversation. */
function SessionPanelToggle({ shown, unavailable, onShow }: { shown: boolean; unavailable: boolean; onShow(): void }) {
  const label = shown ? t('Close side panel') : t('Open side panel');
  const Icon = shown ? PanelRightClose : PanelRightOpen;
  return (
    <button
      type="button"
      className="pane-dock-toggle"
      data-view="session-panel"
      aria-pressed={shown}
      aria-disabled={unavailable || undefined}
      aria-label={label}
      data-tooltip={label}
      onClick={() => {
        if (unavailable) return;
        if (shown) setSessionPanelShown(false);
        else onShow();
      }}
    >
      <Icon size={16} aria-hidden="true" />
    </button>
  );
}
