import { useEffect, useRef } from 'react';
import type { DesktopCapabilityRequest } from '../shared/contract';
import type { DraftPanePrefs } from './draft-pane-prefs-store';
import type { NavigationSelection, WorkspaceSelection } from './navigation';
import { type PaneLeaf, paneActiveSelection } from './pane-layout';
import { currentRemoteConnectionState, subscribeRemoteConnectionState } from './remote-connection-state';

const isAcpProvider = (provider: string | null | undefined): boolean =>
  String(provider || '')
    .trim()
    .toLowerCase()
    .startsWith('acp-');

const draftKeyOf = (selection: WorkspaceSelection | null | undefined): string =>
  selection?.kind === 'new' ? selection.draftId || 'default' : '';

/** Sorted unique ACP provider ids demanded by currently visible New Task drafts. */
export function activeDraftAcpProviders({
  leaves,
  selection,
  resolvedDraftPrefsFor,
}: {
  leaves?: readonly PaneLeaf[];
  selection: NavigationSelection;
  resolvedDraftPrefsFor(draftKey: string): Pick<DraftPanePrefs, 'modelSelection'>;
}): string[] {
  const visible: Array<WorkspaceSelection | null> =
    leaves && leaves.length > 0 ? leaves.map((leaf) => paneActiveSelection(leaf)) : [selection];
  const providers = new Set<string>();
  for (const active of visible) {
    const draftKey = draftKeyOf(active);
    if (!draftKey) continue;
    const provider = String(resolvedDraftPrefsFor(draftKey).modelSelection?.provider || '').trim();
    if (isAcpProvider(provider)) providers.add(provider);
  }
  return [...providers].sort();
}

export interface DraftStandbyApi {
  invokeCapability?(request: DesktopCapabilityRequest): Promise<unknown>;
}

const sendDraftProviders = (api: DraftStandbyApi | undefined, providers: readonly string[]): void => {
  void api?.invokeCapability?.({ capability: 'noteDraftProviders', args: [[...providers]] })?.catch(() => undefined);
};

const defaultSubscribeRemoteReconnect = (onReconnect: () => void): (() => void) => {
  let prevState = currentRemoteConnectionState();
  return subscribeRemoteConnectionState(() => {
    const nextState = currentRemoteConnectionState();
    const reconnected = nextState === 'connected' && prevState !== 'connected';
    prevState = nextState;
    if (reconnected) onReconnect();
  });
};

/** Keeps the core informed of ACP providers selected in active New Task drafts so PerSessionServer
 *  standby servers prewarm while a draft is open and shut down immediately when unused. */
export function useDraftStandbySync({
  leaves,
  selection,
  resolvedDraftPrefsFor,
  connected = true,
  api,
  subscribeReconnect,
}: {
  leaves?: readonly PaneLeaf[];
  selection: NavigationSelection;
  resolvedDraftPrefsFor(draftKey: string): Pick<DraftPanePrefs, 'modelSelection'>;
  connected?: boolean;
  api?: DraftStandbyApi;
  subscribeReconnect?: (onReconnect: () => void) => () => void;
}): void {
  const providers = activeDraftAcpProviders({ leaves, selection, resolvedDraftPrefsFor });
  const key = providers.join('\0');
  const lastSentKeyRef = useRef('');
  const latestKeyRef = useRef(key);
  latestKeyRef.current = key;
  const prevConnectedRef = useRef(connected);
  const apiRef = useRef<DraftStandbyApi | undefined>(api);
  apiRef.current = api ?? (typeof window !== 'undefined' ? window.mixdogDesktop : undefined);

  useEffect(() => {
    const reconnected = connected && !prevConnectedRef.current;
    prevConnectedRef.current = connected;
    if (key !== lastSentKeyRef.current) {
      lastSentKeyRef.current = key;
      sendDraftProviders(apiRef.current, key ? key.split('\0') : []);
      return;
    }
    if (reconnected && key) {
      sendDraftProviders(apiRef.current, key.split('\0'));
    }
  }, [connected, key]);

  useEffect(() => {
    const subscribe = subscribeReconnect ?? defaultSubscribeRemoteReconnect;
    return subscribe(() => {
      if (latestKeyRef.current) {
        sendDraftProviders(apiRef.current, latestKeyRef.current.split('\0'));
      }
    });
  }, [subscribeReconnect]);

  useEffect(
    () => () => {
      if (!lastSentKeyRef.current) return;
      lastSentKeyRef.current = '';
      sendDraftProviders(apiRef.current, []);
    },
    []
  );
}
