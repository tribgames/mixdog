import type { ProtocolClient, SessionFold } from '../../../../packages/protocol-client/src/index.ts';
import type { BrowserSiteChange } from '../shared/remote-browser';
import { rpc } from './remote-protocol-files';
import type { PhoneProtocolAdapter } from './remote-shim-protocol';

type Client = ProtocolClient<SessionFold>;

/** The site changes the PC keeps beside its tab list (`hostState.browserTabs`). */
function siteChanges(client: Client): BrowserSiteChange[] {
  const value = client.store.section('hostState' as never, 'browserTabs')?.value as { sites?: unknown } | undefined;
  return Array.isArray(value?.sites)
    ? value.sites.filter(
        (site): site is BrowserSiteChange =>
          Array.isArray(site) && typeof site[0] === 'string' && typeof site[1] === 'number'
      )
    : [];
}

export const adapter: PhoneProtocolAdapter = {
  group: 'page-identity',
  calls: {
    browserPageIdentity: ([url], host) => rpc(host, 'browser/command', { action: 'pageIdentity', input: { url } }),
  },
  install(host) {
    const { ctx } = host;
    let unwire: (() => void) | undefined;
    // Kept across clients: a change made while the connection was away is still told once.
    let seen = 0;
    const read = (client: Client): void => {
      for (const [origin, at] of siteChanges(client)) {
        if (at <= seen) continue;
        seen = at;
        ctx.fanOut(ctx.browserPageIdentityListeners, origin);
      }
    };
    const off = host.onClient?.((client) => {
      unwire?.();
      read(client);
      unwire = client.store.subscribe((change) => {
        if (
          change.type === 'appSnapshot' ||
          (change.type === 'section' && change.section === 'hostState' && change.key === 'browserTabs')
        )
          read(client);
      });
    });
    return () => {
      off?.();
      unwire?.();
    };
  },
};
