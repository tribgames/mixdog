// Which extensions and connectors this person has on, and switching one on the way Settings does.
import { useEffect, useMemo, useState } from 'react';

import { connectorAppPasswordOnly, connectorById } from '../../shared/core-src/runtime/shared/connector-catalog.mjs';
import { publishAutoEffort } from '../auto-effort-store';
import {
  appPasswordAccount,
  CONNECTORS_CHANGED_EVENT,
  connectCatalogConnector,
  finishConnectorLogin,
  invoke,
  needsOwnGoogleClient,
  openConnectorsTab,
  readMcpStatus,
  retireConnectorLogin,
  useConnectorLogin,
} from '../connector-connect';
import { connectorRowView } from '../connectors-model';
import type { RecordValue } from '../desktop-types';
import { t } from '../i18n';
import { showDesktopToast, showErrorToast, showLocalizedErrorToast } from '../notifications';
import { record } from '../record-utils';
import { useSection } from '../section-store';
import { BUILT_IN_FEATURES, type BuiltInFeatureId } from '../settings/built-in-feature-registry';
import { requestBuiltInFeature } from '../settings/built-in-feature-request';
import { getCachedDesktopStatus, writeDesktopStatus } from '../settings/desktop-status-cache';
import { capabilityBlockedRemotely, manageOnHostNote } from '../settings/remote-capability-guard';
import { useDesktopStatus } from '../settings/use-desktop-status';
import { subscribeSetupChanges } from '../setup-change-refresh';
import { Act } from './stats-parts';
import type { StatsApi } from './stats-routes';

export const extensionName = (id: string) => t(BUILT_IN_FEATURES.find((feature) => feature.id === id)?.title ?? id);
export const connectorName = (id: string) => connectorById(id)?.name ?? id;

const DESKTOP_SWITCHES = {
  browser: { on: 'browserControl', installed: 'browserInstalled' },
  computer: { on: 'computerControl', installed: 'computerInstalled' },
} as const;
const isDesktopSwitch = (id: string): id is keyof typeof DESKTOP_SWITCHES => Object.hasOwn(DESKTOP_SWITCHES, id);

/** As Extensions reads them: these two are off until switched on, the others on until switched off. */
const OFF_BY_DEFAULT = new Set(['localProvider', 'autoEffort']);
/** They ship with the app and have no install step. */
const ALWAYS_INSTALLED = new Set(['media', 'visualize']);

export function useStatsExtensions(api: StatsApi | undefined, openExtension: () => void) {
  const pushed = useSection<RecordValue>('toolModules');
  const settings = record(useDesktopStatus(api, 'settings'));
  const [read, setRead] = useState<{ modules: RecordValue; voice: RecordValue }>({ modules: {}, voice: {} });
  const [adding, setAdding] = useState('');
  useEffect(() => {
    let live = true;
    const take = (key: 'modules' | 'voice', capability: string) =>
      void invoke<RecordValue>(capability)
        .then((value) => {
          if (live) setRead((now) => ({ ...now, [key]: record(value) }));
        })
        .catch(() => undefined);
    take('voice', 'getVoiceStatus');
    if (!pushed) take('modules', 'getToolModuleSettings');
    return () => {
      live = false;
    };
  }, [pushed]);
  const modules = useMemo(() => ({ ...read.modules, ...record(pushed) }), [read.modules, pushed]);

  const stateOf = (id: string) => {
    if (isDesktopSwitch(id)) {
      const { on, installed } = DESKTOP_SWITCHES[id];
      return { on: settings[on] === true, installed: settings[installed] === true };
    }
    const entry = record(id === 'voice' ? read.voice : modules[id]);
    const installed = ALWAYS_INSTALLED.has(id) || entry.installed === true;
    const on = id === 'voice' || OFF_BY_DEFAULT.has(id) ? entry.enabled === true : entry.enabled !== false;
    return { on: on && installed, installed };
  };

  const switchOn = async (id: BuiltInFeatureId): Promise<boolean> => {
    if (isDesktopSwitch(id)) {
      const { on } = DESKTOP_SWITCHES[id];
      if (!api?.updateSetting) return false;
      const saved = await writeDesktopStatus(api, 'settings', () => api.updateSetting?.(on, true));
      window.dispatchEvent(new Event('mixdog:built-in-features-changed'));
      return record(getCachedDesktopStatus(api, 'settings') ?? saved)[on] === true;
    }
    if (id === 'voice') {
      const voice = record(await invoke('toggleVoice', [true]));
      setRead((now) => ({ ...now, voice }));
      window.dispatchEvent(new CustomEvent('mixdog:voice-runtime-changed', { detail: voice }));
      return voice.enabled === true;
    }
    const answer = record(
      id === 'memory'
        ? await invoke('setMemoryToolsEnabled', [true])
        : await invoke('setBuiltinToolEnabled', [id, true])
    );
    if (answer[id]) setRead((now) => ({ ...now, modules: { ...now.modules, ...answer } }));
    if (id === 'autoEffort') publishAutoEffort(answer);
    return record(answer[id]).enabled === true;
  };

  return {
    inUse: (id: string) => stateOf(id).on,
    adding,
    async add(id: string) {
      const feature = id as BuiltInFeatureId;
      // Its install, with what it needs and how far it is, has its place there.
      if (!stateOf(id).installed) {
        requestBuiltInFeature(feature);
        openExtension();
        return;
      }
      setAdding(id);
      try {
        if (!(await switchOn(feature))) throw new Error(t('The setting could not be saved.'));
      } catch (reason) {
        showErrorToast(t("Couldn't turn on {{name}}.", { name: extensionName(id) }), reason, { scope: `stats:${id}` });
      } finally {
        setAdding('');
      }
    },
  };
}

export interface ConnectorServers {
  servers: RecordValue[] | null;
  googleClient: boolean;
}

/** The connections of the host, read again whenever one changes. */
export function useConnectorServers(): ConnectorServers {
  const [status, setStatus] = useState<ConnectorServers>({ servers: null, googleClient: true });
  useEffect(() => {
    let live = true;
    const read = () =>
      void readMcpStatus()
        .then((next) => {
          if (live) setStatus(next);
        })
        .catch(() => undefined);
    read();
    window.addEventListener(CONNECTORS_CHANGED_EVENT, read);
    const unsubscribe = subscribeSetupChanges(read);
    return () => {
      live = false;
      window.removeEventListener(CONNECTORS_CHANGED_EVENT, read);
      unsubscribe();
    };
  }, []);
  return status;
}

export function ConnectorAct({
  id,
  status: { servers, googleClient },
  onLeave,
}: {
  id: string;
  status: ConnectorServers;
  /** What is left to do is done on the Connectors tab. */
  onLeave(): void;
}) {
  const entry = connectorById(id);
  const own = servers?.filter((row) => row.connector === id && row.source !== 'plugin') ?? [];
  const server = own.find((row) => row.connected === true) ?? own[0] ?? null;
  const name = server ? String(server.name) : '';
  const view = connectorRowView(server, useConnectorLogin(name, id));
  const listed = server?.connected === true;
  useEffect(() => {
    if (view.finished && name) finishConnectorLogin(name);
    else if (view.justConnected && listed) retireConnectorLogin(name);
  }, [view.finished, view.justConnected, listed, name]);
  if (!entry) return null;
  const add = () => {
    if (capabilityBlockedRemotely('beginMcpOAuthLogin')) {
      showDesktopToast(manageOnHostNote(), 'info');
      return;
    }
    const appPassword = connectorAppPasswordOnly(entry) && (!server || Boolean(appPasswordAccount(server)));
    // A key, an app password or the person's own Google client is given on the Connectors tab.
    if (entry.backend.kind !== 'oauth' || appPassword || needsOwnGoogleClient(entry, server, googleClient)) {
      onLeave();
      openConnectorsTab();
      return;
    }
    connectCatalogConnector(entry).catch((reason) =>
      showLocalizedErrorToast(reason, { fallback: t("Couldn't connect {{name}}.", { name: entry.name }) })
    );
  };
  return (
    <Act
      used={view.status === 'connected'}
      label={t('Add')}
      name={entry.name}
      busy={view.status === 'pending'}
      disabled={servers === null}
      onPress={add}
    />
  );
}
