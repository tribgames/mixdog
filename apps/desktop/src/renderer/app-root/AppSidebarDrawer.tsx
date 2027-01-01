import type React from 'react';
import { memo, useCallback, useDeferredValue, useEffect, useMemo, useState } from 'react';
import { ActivityRail } from '../ActivityRail';
import type { DesktopUpdaterState } from '../../shared/contract';
import type { RailUpdateSettingsTarget } from '../RailUpdateSlot';
import { useStableEvent } from '../use-stable-event';
import { OPEN_AGENTS_VIEW_EVENT } from '../mixy-identity';
import { useEdgeSwipeDrawers } from '../use-edge-swipe-drawers';
import { isMobileDeviceSurface, useMobileRemoteSurface } from '../mobile-surface';
import { RemotePcCard, remotePcSurface } from '../RemotePcSwitcher';
import { WorkbenchSidePanel, type WorkbenchSide, type WorkbenchSideViewId } from '../workbench-side-view-layout';
import { SidebarDiffColumn } from '../sidebar-diff-column';
import { useShownSidePanelViews } from '../side-panel-views';
import { railSideViews, sideViewHost } from '../side-view-groups';
import { SideViewScope } from '../side-view-title';
import type { StarterGuide as StarterGuideComponent } from '../StarterGuide';
import { starterGuideModule } from '../first-screen-deferred';
import { START_STARTER_TOUR_EVENT, starterGuideRetiredLocally } from '../starter-guide-gate';
import { useDeferredModule } from '../deferred-module';
import { settingsViewModule } from '../app-shell-components';
import { desktopFeatureEnabled } from '../desktop-feature-config';
import type { useAppShellPanels } from '../use-app-shell-panels';
import type { useAppSideDocks } from '../use-app-side-docks';
import type { createAppSideViewDescriptors } from '../app-side-view-descriptors';
import type { useAppSettingsRouter } from './use-app-settings-router';
import { closeSettingsWindow, settingsHaveWindow } from '../separate/settings-window';
import type { ReleaseWays } from './release-places';
import { useReleaseNews } from './use-release-news';
import { useSettingsOpenRequest } from './use-settings-open-request';

interface AppSidebarDrawerProps {
  sidebarOpen: boolean;
  sidebarMotion: ReturnType<typeof useAppShellPanels>['sidebarMotion'];
  openSidebar: () => void;
  applySidebarOpen: (open: boolean) => void;
  settingsOpen: boolean;
  setSettingsOpen: (open: boolean) => void;
  /** Onboarding is open or still deciding whether to open. */
  onboardingActive: boolean;
  closeSidebarForNavigation: (motion?: 'animated' | 'instant') => void;
  openSettings: ReturnType<typeof useAppSettingsRouter>['openSettings'];
  /** This desktop app's updater: the rail's update slot reads and installs it. */
  updaterState: DesktopUpdaterState;
  /** Opens the install confirmation for a ready desktop update. */
  openDesktopUpdate: () => void;
  focusComposer: () => void;
  /** Names what the workspace shows. */
  shownKey: string;
  /** Where the popup of an update can lead to in the workspace. */
  releaseWays: ReleaseWays;
  setCommandSurface: ReturnType<typeof useAppShellPanels>['setCommandSurface'];

  workbenchSideLayout: ReturnType<typeof useAppSideDocks>['workbenchSideLayout'];
  /** Usage attached in the side panel, shown there; false where its panel has no place for it. */
  showInSidePanel?: ReturnType<typeof useAppSideDocks>['sideViewPlaces']['showInSidePanel'];
  sideViewDescriptors: ReturnType<typeof createAppSideViewDescriptors>;
  activeSideViews: ReturnType<typeof useAppSideDocks>['activeSideViews'];
  selectWorkbenchSideView: (viewId: WorkbenchSideViewId) => void;
  renderWorkbenchSideView: (side: WorkbenchSide, id: WorkbenchSideViewId, active: boolean) => React.ReactNode;

  sidebarDiff: ReturnType<typeof useAppSideDocks>['sidebarDiff'];
  closeSidebarDiff: () => void;
  openFileTab: (project: string, rel: string, line?: number) => void;
  mountedSidebarPanels: ReturnType<typeof useAppShellPanels>['mountedSidebarPanels'];
  /** What the left views render from (useAppWorkbenchViews): one identity
   *  per change. */
  leftViewInputs?: object;
}

const inputIds = new WeakMap<object, number>();
let lastInputId = 0;
/** A stable id per inputs identity; '' when there are none. */
function inputsKey(inputs: object | undefined): string {
  if (!inputs) return '';
  let id = inputIds.get(inputs);
  if (id === undefined) {
    lastInputId += 1;
    id = lastInputId;
    inputIds.set(inputs, id);
  }
  return String(id);
}

/** The desktop sidebar's footer guide. Phones never render it, so its chunk
 *  stays off their first screen; a desktop boot holds the cover until it is in. */
const StarterGuide = memo(function StarterGuide(props: React.ComponentProps<typeof StarterGuideComponent>) {
  const module = useDeferredModule(starterGuideModule, { bootSurface: 'starter-guide' });
  return module ? <module.StarterGuide {...props} /> : null;
});

/** Phones and tablets get no starter guide (welcome, tour, checklist), and a guide closed for good loads no chunk until
 *  its tour is asked for again. */
function useStarterGuide(): { shown: boolean; replay: number } {
  const [retired] = useState(starterGuideRetiredLocally);
  const [replay, setReplay] = useState(0);
  useEffect(() => {
    const again = () => setReplay((count) => count + 1);
    window.addEventListener(START_STARTER_TOUR_EVENT, again);
    return () => window.removeEventListener(START_STARTER_TOUR_EVENT, again);
  }, []);
  return { shown: (!retired || replay > 0) && !isMobileDeviceSurface(), replay };
}

export function AppSidebarDrawer({
  sidebarOpen,
  sidebarMotion,
  openSidebar,
  applySidebarOpen,
  settingsOpen,
  setSettingsOpen,
  onboardingActive,
  closeSidebarForNavigation,
  openSettings,
  updaterState,
  openDesktopUpdate,
  focusComposer,
  shownKey,
  releaseWays,
  setCommandSurface,
  workbenchSideLayout,
  showInSidePanel,
  sideViewDescriptors,
  activeSideViews,
  selectWorkbenchSideView,
  renderWorkbenchSideView,
  sidebarDiff,
  closeSidebarDiff,
  openFileTab,
  mountedSidebarPanels,
  leftViewInputs,
}: AppSidebarDrawerProps) {
  const phone = useMobileRemoteSurface();
  const starterGuide = useStarterGuide();
  const shownViewInputs = inputsKey(useDeferredValue(leftViewInputs));
  const sideLayout = workbenchSideLayout.layout;
  const shownView = activeSideViews.left;
  const shownGroup = useMemo(
    () => sideLayout.left.find((group) => shownView !== null && group.includes(shownView)) ?? [],
    [sideLayout, shownView]
  );
  const panelsKey = useCallback(
    (id: WorkbenchSideViewId) =>
      `${mountedSidebarPanels.has(id) ? 'mounted' : ''}${shownGroup.includes(id) ? `:${shownViewInputs}` : ''}`,
    [mountedSidebarPanels, shownGroup, shownViewInputs]
  );
  useEdgeSwipeDrawers({ sidebarOpen, openSidebar, applySidebarOpen });
  const { request: requestSettingsOpen, cancel: cancelSettingsOpen } = useSettingsOpenRequest({
    module: settingsViewModule,
    waits: () => desktopFeatureEnabled('settings') && !settingsHaveWindow(),
    settingsOpen,
  });
  const openSettingsFromRail = useStableEvent((...request: Parameters<typeof openSettings>) => {
    news.cancelNotes();
    requestSettingsOpen(() => {
      closeSidebarForNavigation('instant');
      openSettings(...request);
    });
  });
  /** The user goes elsewhere: nothing asked for before opens over it. */
  const cancelOpens = () => {
    cancelSettingsOpen();
    news.cancelNotes();
  };
  const openRailSettings = useStableEvent((section?: RailUpdateSettingsTarget) => openSettingsFromRail(section));
  const installRailDesktopUpdate = useStableEvent(() => openDesktopUpdate());
  const openRailProviders = useStableEvent(() => openSettingsFromRail('providers'));
  const openUsageStats = useStableEvent(() => {
    cancelOpens();
    setCommandSurface('stats');
  });
  const closeSettings = useStableEvent(() => {
    cancelSettingsOpen();
    setSettingsOpen(false);
    closeSettingsWindow();
  });
  const selectSideView = useStableEvent((id: WorkbenchSideViewId) => {
    cancelOpens();
    sideViewDescriptors.get(id)?.onActivate?.(activeSideViews.left === id && sidebarOpen);
    selectWorkbenchSideView(id);
  });
  // A routine view with no bot sends the user to make the representative bot.
  useEffect(() => {
    const onAgentsView = () => {
      selectSideView('agents');
      applySidebarOpen(true);
    };
    window.addEventListener(OPEN_AGENTS_VIEW_EVENT, onAgentsView);
    return () => window.removeEventListener(OPEN_AGENTS_VIEW_EVENT, onAgentsView);
  }, [selectSideView, applySidebarOpen]);
  const navigationItems = useMemo(
    () =>
      railSideViews(sideLayout).flatMap((id) => {
        const descriptor = sideViewDescriptors.get(id);
        return descriptor ? [descriptor] : [];
      }),
    [sideLayout, sideViewDescriptors]
  );
  const shownInPanel = useShownSidePanelViews();
  const activeNavigationIds = useMemo(
    () => (sidebarOpen ? [...shownGroup, ...shownInPanel] : shownInPanel),
    [sidebarOpen, shownGroup, shownInPanel]
  );
  /** For the tour: selecting a view that shows would fold it, and the built-in extensions are on one of two tabs. */
  const showTourView = useStableEvent((id: WorkbenchSideViewId) => {
    if (id === 'extensions') openSettings('plugins');
    else if (!activeNavigationIds.includes(id)) selectSideView(id);
  });
  const usageHost = sideViewHost(sideLayout, 'usage');
  const showAttachedUsage = useStableEvent((): boolean => {
    if (usageHost === 'left') selectSideView('usage');
    return usageHost === 'left' || (usageHost === 'panel' && showInSidePanel?.('usage') === true);
  });
  const news = useReleaseNews({
    panelOpen: sidebarOpen,
    openPanel: openSidebar,
    place: `${shownView} ${shownKey}`,
    settingsOpen,
    onboardingActive,
    openSettings: openSettingsFromRail,
    cancelSettingsOpen,
    ways: releaseWays,
    focusComposer,
  });
  return (
    <div
      className="sidebar-drawer-frame"
      data-state={sidebarOpen ? 'open' : 'closed'}
      data-motion={sidebarMotion}
      // The PC card's grid (07-mobile-chrome.css); RemotePcCard renders
      // exactly when this holds.
      data-remote-pc={phone && remotePcSurface() ? 'true' : undefined}
    >
      {/* Phone drawer: the PC being driven sits above the rail and whichever
          side panel is active (renders nothing off a remote surface). */}
      {phone && <RemotePcCard drawerOpen={sidebarOpen} />}
      <ActivityRail
        settingsOpen={settingsOpen}
        onOpenSettings={openRailSettings}
        desktopUpdaterState={updaterState}
        onInstallDesktopUpdate={installRailDesktopUpdate}
        onOpenProviders={openRailProviders}
        onOpenUsageStats={openUsageStats}
        navigationItems={navigationItems}
        activeNavigationIds={activeNavigationIds}
        onSelectNavigation={selectSideView}
        onShowAttachedUsage={showAttachedUsage}
        // A phone shows the rail together with its panel only.
        newsVersion={phone ? undefined : news.railVersion}
        onOpenNews={news.openFromRail}
      />
      <WorkbenchSidePanel
        side="left"
        open={sidebarOpen}
        groups={workbenchSideLayout.layout.left}
        activeRoot={activeSideViews.left}
        descriptors={sideViewDescriptors}
        onSelect={selectSideView}
        renderView={(id, active) => (
          <SideViewScope id={id} active={active}>
            {renderWorkbenchSideView('left', id, active)}
          </SideViewScope>
        )}
        hiddenKey={panelsKey}
        footer={
          <>
            {news.card}
            {starterGuide.shown && (
              <StarterGuide
                descriptors={sideViewDescriptors}
                onboardingActive={onboardingActive}
                settingsOpen={settingsOpen}
                replay={starterGuide.replay}
                onOpenView={showTourView}
                onOpenSettings={openSettingsFromRail}
                onCloseSettings={closeSettings}
              />
            )}
          </>
        }
      />
      <SidebarDiffColumn
        diff={sidebarDiff?.diff ?? null}
        showing={Boolean(sidebarDiff) && sidebarOpen && shownGroup.some((id) => id === sidebarDiff?.view)}
        onClose={closeSidebarDiff}
        openFileTab={openFileTab}
      />
      {news.popups}
    </div>
  );
}
