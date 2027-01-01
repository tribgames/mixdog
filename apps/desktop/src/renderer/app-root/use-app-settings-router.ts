import { useCallback, useEffect } from 'react';
import { desktopFeatureEnabled } from '../desktop-feature-config';
import { extensionSectionForSettings, type ExtensionsSection } from '../extension-sections';
import type { SettingsSection as SlashSettingsSection } from '../slash-commands';
import { loadSettingsViewModule, loadSidebarPanelModule } from '../app-shell-components';
import type { SettingsCategory } from '../settings/settings-items';
import { requestOpenModelPicker } from '../model-picker-event';
import { useAppUiOpenRequest } from '../app-shell-ui-open-request';
import { useSetupDesktopRequest } from '../use-setup-desktop-request';
import { useSettingsChangeSync, useSetupChangeAnnouncer } from '../setup-change-refresh';
import { useProviderModelsSync } from '../sidebar-reference-cache';
import type { Snapshot } from '../desktop-types';
import {
  followSettingsWindow,
  openSettingsWindow,
  reportSettingsTour,
  settingsHaveWindow,
  type SettingsTour,
} from '../separate/settings-window';
import { followStudioSettings } from '../separate/studio-settings';
import { subscribeSetupLanes } from '../separate/setup-lanes';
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

  focusSession?: (sessionId: string) => void;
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
  focusSession,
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
      if (section === 'model') {
        // Closed before the request: with no provider connected the picker answers it by opening Settings itself.
        setSettingsOpen(false);
        setCommandSurface(null);
        if (requestOpenModelPicker()) return;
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
      // Settings asked for anything else no longer show the tour's stop.
      if (!tour) reportSettingsTour('skip');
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

  useAppUiOpenRequest({ focusSession, openConversationCommandSurface, openSettings });

  useSetupDesktopRequest(setupUiRequest, sessionId, window.mixdogDesktop, subscribeSetupLanes);
  useSetupChangeAnnouncer(setupChanged, sessionId, subscribeSetupLanes);
  useProviderModelsSync(window.mixdogDesktop);
  useSettingsChangeSync(window.mixdogDesktop);
  useEffect(followSettingsWindow, []);
  useEffect(followStudioSettings, []);

  return {
    openSettings,
  };
}
