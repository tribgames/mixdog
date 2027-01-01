// Settings in a window of their own, as the main window sees them: how they open, and what they ask of it.
import type { SeparateEvent } from '../../shared/separate-window';
import { OPEN_TASK_SESSION_EVENT } from '../agent-task-events';
import { OPEN_DOCTOR_EVENT } from '../command-surface-doctor-event';
import { sendTextToComposer } from '../composer-text-inbox';
import { CONNECTORS_CHANGED_EVENT, OPEN_CONNECTORS_EVENT } from '../connector-connect';
import {
  IMPORT_CATALOGS_CHANGED_EVENT,
  OPEN_IMPORTED_SESSION_EVENT,
  SHOW_IMPORTED_CHATS_EVENT,
} from '../import-conversation-events';
import { OPEN_AGENTS_VIEW_EVENT } from '../mixy-identity';
import { OPEN_AUTH_SETTINGS_EVENT } from '../open-auth-settings-event';
import { OPEN_PROVIDER_SETTINGS_EVENT } from '../open-provider-settings-event';
import { OPEN_CONNECTION_SETTINGS_EVENT } from '../remote-claim-events';
import {
  type ConnectionDialogRequest,
  type SshHostRequest,
  takeConnectionDialogRequest,
  takeSshHostRequest,
} from '../settings/connection-intent';
import type { SettingsSection } from '../settings/settings-items';
import { START_STARTER_TOUR_EVENT } from '../starter-guide-gate';
import { PROVIDER_ACCOUNTS_CHANGED } from '../usage-account-pools';
import { NEW_TASK_IN_WORKTREE_EVENT } from '../worktree-session-events';
import { canSeparate } from './surfaces';

/** A stop of the starter guide's tour that points into settings (starter-stops.ts), and its place in the tour. */
export type SettingsTour = { stop: string; turn: number; total: number };

/** What became of that stop: `closed` is the window's own end and names none. */
export type SettingsTourNews = {
  stop?: string;
  what: 'seen' | 'next' | 'back' | 'skip' | 'absent' | 'closed';
};

/** What settings start from in their window. */
export type SettingsHandover = {
  section?: SettingsSection | null;
  tour?: SettingsTour;
  /** The dialog of the Connection page that was asked for (settings/connection-intent.ts). */
  dialog?: ConnectionDialogRequest;
  sshHost?: SshHostRequest;
};

/** The window events of settings that the main window hears: true where what they ask for shows there, and settings end. */
export const SETTINGS_EVENTS: Readonly<Record<string, boolean>> = {
  'mixdog:voice-runtime-changed': false,
  'mixdog:built-in-features-changed': false,
  'mixdog:git-changed': false,
  [PROVIDER_ACCOUNTS_CHANGED]: false,
  [CONNECTORS_CHANGED_EVENT]: false,
  [IMPORT_CATALOGS_CHANGED_EVENT]: false,
  [OPEN_AUTH_SETTINGS_EVENT]: false,
  [OPEN_CONNECTION_SETTINGS_EVENT]: false,
  [OPEN_PROVIDER_SETTINGS_EVENT]: false,
  [OPEN_AGENTS_VIEW_EVENT]: true,
  [OPEN_CONNECTORS_EVENT]: true,
  [OPEN_DOCTOR_EVENT]: true,
  [OPEN_IMPORTED_SESSION_EVENT]: true,
  [OPEN_TASK_SESSION_EVENT]: true,
  [NEW_TASK_IN_WORKTREE_EVENT]: true,
  [SHOW_IMPORTED_CHATS_EVENT]: true,
  'mixdog:open-onboarding': true,
  [START_STARTER_TOUR_EVENT]: true,
};

export const COMPOSE_EVENT = 'mixdog:compose-text';
/** `detail`: SettingsTourNews. */
export const SETTINGS_TOUR_EVENT = 'mixdog:settings-tour';

export const settingsHaveWindow = (): boolean => canSeparate('settings');

/** Tells this window what became of the tour's stop in settings. */
export function reportSettingsTour(what: SettingsTourNews['what']): void {
  const detail: SettingsTourNews = { what };
  window.dispatchEvent(new CustomEvent(SETTINGS_TOUR_EVENT, { detail }));
}

export function openSettingsWindow(page: Pick<SettingsHandover, 'section' | 'tour'>): void {
  const handover: SettingsHandover = {
    ...page,
    dialog: takeConnectionDialogRequest() ?? undefined,
    sshHost: takeSshHostRequest() ?? undefined,
  };
  void window.mixdogDesktop.separate?.open({ kind: 'settings' }, handover).catch((error: unknown) => {
    console.error('The window of the settings did not open:', error);
    reportSettingsTour('closed');
  });
}

export function closeSettingsWindow(): void {
  window.mixdogDesktop?.separate?.close('settings');
}

/** A press on what opens settings: their window is made while the press becomes a click. */
export function prepareSettingsWindow(): void {
  if (settingsHaveWindow()) window.mixdogDesktop.separate?.prepare({ kind: 'settings' });
}

function receive(event: SeparateEvent): void {
  if (event.part.kind !== 'settings') return;
  if (event.type === 'closed') {
    reportSettingsTour('closed');
    return;
  }
  if (event.type !== 'message') return;
  const { name, detail, raise } = event.message;
  if (name === COMPOSE_EVENT) sendTextToComposer(String(detail ?? ''));
  else if (name === SETTINGS_TOUR_EVENT || Object.hasOwn(SETTINGS_EVENTS, name))
    window.dispatchEvent(new CustomEvent(name, { detail }));
  // The tour closes settings itself, or starts in them.
  if (raise && name !== START_STARTER_TOUR_EVENT) closeSettingsWindow();
}

/** The main window's side: what settings say in their window happens in this one too. */
export function followSettingsWindow(): () => void {
  if (!settingsHaveWindow()) return () => undefined;
  return window.mixdogDesktop.separate?.on(receive) ?? (() => undefined);
}
