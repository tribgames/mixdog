import { ChartColumn, ChevronDown, ChevronUp } from 'lucide-react';
import type React from 'react';
import { memo, useCallback, useEffect, useId, useLayoutEffect, useRef, useState, useSyncExternalStore } from 'react';
import { createPortal } from 'react-dom';

import type { DesktopUpdaterState } from '../shared/contract';
import { RailNewsMark, RailUpdateSlot, type RailUpdateSettingsTarget, useRailUpdate } from './RailUpdateSlot';
import { DESKTOP_SIDEBAR_MIN_WIDTH } from '../shared/window-layout';
import { desktopFeatureEnabled } from './desktop-feature-config';
import { t } from './i18n';
import { useMobileBack } from './mobile-back';
import { commitImmediateOverlay } from './immediate-overlay';
import { ProviderIcon } from './provider-display';
import { InitialSurface } from './InitialSurface';
import { afterStartupReads } from './startup-reads';
import { loadedSidebarUsageModule, loadSidebarUsageModule, useUsageRailPin } from './use-usage-rail-pin';
import {
  getUsageDashboardSnapshot,
  holdUsageDashboardCadence,
  refreshUsageDashboard,
  subscribeUsageDashboardCache,
  type UsageApi,
} from './usage-dashboard-store';
import { displayUsagePercent, usageToneClass } from './usage-percent';
import { ActivityRailNavigation, type RailItem } from './activity-rail-navigation';
import { RAIL_CELL, railItems } from './activity-rail-places';
import { openSharedStats } from './shared-stats-window';
import { useSideUsageSlot } from './side-usage-slot';
import { SideViewScope, standsWithAnother, useSideViewArrangement, useSideViewMenu } from './side-view-title';
import { useStatsEntry } from './stats/use-stats-entry';
import { useActivityRailLayout } from './use-activity-rail-layout';
import { RemotePcSwitcher, remotePcSurface } from './RemotePcSwitcher';
import { usePlainBrowserChrome } from './titlebar';
import type { WorkbenchSideViewDescriptor, WorkbenchSideViewId } from './workbench-side-view-layout';
import { prepareSettingsWindow } from './separate/settings-window';

/** One mouse-wheel notch in pixel units. */
const WHEEL_NOTCH_PIXELS = 100;

const prefetchSidebarUsage = () => void loadSidebarUsageModule().catch(() => undefined);

type UsagePinRow = ReturnType<typeof useUsageRailPin>['usagePinRows'][number];

const METER_LENGTH = 23;
const METER_HEIGHT = 7;
const CAPSULE_HEIGHT = 3;
/** Capsule tops in the 23x7 meter under the mark: one 3px capsule, or two a
 *  pixel apart with the short window on top. */
const SINGLE_BAR = [0];
const STACKED_BARS = [0, 4];

/** The slot's meter: a faint capsule per drawn window, its toned fill clipped
 *  to the capsule; while loading, a dashed line in its place. */
function UsagePinMeter({ entry }: { entry: UsagePinRow }) {
  const clipId = useId();
  const tops = entry.bars.length > 1 ? STACKED_BARS : SINGLE_BAR;
  return (
    <svg
      className="rail-usage-pin-meter"
      viewBox={`0 0 ${METER_LENGTH} ${METER_HEIGHT}`}
      aria-hidden="true"
      focusable="false"
    >
      {entry.bars.map((bar, index) => {
        const y = tops[index];
        if (entry.pending) {
          const centre = y + CAPSULE_HEIGHT / 2;
          return (
            <g key={bar.label} data-usage-window={bar.label}>
              <line
                className="rail-usage-pin-track"
                x1="0"
                y1={centre}
                x2={METER_LENGTH}
                y2={centre}
                strokeWidth={CAPSULE_HEIGHT}
              />
            </g>
          );
        }
        const percent = displayUsagePercent(bar.percent) ?? 0;
        const capsule = { x: 0, y, width: METER_LENGTH, height: CAPSULE_HEIGHT, rx: CAPSULE_HEIGHT / 2 };
        const clip = `${clipId}-${index}`;
        return (
          <g key={bar.label} data-usage-window={bar.label}>
            <clipPath id={clip}>
              <rect {...capsule} />
            </clipPath>
            <rect className="rail-usage-pin-track" {...capsule} />
            {percent > 0 && (
              <rect
                className={`rail-usage-pin-fill${usageToneClass(bar.percent)}`}
                clipPath={`url(#${clip})`}
                x="0"
                y={y}
                width={(METER_LENGTH * percent) / 100}
                height={CAPSULE_HEIGHT}
              />
            )}
          </g>
        );
      })}
    </svg>
  );
}

/** The slot's figure: the longest period's usage, in that period's tone. */
function UsagePinFigure({ entry }: { entry: UsagePinRow }) {
  const percent = entry.pending || entry.long === undefined ? null : displayUsagePercent(entry.long);
  if (percent === null || entry.long === undefined) return null;
  return (
    <span className={`rail-usage-pin-figure${usageToneClass(entry.long)}`} aria-hidden="true">
      {percent}%
    </span>
  );
}

function usagePinGlyph(rows: readonly UsagePinRow[], loading: boolean, figures: '' | 'one' | 'two') {
  if (rows.length) {
    return (
      <span className="rail-usage-pin-stack" data-usage-figures={figures || undefined}>
        {rows.map((entry) => (
          // The bar and its tone carry the reading; the figure is the user's
          // choice, and the exact values live in the tooltip and the flyout.
          <span
            className="rail-usage-pin-brand"
            key={entry.key}
            data-usage-pin={entry.key}
            aria-busy={entry.pending || undefined}
            data-tooltip={entry.tooltip}
          >
            <span className="rail-usage-pin-mark">
              <ProviderIcon provider={entry.provider} />
              {entry.accountIndex !== undefined && (
                <sup className={entry.accountSelected ? 'is-selected' : undefined}>{entry.accountIndex}</sup>
              )}
            </span>
            <UsagePinMeter entry={entry} />
            {figures && <UsagePinFigure entry={entry} />}
          </span>
        ))}
      </span>
    );
  }
  if (loading) return <InitialSurface variant="icon" />;
  return <span className="codicon codicon-pie-chart" aria-hidden="true" />;
}

/** The Usage button's accessible description: every drawn slot in order, as
 *  provider (and account), every window its tooltip names with its usage, and
 *  "Loading…" while its quota is pending. */
function usagePinDescription(rows: readonly UsagePinRow[]): string | undefined {
  if (!rows.length) return undefined;
  return rows.map((entry) => (entry.pending ? `${entry.name} · ${t('Loading…')}` : entry.name)).join('; ');
}

/** The usage button's slot stack steps by wheel notch or by its step buttons. */
function useUsageSlotStepping(
  usagePinScroll: ReturnType<typeof useUsageRailPin>['usagePinScroll'],
  railRef: { current: HTMLElement | null }
) {
  // The wheel moves the stack one slot per discrete notch; a smooth (trackpad)
  // stream of small pixel deltas accumulates to a notch before it steps.
  // Horizontal or zero vertical deltas never step.
  const wheelPixels = useRef(0);
  const stepOnWheel = (event: React.WheelEvent) => {
    if (!usagePinScroll.hasPrev && !usagePinScroll.hasNext) return;
    if (event.deltaY === 0 || Math.abs(event.deltaX) > Math.abs(event.deltaY)) return;
    const direction = event.deltaY > 0 ? 1 : -1;
    // Line and page deltas are always whole notches.
    if (event.deltaMode !== 0) {
      usagePinScroll.step(direction);
      return;
    }
    if (Math.sign(wheelPixels.current) !== direction) wheelPixels.current = 0;
    wheelPixels.current += event.deltaY;
    if (Math.abs(wheelPixels.current) < WHEEL_NOTCH_PIXELS) return;
    wheelPixels.current = 0;
    usagePinScroll.step(direction);
  };
  // A step control leaves when its end is reached; focus held on it moves to
  // the opposite control (which that very step just made available) so
  // keyboard stepping does not drop to the page.
  const focusedStep = useRef<1 | -1 | null>(null);
  const stepFromControl = (direction: 1 | -1, event: React.MouseEvent<HTMLButtonElement>) => {
    focusedStep.current = document.activeElement === event.currentTarget ? direction : null;
    usagePinScroll.step(direction);
  };
  useLayoutEffect(() => {
    const direction = focusedStep.current;
    if (direction === null) return;
    focusedStep.current = null;
    const rail = railRef.current;
    if (rail?.querySelector(`[data-rail-step="${direction}"]`)) return;
    rail?.querySelector<HTMLButtonElement>(`[data-rail-step="${-direction}"]`)?.focus();
  });
  return { stepOnWheel, stepFromControl };
}

function useSidebarUsageComponent(open: boolean) {
  const [fetched, setFetched] = useState(loadedSidebarUsageModule);
  const usageModule = fetched ?? loadedSidebarUsageModule();
  useEffect(() => {
    if (!open || usageModule) return undefined;
    let live = true;
    loadSidebarUsageModule().then(
      (module) => {
        if (live) setFetched(module);
      },
      // A failed chunk keeps the placeholder; the next open retries the load.
      () => undefined
    );
    return () => {
      live = false;
    };
  }, [open, usageModule]);
  return usageModule?.SidebarUsage;
}

function useDismissOnOutsidePress(open: boolean, dismiss: () => void) {
  useEffect(() => {
    if (!open) return undefined;
    const onPointerDown = (event: PointerEvent) => {
      const target = event.target instanceof Element ? event.target : null;
      if (
        target?.closest(
          '.rail-usage-popup, .sidebar-usage-toggle, [data-provider-account-overlay], [data-usage-menu-overlay], .usage-limits-menu'
        )
      )
        return;
      dismiss();
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'Escape') dismiss();
    };
    document.addEventListener('pointerdown', onPointerDown, true);
    document.addEventListener('keydown', onKeyDown);
    return () => {
      document.removeEventListener('pointerdown', onPointerDown, true);
      document.removeEventListener('keydown', onKeyDown);
    };
  }, [open, dismiss]);
}

/** Where the flyout stands: level with the top edge of what opened it in the rail's upper section, with its bottom edge in
 *  the lower one. In px from that edge of the viewport. */
type UsageAnchor = { edge: 'top' | 'bottom'; at: number };

/** Clear of the viewport's edges. */
const POPUP_EDGE = 8;

function usageAnchorOf(element: HTMLElement): UsageAnchor {
  const bounds = element.getBoundingClientRect();
  const upper = element.closest('[data-rail-section]')?.getAttribute('data-rail-section') === 'upper';
  if (upper) return { edge: 'top', at: Math.max(POPUP_EDGE, Math.round(bounds.top)) };
  const height = window.visualViewport?.height ?? window.innerHeight;
  return { edge: 'bottom', at: Math.max(POPUP_EDGE, Math.round(height - bounds.bottom)) };
}

/** A flyout that opens downward moves up as far as its height asks. */
function useDownwardFlyout(open: boolean, { edge, at }: UsageAnchor) {
  const popup = useRef<HTMLDivElement | null>(null);
  useLayoutEffect(() => {
    const element = popup.current;
    if (!open || edge !== 'top' || !element) return undefined;
    const place = () => {
      const height = window.visualViewport?.height ?? window.innerHeight;
      element.style.top = `${Math.max(POPUP_EDGE, Math.min(at, height - POPUP_EDGE - element.offsetHeight))}px`;
    };
    place();
    const observer = new ResizeObserver(place);
    observer.observe(element);
    window.addEventListener('resize', place);
    return () => {
      observer.disconnect();
      window.removeEventListener('resize', place);
    };
  }, [open, edge, at]);
  return popup;
}

/** `attached`: the usage list shows on a side instead. */
function useUsageFlyout(attached: boolean) {
  const [usageOpen, setUsageOpen] = useState(false);
  // ABB: the usage flyout closes on hardware back.
  useMobileBack(usageOpen, () => setUsageOpen(false));
  // Anchored to the Usage button itself, measured at open time (static offsets
  // drifted a few px from the real rail layout).
  const [usageAnchor, setUsageAnchor] = useState<UsageAnchor>({ edge: 'bottom', at: 48 });
  const usagePopup = useDownwardFlyout(usageOpen, usageAnchor);
  const SidebarUsage = useSidebarUsageComponent(usageOpen || attached);
  const closeUsage = useCallback(() => setUsageOpen(false), []);
  useDismissOnOutsidePress(usageOpen, closeUsage);
  useEffect(() => {
    if (attached) closeUsage();
  }, [attached, closeUsage]);
  const toggleUsage = (element: HTMLElement) => {
    const anchor = usageAnchorOf(element);
    commitImmediateOverlay(() => {
      if (!usageOpen) setUsageAnchor(anchor);
      setUsageOpen((open) => !open);
    });
  };
  return {
    usageOpen,
    setUsageOpen,
    usageAnchor,
    usagePopup,
    toggleUsage,
    SidebarUsage,
  };
}

/** The rail's height, measured before the first paint, so that no stack taller than its room is ever drawn. */
function useRailHeight(rail: { current: HTMLElement | null }): number {
  const [height, setHeight] = useState(Number.POSITIVE_INFINITY);
  useLayoutEffect(() => {
    const element = rail.current;
    if (!element) return undefined;
    const measure = () => setHeight(element.clientHeight);
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(element);
    return () => observer.disconnect();
  }, [rail]);
  return height;
}

const codicon = (name: string) => <span className={`codicon codicon-${name}`} aria-hidden="true" />;

// Memoised: the rail sits beside every App commit (a session switch is four)
// and changes only with its destinations, the shown one and Settings.
export const ActivityRail = memo(function ActivityRail({
  settingsOpen,
  onOpenSettings,
  desktopUpdaterState,
  onInstallDesktopUpdate,
  onOpenProviders,
  onOpenUsageStats,
  usageApi,
  navigationItems,
  activeNavigationIds,
  onSelectNavigation,
  onShowAttachedUsage,
  newsVersion,
  onOpenNews,
}: {
  /** The settings surface is open, so the rail-foot button reads selected. */
  settingsOpen: boolean;
  /** A section opens Settings on it (the update slot's "see progress"). */
  onOpenSettings(section?: RailUpdateSettingsTarget): void;
  /** The desktop app's own updater, for the slot above Usage. */
  desktopUpdaterState?: DesktopUpdaterState;
  onInstallDesktopUpdate?(): void;
  onOpenProviders?(): void;
  /** Opens the token-usage statistics dialog from the usage flyout header. */
  onOpenUsageStats?(): void;
  /** Overridable only for tests; the rail warms usage through the host API. */
  usageApi?: UsageApi;
  navigationItems: readonly WorkbenchSideViewDescriptor[];
  /** The views on screen. */
  activeNavigationIds: readonly WorkbenchSideViewId[];
  onSelectNavigation(id: WorkbenchSideViewId): void;
  /** Leads to the usage list where it is attached. False: it is not, or shows nowhere now, and the popup opens. */
  onShowAttachedUsage?(): boolean;
  /** The version whose news waits in the closed left panel. */
  newsVersion?: string;
  onOpenNews?(): void;
}) {
  const attachedUsage = useSideUsageSlot();
  const attachedShown = attachedUsage.element !== null && attachedUsage.active;
  const { usageOpen, setUsageOpen, usageAnchor, usagePopup, toggleUsage, SidebarUsage } = useUsageFlyout(attachedShown);
  const usageMenu = useSideViewMenu('usage');
  const plainBrowserChrome = usePlainBrowserChrome();
  const usageEnabled = desktopFeatureEnabled('usage');
  const settingsOffered = desktopFeatureEnabled('settings');
  const statsOffered = useStatsEntry();
  const railLayout = useActivityRailLayout();
  // The cached rows only: the rail asks for live usage itself, when its meter is pinned or open (below).
  const usageSnapshot = useSyncExternalStore(subscribeUsageDashboardCache, getUsageDashboardSnapshot);
  const railRef = useRef<HTMLElement | null>(null);
  const railHeight = useRailHeight(railRef);
  const railUpdate = useRailUpdate(desktopUpdaterState, onInstallDesktopUpdate, onOpenSettings);
  const arrangement = useSideViewArrangement();
  const views = [...navigationItems.map(({ id }) => id), ...(usageEnabled ? ['usage' as const] : [])];
  const onRail = railItems(
    railLayout.layout,
    new Set<string>([
      ...views.filter((id) => !standsWithAnother(arrangement, id)),
      ...(statsOffered ? ['statistics'] : []),
      ...(settingsOffered ? ['settings'] : []),
    ])
  );
  const switcherOnRail = plainBrowserChrome && remotePcSurface();
  const railRoom = railHeight - (switcherOnRail ? RAIL_CELL : 0);
  const otherCells =
    [...onRail.upper, ...onRail.lower].filter((id) => id !== 'usage').length +
    [railUpdate, newsVersion].filter(Boolean).length +
    // More.
    1;
  const {
    usagePinned,
    toggleUsagePin,
    railBars,
    setRailBars,
    accountsExpanded,
    setAccountsExpanded,
    railSlots,
    setRailSlots,
    railPercent,
    setRailPercent,
    hiddenUsageRows,
    toggleUsageRow,
    usagePinRows,
    usageHeight,
    usagePinScroll,
    loading: usagePinLoading,
  } = useUsageRailPin(usageSnapshot, usageEnabled, railRoom - otherCells * RAIL_CELL, usageApi ?? window.mixdogDesktop);
  const { stepOnWheel, stepFromControl } = useUsageSlotStepping(usagePinScroll, railRef);
  // The cached rows paint at once; the live read and its cadence start only
  // for a meter that is pinned or an open flyout, and never before the
  // restored conversation is shown.
  const usageLive = usageEnabled && (usagePinned || usageOpen || attachedShown);
  useEffect(() => {
    if (!usageLive) return undefined;
    const api = usageApi ?? window.mixdogDesktop;
    let release: (() => void) | undefined;
    const cancel = afterStartupReads(() => {
      release = holdUsageDashboardCadence(api);
      void refreshUsageDashboard(api);
    });
    return () => {
      cancel();
      release?.();
    };
  }, [usageApi, usageLive]);
  /** `close`: the popup goes before what the list opens; the attached list stays. */
  const usageList = (close: () => void) =>
    SidebarUsage ? (
      <SidebarUsage
        sidebarOpen
        api={usageApi}
        onAddProviders={() => {
          close();
          (onOpenProviders || onOpenSettings)();
        }}
        onOpenStats={
          onOpenUsageStats &&
          (() => {
            close();
            onOpenUsageStats();
          })
        }
        pinned={usagePinned}
        onTogglePin={toggleUsagePin}
        railBars={railBars}
        onRailBarsChange={setRailBars}
        accountsExpanded={accountsExpanded}
        onAccountsExpandedChange={setAccountsExpanded}
        railSlots={railSlots}
        onRailSlotsChange={setRailSlots}
        railPercent={railPercent}
        onRailPercentChange={setRailPercent}
        hiddenRows={hiddenUsageRows}
        onToggleRow={toggleUsageRow}
      />
    ) : (
      <InitialSurface />
    );
  const stepRow = (direction: 1 | -1, label: string, icon: React.ReactNode) => (
    <div className="rail-usage-pin-step-row" data-rail-key={`usage${direction}`}>
      <button
        type="button"
        className="rail-usage-pin-step"
        aria-label={label}
        data-rail-step={direction}
        onClick={(event) => stepFromControl(direction, event)}
      >
        {icon}
      </button>
    </div>
  );
  const destinations: RailItem[] = navigationItems.map((entry) => {
    const Icon = entry.icon;
    return {
      id: entry.id,
      label: entry.tooltip || entry.label,
      icon: (size) => <Icon size={size} aria-hidden="true" />,
      active: activeNavigationIds.includes(entry.id),
      button: { 'aria-label': entry.label, 'data-side-view': entry.id },
      view: entry.id,
      onSelect: () => onSelectNavigation(entry.id),
      onPrefetch: entry.onPrefetch,
    };
  });
  if (usageEnabled)
    destinations.push({
      id: 'usage',
      label: t('Usage'),
      // Pie-slice glyph: the classic usage/quota mark — gauge, columns and gantt bars all read clipped or generic at
      // 20px (user feedback). Pinned, its button becomes the brand stack.
      icon: () => codicon('pie-chart'),
      face: usagePinGlyph(
        usagePinRows,
        usagePinLoading,
        railPercent ? (railBars === 'short-long' ? 'two' : 'one') : ''
      ),
      active: activeNavigationIds.includes('usage'),
      button: {
        ...usageMenu.menuProps,
        className: `sidebar-usage-toggle ${usageOpen ? 'is-active' : ''}${usagePinRows.length ? ' is-pinned' : ''}`,
        'aria-description': usagePinDescription(usagePinRows),
        'aria-expanded': usageOpen,
        'aria-haspopup': 'dialog',
        onWheel: stepOnWheel,
      },
      above:
        usagePinScroll.hasPrev &&
        stepRow(-1, t('Show earlier slots'), <ChevronUp size={8} strokeWidth={4.5} aria-hidden="true" />),
      below:
        usagePinScroll.hasNext &&
        stepRow(1, t('Show more slots'), <ChevronDown size={8} strokeWidth={4.5} aria-hidden="true" />),
      view: 'usage',
      onSelect: () => {
        if (!usageOpen && onShowAttachedUsage?.()) return;
        const from = ['usage', 'more'].map((key) => railRef.current?.querySelector(`[data-rail-key="${key}"]`));
        const opener = from.find((element) => element instanceof HTMLElement);
        if (opener) toggleUsage(opener);
      },
      onPrefetch: prefetchSidebarUsage,
      onTake: () => setUsageOpen(false),
    });
  if (statsOffered)
    destinations.push({
      id: 'statistics',
      label: t('Statistics'),
      icon: (size) => <ChartColumn size={size} aria-hidden="true" />,
      active: false,
      button: { 'aria-haspopup': 'dialog', 'data-open-stats': '' },
      onSelect: openSharedStats,
    });
  if (settingsOffered)
    destinations.push({
      id: 'settings',
      label: t('Settings'),
      icon: () => codicon('settings-gear'),
      active: settingsOpen,
      button: {
        'aria-label': t('Open settings'),
        className: 'sidebar-settings-button',
        onPointerDown: (event) => event.button === 0 && prepareSettingsWindow(),
      },
      onSelect: () => onOpenSettings(),
    });
  return (
    <aside className="activity-rail" aria-label={t('Activity Bar')} ref={railRef}>
      {/* A plain browser tab has no title band: the PC switcher heads the rail. */}
      {plainBrowserChrome && <RemotePcSwitcher placement="rail" />}
      <ActivityRailNavigation
        rail={railRef}
        room={railRoom}
        destinations={destinations}
        items={onRail}
        layout={railLayout}
        usageHeight={usageHeight}
        news={newsVersion && onOpenNews && <RailNewsMark version={newsVersion} onOpen={onOpenNews} />}
        // Directly above Settings (user: 설정 버튼 위).
        update={railUpdate && <RailUpdateSlot update={railUpdate} />}
      />
      {usageOpen && !attachedShown && (
        <div
          ref={usagePopup}
          className="rail-usage-popup"
          role="dialog"
          aria-label={t('OAuth usage')}
          style={
            {
              '--rail-usage-popup-bottom': `${usageAnchor.at}px`,
              width: DESKTOP_SIDEBAR_MIN_WIDTH + 88,
              maxWidth: 'calc(100vw - 116px)',
            } as React.CSSProperties
          }
          data-state="open"
          data-opens={usageAnchor.edge === 'top' ? 'down' : 'up'}
        >
          {/* The popup shares the rail's host API so its open-time revalidation
            hits the same store entry the rail already prewarmed. */}
          {usageList(() => setUsageOpen(false))}
        </div>
      )}
      {usageMenu.menu}
      {/* Drawn only while its side is on screen, as the popup is: a hidden list reads nothing. */}
      {usageEnabled &&
        attachedShown &&
        attachedUsage.element &&
        createPortal(
          <SideViewScope id="usage" active>
            {usageList(() => {})}
          </SideViewScope>,
          attachedUsage.element
        )}
    </aside>
  );
});
