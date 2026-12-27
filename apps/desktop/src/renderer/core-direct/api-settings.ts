import { storedActivityRailState, writeActivityRailLayout } from '../../shared/activity-rail-layout';
import type { DesktopApi } from '../../shared/contract';
import { NOTIFICATION_PC_DEVICE_ID, type NotificationPreferencesState } from '../../shared/contract-notifications';
import type { DesktopRemoteConnectionState } from '../../shared/contract-workspace';
import { diskNoticeDismissal } from '../../shared/desktop-notice';
import { notificationPreferencesStateOf, notificationWriteMode } from '../../shared/notification-state';
import { PROVIDER_MODELS_EVENT } from '../../shared/provider-models';
import { SETTINGS_CHANGED_EVENT } from '../../shared/settings-changed';
import type { DirectKey } from '../../shared/desktop-api-split';
import { createOperationLane, watchAnnouncements } from '../../shared/core-lanes/desktop-operation-route';
import {
  requiredBotHandoffLimit,
  requiredBrowserPermissionPolicy,
  requiredDesktopSettingKey,
  requiredNotificationVolume,
  requiredSessionRetentionSetting,
} from '../../shared/settings-input';
import { SETUP_HOST_REQUEST_METHOD, setupOpenRequestOf, type SetupOpenRequest } from '../../shared/setup-open-request';
import { shownOncePath } from '../../shared/shown-once';
import { windowOfReply } from './client.ts';
import type { DirectContext } from './context.ts';
import { withDirectErrors } from './errors.ts';
import { hostPlatform } from './host-platform.ts';
import { record } from '../record-utils.ts';
import { createSettingsEvents } from './settings-events.ts';

type SettingsApi = Pick<DesktopApi, DirectKey<'settings'>>;

export function createSettingsApi(ctx: DirectContext): SettingsApi {
  const { connection } = ctx;
  const lane = createOperationLane({
    protocol: connection,
    // The lane folds folder keys on Windows only; none of this group watches folders, so the renderer's platform serves a remote connection too.
    platform: hostPlatform(),
    host: { hostName: () => '' },
  });
  const op = <T>(name: string, args: unknown[] = []): Promise<T> =>
    withDirectErrors(lane.invoke(name, args) as Promise<T>);

  const announced = (name: string, listener: (value: never) => void): (() => void) =>
    watchAnnouncements(connection, (eventName, value) => {
      if (eventName === name) listener(value as never);
    });

  // ── Settings > Notifications (main/ipc-notifications.ts) ──
  const notificationState = async (): Promise<{ remote: unknown; notifications: unknown; supported: boolean }> => {
    const remote = await ctx.call('remoteAccess/state', {});
    const state = record(await ctx.call('notify/state', {}));
    return { remote, notifications: state.notifications ?? undefined, supported: state.supported === true };
  };
  const preferencesState = async (): Promise<NotificationPreferencesState> => {
    const { remote, notifications, supported } = await notificationState();
    return notificationPreferencesStateOf({
      remote,
      notifications,
      currentDeviceId: NOTIFICATION_PC_DEVICE_ID,
      pcCanNotify: supported,
      // The PC's name is the remote settings' name; the core's own default (the OS hostname) stands in when none was set.
      hostName: () => String(record(record(remote).settings).defaultName ?? ''),
    });
  };

  const events = createSettingsEvents(ctx);

  // The core tells a window's socket the open status reads as soon as it joins the app feed, which can be before the page
  // subscribes: the reads told while nobody listened go to the first subscriber.
  const hostRequestListeners = new Set<(requestId: string) => void>();
  const unheardHostRequests: string[] = [];
  const openRequestListeners = new Set<(request: SetupOpenRequest) => void>();
  connection.onEvent((event) => {
    if (event.type !== 'notification') return;
    const { method, params } = (event as { notification: { method: string; params?: { id?: unknown } } }).notification;
    if (method !== SETUP_HOST_REQUEST_METHOD || typeof params?.id !== 'string' || !params.id) return;
    const open = setupOpenRequestOf(params, connection.notify);
    if (open) {
      if (openRequestListeners.size === 0) open.decline();
      for (const listener of [...openRequestListeners]) listener(open);
      return;
    }
    if (hostRequestListeners.size === 0) unheardHostRequests.push(params.id);
    for (const listener of [...hostRequestListeners]) listener(params.id);
  });

  // The pairing card's QR renderer loads with the first pairing read, not with the window.
  const access = async (name: string, args: unknown[] = []) => {
    const descriptor = await op(name, args);
    const { remoteAccessInfoFromDescriptor } = await import('../../main/remote-access-info.ts');
    return remoteAccessInfoFromDescriptor(descriptor);
  };

  return {
    readSettings: () => op('readSettings'),
    // The arguments are checked before anything is written (the route itself does not restrict the desktop key list).
    updateSetting: async (key, enabled) => {
      if (typeof enabled !== 'boolean') throw new TypeError('enabled must be a boolean.');
      return op('updateSetting', [requiredDesktopSettingKey(key), enabled]);
    },
    subscribeSettingsChanged: (listener) => announced(SETTINGS_CHANGED_EVENT, listener),
    readActivityRailPins: () => op('readActivityRailPins'),
    updateActivityRailPins: (pins, initializeIfMissing) => op('updateActivityRailPins', [pins, initializeIfMissing]),
    subscribeActivityRailPins: events.activityRailPins,
    updateActivityRailLayout: (layout, revision) => {
      // Read from the host: the held section may not have the newer rail yet.
      const current = async () =>
        storedActivityRailState(record(record(await ctx.call('config/read', { keys: ['desktop'] })).config).desktop);
      return withDirectErrors(writeActivityRailLayout(ctx.call, current, layout, revision));
    },
    activityRailMovesAll: async () => {
      await connection.whenAppSnapshot();
      return connection.protocolClient()?.server?.capabilities?.remote?.activityRailLayout === true;
    },
    // The preload sent this and left the answer: a failed announcement is not the caller's.
    notifyProviderModelsChanged: (origin) => {
      void op('notifyProviderModelsChanged', [origin]).catch(() => undefined);
    },
    subscribeProviderModelsChanged: (listener) => announced(PROVIDER_MODELS_EVENT, listener),
    setNotificationVolume: async (volume) => op('updateNotificationVolume', [requiredNotificationVolume(volume)]),
    setBotHandoffLimit: async (limit) => op('updateBotHandoffLimit', [requiredBotHandoffLimit(limit)]),
    setSessionRetention: async (key, days) => {
      const setting = requiredSessionRetentionSetting(key, days);
      return op('updateSessionRetention', [setting.key, setting.days]);
    },
    setBrowserPermissions: async (policy) => op('updateBrowserPermissions', [requiredBrowserPermissionPolicy(policy)]),
    setNotificationPreferences: (deviceId, patch) =>
      withDirectErrors(
        (async () => {
          const { remote, notifications } = await notificationState();
          const mode = notificationWriteMode(deviceId, remote, notifications);
          // Announced by the write itself, once, changed or not.
          await ctx.call('config/value/write', {
            path: `notifications.devices.${deviceId}`,
            value: patch,
            mode,
          });
          return preferencesState();
        })()
      ),
    getNotificationPreferences: () => withDirectErrors(preferencesState()),
    // This PC's window through the host, a paired device through the relay: the core decides.
    sendTestNotification: (deviceId) =>
      withDirectErrors(ctx.call('notify/test', { target: deviceId }) as Promise<{ ok: boolean; message?: string }>),
    // Settings > Appearance: the font families installed on this computer. A server window asks this PC's core (main's
    // handler used pcCore), never the server's.
    listSystemFonts: () =>
      withDirectErrors(
        (async () => {
          const pc = ctx.pcClient();
          const onServer = pc ? windowOfReply(pc.server)?.role?.startsWith('server:') === true : false;
          const reply = onServer
            ? await (pc as unknown as { call(method: string, params: unknown): Promise<unknown> }).call(
                'desktop/fonts/list',
                {}
              )
            : await ctx.call('desktop/fonts/list', {});
          return (reply as { families: string[] }).families;
        })()
      ),
    listConversationNotifications: () => op('listConversationNotifications'),
    setConversationNotification: (target, setting) => op('setConversationNotification', [target, setting]),
    subscribeTurnReviewChanged: events.turnReview,
    subscribeOrchestrationModeChanged: events.orchestrationMode,
    readMarkdownDefaultView: () => op('readMarkdownDefaultView'),
    // The lane's route takes the user-data directory first (the main process's own path); the core needs none.
    writeMarkdownDefaultView: (view) => op('writeMarkdownDefaultView', ['', view]),
    readReplyStyle: () => op('readReplyStyle'),
    writeReplyStyle: (style) => op('writeReplyStyle', [style]),
    readClaudeThinking: () => op('readClaudeThinking'),
    writeClaudeThinking: (shown) => op('writeClaudeThinking', [shown]),
    dismissDiskNotice: (volume) =>
      withDirectErrors(ctx.call('config/value/write', diskNoticeDismissal(volume)).then(() => undefined)),
    noteShownOnce: async (what, value) => {
      await withDirectErrors(ctx.call('config/value/write', { path: shownOncePath(what), value }));
    },
    rotateRemoteAccess: () => access('remoteAccessRotate'),
    revokeRemoteAccessClient: (clientId) => access('remoteAccessRevokeClient', [clientId]),
    setRemoteAccessEnabled: (enabled) => op('remoteAccessSetEnabled', [enabled]),
    setRemotePcName: (name) => op('remoteAccessSetName', [typeof name === 'string' ? name : '']),
    setRemoteClientAlias: async (clientId, alias) => {
      await op('remoteAccessSetClientAlias', [clientId, alias]);
    },
    resolveRemoteClientClaim: async (claimId, approved) =>
      (await op('remoteAccessResolveClaim', [claimId, approved])) === true,
    getRemotePairCode: (action) => op('remoteAccessPairCode', [action]),
    getRemoteAccessInfo: (options) => access('remoteAccessInfo', [options?.activate !== false]),
    subscribeSetupHostRequests: (listener) => {
      hostRequestListeners.add(listener);
      for (const requestId of unheardHostRequests.splice(0)) listener(requestId);
      return () => void hostRequestListeners.delete(listener);
    },
    subscribeSetupOpenRequests: (listener) => {
      openRequestListeners.add(listener);
      return () => void openRequestListeners.delete(listener);
    },
    getRemoteConnectionState: () =>
      withDirectErrors(ctx.call('remoteAccess/state', {}) as Promise<DesktopRemoteConnectionState>),
    subscribeRemoteClientClaim: events.remoteClaims,
    getRemoteAccessSettings: () => op('remoteAccessSettings'),
    subscribeRemoteAccessSettings: events.remoteSettings,
    listRemoteClientClaims: () => op('remoteAccessListClaims'),
  };
}
