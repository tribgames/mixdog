import { useEffect } from 'react';
import { flushSync } from 'react-dom';
import type { SetupOpenRequest } from '../shared/setup-open-request';
import { extensionSectionForSettings } from './extension-sections';
import { requestOpenModelPicker } from './model-picker-event';
import { defaultSessionLaneStore } from './session-lane-store';
import { categoryForSettingsItem, type SettingsSection as SettingsPageItem } from './settings/settings-items';
import { useSettingsPages } from './settings/use-settings-pages';
import {
  resolveDesktopSlashCommand,
  type CommandSurface as CommandSurfaceName,
  type SettingsSection as SlashSettingsSection,
} from './slash-commands';
import { useStableEvent } from './use-stable-event';
import { isVisibleSession } from './use-visible-sessions';

// Setup `open` targets that are settings sections without a slash command
// (SETUP_SECTION_OPEN_TARGETS in the runtime setup tool).
const SETUP_SECTION_TARGETS: Readonly<Record<string, SlashSettingsSection>> = {
  developer: 'developer',
  voice: 'voice',
  connection: 'connection',
};

const SIDE_VIEW_SECTIONS: ReadonlySet<string> = new Set(['workflow', 'websearch', 'skills']);

/** Session-lane publications, already limited by the caller to the sessions
 *  this window shows. */
export type SetupLaneSource = (listener: (update: { sessionId: string; snapshot: unknown }) => void) => () => void;

/** The lanes of the sessions this window shows: only such a session may claim a request. */
export const subscribeShownLanes: SetupLaneSource = (listener) =>
  window.mixdogDesktop?.subscribeSessionState?.((update) => {
    if (defaultSessionLaneStore.subscribedSessionIds().includes(update.sessionId)) listener(update);
  }) ?? (() => {});

interface UiOpenRequestProps {
  /** Brings the pane of a conversation this window shows into focus. */
  focusSession?: (sessionId: string) => void;
  openConversationCommandSurface: (surface: CommandSurfaceName, sessionId?: string) => void;
  openSettings: (section?: SlashSettingsSection | null) => void;
}

/** Opens the pages the setup tool asks for a conversation this window shows. */
export function useAppUiOpenRequest({
  focusSession,
  openConversationCommandSurface,
  openSettings,
}: UiOpenRequestProps) {
  const { has: hasPage } = useSettingsPages();
  /** Whether this app has the page and opened it. */
  const open = (target: string, sessionId: string): boolean => {
    const command = resolveDesktopSlashCommand(target);
    if (command?.surface) {
      openConversationCommandSurface(command.surface, sessionId);
      return true;
    }
    if (command?.settingsRow === 'model') {
      // The picker is the focused conversation's: its composer has to be listening before it is asked.
      flushSync(() => focusSession?.(sessionId));
      return requestOpenModelPicker();
    }
    const section = command?.settingsRow ?? SETUP_SECTION_TARGETS[target] ?? null;
    if (!section && command?.action !== 'settings') return false;
    const isSideView = section && (SIDE_VIEW_SECTIONS.has(section) || extensionSectionForSettings(section));
    if (section && !isSideView && !hasPage(categoryForSettingsItem(section as SettingsPageItem))) return false;
    openSettings(section);
    return true;
  };
  const answer = useStableEvent(({ id, sessionId, target, decline }: SetupOpenRequest) => {
    // A subscription outlives its pane a while.
    if (!isVisibleSession(sessionId)) {
      decline();
      return;
    }
    const owner = crypto.randomUUID();
    const api = window.mixdogDesktop;
    void (async () => {
      const claimed = await api.invokeCapability({ capability: 'claimSetupRequest', args: [id, owner], sessionId });
      if (!claimed.value) return;
      let opened = false;
      try {
        opened = open(target, sessionId);
      } finally {
        await api.invokeCapability({
          capability: 'completeSetupRequest',
          args: [id, owner, { result: { opened } }],
          sessionId,
        });
      }
    })().catch((error) => console.error('The page the setup tool asked for did not open:', error));
  });
  useEffect(() => window.mixdogDesktop?.subscribeSetupOpenRequests?.(answer), [answer]);
}
