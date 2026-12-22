/**
 * Browser tab facts for the core (`hostState.browserTabs`): the core cannot
 * see Electron pages, so URL, title and loading changes of the main-workspace
 * tabs are sent as `host/state/set{key:'browserTabs', value:{tabs}}`.
 * `publish` is the browser host's `publishRemoteTabs`; while the host role is
 * held the tab watch runs, and the full list is sent again on every claim.
 * `sites` beside them names the sites whose pictures changed since a paired
 * device asked for them.
 */
import type { HostStateSetParams } from '../../../../../packages/protocol/src/index.ts';
import type { DesktopRemoteBrowserTab } from '../../shared/contract-browser';
import { onRemoteSiteChange, remoteSiteChanges } from '../browser/remote-page-pictures';
import type { HostConnection } from './connection';

export const HOST_STATE_SET = 'host/state/set';

/** Every `host/state/set` goes out typed by the generated protocol: `{key, value}`. */
export function sendHostState(connection: HostConnection, params: HostStateSetParams): Promise<void> {
  return connection.request(HOST_STATE_SET, params).then(() => undefined);
}

export interface BrowserTabsControl {
  /** The browser host's `remoteTabsWatch`: starting answers with the current list. */
  remoteTabsWatch(on: boolean): DesktopRemoteBrowserTab[];
}

export function createBrowserTabsReporter(connection: HostConnection, control: () => BrowserTabsControl | null) {
  let shown: DesktopRemoteBrowserTab[] = [];
  const send = (tabs: DesktopRemoteBrowserTab[]): Promise<void> => {
    shown = tabs;
    const sites = remoteSiteChanges();
    return sendHostState(connection, {
      key: 'browserTabs',
      // The copies are what makes each entry plain JSON for the generated `JsonValue`.
      value: {
        tabs: tabs.map((tab) => ({ ...tab })),
        ...(sites.length ? { sites: sites.map((site) => [...site]) } : {}),
      },
    });
  };
  let watching = false;
  let stopSites = () => {};
  return {
    /** The browser host's `publishRemoteTabs`. */
    publish: send,
    start(): void {
      watching = true;
      const loaded = control();
      void send(loaded ? loaded.remoteTabsWatch(true) : []).catch(() => undefined);
      stopSites();
      stopSites = onRemoteSiteChange(() => void send(shown).catch(() => undefined));
    },
    /** Called once a lazily created browser host attaches while the host role is already claimed. */
    sync(loaded: BrowserTabsControl): void {
      if (!watching) return;
      void send(loaded.remoteTabsWatch(true)).catch(() => undefined);
    },
    stop(): void {
      watching = false;
      stopSites();
      control()?.remoteTabsWatch(false);
    },
  };
}
