import QRCode from 'qrcode';

import type { DesktopRemoteAccessInfo, DesktopRemoteClientInfo } from '../shared/contract';

interface RemoteAccessDescriptor {
  relay: {
    clientUrl: string;
    token: string;
    clients?: DesktopRemoteClientInfo[];
  };
  /** False while access is switched off; the relay fields are then empty. */
  enabled?: boolean;
}

const qrSvg = (value: string): Promise<string> =>
  QRCode.toString(value, { type: 'svg', margin: 1, width: 220, color: { dark: '#141414', light: '#f2f2f2' } });

async function buildRemoteAccessInfo(descriptor: RemoteAccessDescriptor): Promise<DesktopRemoteAccessInfo> {
  const { relay } = descriptor;
  // The QR carries a route to this desktop, no credential: access is granted by approving the request the installed app makes.
  const relayBrowserUrl = relay.clientUrl;
  if (descriptor.enabled === false) {
    return {
      relayBrowserUrl: '',
      relayBrowserQrSvg: '',
      relayAppQrSvg: '',
      relayConnectUrl: '',
      clients: relay.clients ?? [],
      enabled: false,
    };
  }
  const { origin } = new URL(relayBrowserUrl);
  return {
    enabled: true,
    relayBrowserUrl,
    relayBrowserQrSvg: await qrSvg(relayBrowserUrl),
    relayAppQrSvg: await qrSvg(`${origin}/app`),
    relayConnectUrl: `${origin}/connect`,
    clients: relay.clients ?? [],
  };
}

/** The pairing card for a daemon descriptor, or null when there is none. The
 *  relay leg is up by the time a descriptor exists, so a failure here is the QR
 *  renderer itself: it is logged, or the Settings card would blame the network. */
export async function remoteAccessInfoFromDescriptor(descriptor: unknown): Promise<DesktopRemoteAccessInfo | null> {
  if (!descriptor || typeof descriptor !== 'object') return null;
  try {
    return await buildRemoteAccessInfo(descriptor as RemoteAccessDescriptor);
  } catch (error) {
    console.error('[mixdog-remote-access] pairing QR build failed:', error);
    return null;
  }
}
