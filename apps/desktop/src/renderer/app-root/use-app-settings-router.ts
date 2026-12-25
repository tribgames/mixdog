import { useCallback, useEffect } from 'react';
import { desktopFeatureEnabled } from '../desktop-feature-config';
import { extensionSectionForSettings, type ExtensionsSection } from '../extension-sections';
import type { SettingsSection as SlashSettingsSection } from '../slash-commands';
import { loadSettingsViewModule, loadSidebarPanelModule } from '../app-shell-components';
import type { SettingsCategory } from '../settings/settings-items';
import { requestOpenModelPicker } from '../model-picker-event';
import { useAppUiOpenRequest, type SetupLaneSource } from '../app-shell-ui-open-request';
import { defaultSessionLaneStore } from '../session-lane-store';
import { useSetupDesktopRequest } from '../use-setup-desktop-request';
import { useSettingsChangeSync, useSetupChangeAnnouncer } from '../setup-change-refresh';
import { useProviderModelsSync } from '../sidebar-reference-cache';
import type { Snapshot } from '../desktop-types';
import {
  followSettingsWindow,
  openSettingsWindow,
  settingsHaveWindow,
  type SettingsTour,
} from '../separate/settings-window';
import { followStudioSettings } from '../separate/studio-settings';
import type { useAppShellPanels } from '../use-app-shell-panels';
import type { useAppSideDocks } from '../use-app-side-docks';

export interface UseAppSettingsRouterOptions {
  sideViewPlaces: Pick<ReturnType<typeof useAppSideDocks>['sideViewPlaces'], 'showSideView'>;
  setExtensionsSection: (section: ExtensionsSection) => void;
  setSettingsOpen: (open: boolean) => void;
  setCommandSurface: ReturnType<typeof useAppShellPanels>['setCommandSurface'];
  mountSidebarPanel: ReturnType<typeof useAppShellPanels>['mountSidebarPanel'];
  trackSidebarPanelModule: (name: string, promise: Promise<unknown>) => void;
  setSettingsSection: ReturnType<typeof useAppShellPanels>['setSettingsSection'];

  uiOpenRequest: Snapshot['uiOpenRequest'];
  sessionId: Snapshot['sessionId'];
  openConversationCommandSurface: ReturnType<typeof useAppShellPanels>['openConversationCommandSurface'];
  setupUiRequest: Snapshot['setupUiRequest'];
  setupChanged?: Snapshot['setupChanged'];
}

export function useAppSettingsRouter({
  sideViewPlaces: { showSideView },
  setExtensionsSection,
  setSettingsOpen,
  setCommandSurface,
  mountSidebarPanel,
  trackSidebarPanelModule,
  setSettingsSection,
  uiOpenRequest,
  sessionId,
  openConversationCommandSurface,
  setupUiRequest,
  setupChanged,
}: UseAppSettingsRouterOptions) {
  const openSettings = useCallback(
    (section: SlashSettingsSection | SettingsCategory | null = null, tour?: SettingsTour) => {
      if (section === 'skills') {
        setSettingsOpen(false);
        setCommandSurface(null);
        mountSidebarPanel('skills');
        trackSidebarPanelModule('skills', loadSidebarPanelModule.skills());
        showSideView('skills');
        return;
      }
      const extensionSection = extensionSectionForSettings(section);
      if (extensionSection) {
        if (!desktopFeatureEnabled('extensions')) return;
        setExtensionsSection(extensionSection);
        setSettingsOpen(false);
        setCommandSurface(null);
        mountSidebarPanel('extensions');
        trackSidebarPanelModule('extensions', loadSidebarPanelModule.extensions());
        showSideView('extensions');
        return;
      }
      if (section === 'model' && requestOpenModelPicker()) {
        setSettingsOpen(false);
        setCommandSurface(null);
        return;
      }
      if (section === 'workflow' || section === 'websearch' || section === 'model') {
        if (!desktopFeatureEnabled('projects')) return;
        setSettingsOpen(false);
        setCommandSurface(null);
        mountSidebarPanel('workflows');
        trackSidebarPanelModule('workflows', loadSidebarPanelModule.workflows());
        showSideView('workflows');
        return;
      }
      if (!desktopFeatureEnabled('settings')) return;
      const page = section === 'memory' ? 'memory-enabled' : section;
      if (settingsHaveWindow()) {
        setCommandSurface(null);
        openSettingsWindow({ section: page, tour });
        return;
      }
      (window as unknown as Record<string, unknown>).__mixdogSettingsOpenAt = performance.now();
      void loadSettingsViewModule().catch(() => undefined);
      setCommandSurface(null);
      setSettingsSection(page);
      setSettingsOpen(true);
    },
    [
      mountSidebarPanel,
      trackSidebarPanelModule,
      showSideView,
      setCommandSurface,
      setSettingsOpen,
      setSettingsSection,
      setExtensionsSection,
    ]
  );

  // Setup requests from split-pane sessions arrive on their session lanes.
  // Only a session this window shows may navigate it or claim a request.
  const subscribeSessionLanes = useCallback<SetupLaneSource>(
    (listener) =>
      window.mixdogDesktop.subscribeSessionState?.((update) => {
        if (defaultSessionLaneStore.subscribedSessionIds().includes(update.sessionId)) listener(update);
      }) ?? (() => {}),
    []
  );

  useAppUiOpenRequest({
    uiOpenRequest,
    sessionId,
    openConversationCommandSurface,
    openSettings,
    subscribeSessionLanes,
  });

  useSetupDesktopRequest(setupUiRequest, sessionId, window.mixdogDesktop, subscribeSessionLanes);
  useSetupChangeAnnouncer(setupChanged, sessionId, subscribeSessionLanes);
  useProviderModelsSync(window.mixdogDesktop);
  useSettingsChangeSync(window.mixdogDesktop);
  useEffect(followSettingsWindow, []);
  useEffect(followStudioSettings, []);

  return {
    openSettings,
  };
}
