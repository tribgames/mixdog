// The Dreamina connector as the host reports it (media/getDreaminaConnector): its CLI, the CLI's
// sign-in and account, whether Mixdog is connected to it, and the most credits one Studio generation
// may spend. A connection that changes announces itself, so Studio lists or drops the Dreamina models.
import { useCallback, useEffect, useRef, useState } from 'react';
import { announceConnectorsChanged, CONNECTORS_CHANGED_EVENT, invoke } from './connector-connect';
import { errorMessage } from './editor-pane-session-errors';

export interface DreaminaConnector {
  installed: boolean;
  version: string | null;
  signedIn: boolean;
  account: { name: string | null; credits: number | string | null } | null;
  /** Why the credit balance could not be read while signed in. */
  accountError?: string | null;
  connected: boolean;
  /** True when Mixdog remembers a connection whose CLI is missing, signed out, or failing auth. */
  needsReconnect?: boolean;
  creditLimit: number;
  /** A device sign-in the user is completing on the Dreamina page. */
  signIn: { url: string; code: string; expiresAt: string } | null;
  /** A newer CLI the installed one announced; `installable` when the host can run its installer. */
  update?: { version: string | null; summary: string | null; installable: boolean } | null;
  error: string | null;
}

export interface DreaminaConnectorInput {
  connected?: boolean;
  creditLimit?: number;
  /** Install the announced CLI update. */
  update?: boolean;
  /** Clear the CLI's sign-in, which ends the connection; with `connected`, sign another account in. */
  signOut?: boolean;
}

export interface DreaminaConnectorState {
  status: DreaminaConnector | null;
  busy: boolean;
  error: string;
  refresh(): Promise<void>;
  update(input: DreaminaConnectorInput): Promise<void>;
}

// The host follows the sign-in itself; the panel only asks whether it has ended.
const SIGN_IN_POLL_MS = 2_000;

// Shared across mounted hook instances so a saved limit or status update in Settings reaches an open Studio at once.
const statusListeners = new Set<(next: DreaminaConnector) => boolean>();
// Counts the saved statuses and external invalidations: a read started before one answers with stale state.
let statusSaves = 0;
// Single-flight read so concurrent mounts and 2s sign-in polls do not pile up duplicate CLI calls.
let inFlightRefresh: { saves: number; promise: Promise<DreaminaConnector> } | null = null;
let announcingOwnChange = false;
let lastExternalEvent: Event | null = null;

function announceDreaminaChanged(): void {
  announcingOwnChange = true;
  try {
    announceConnectorsChanged();
  } finally {
    announcingOwnChange = false;
  }
}

function publishStatus(next: DreaminaConnector): void {
  let changed = false;
  for (const listener of statusListeners) {
    if (listener(next)) changed = true;
  }
  if (changed) announceDreaminaChanged();
}

export function useDreaminaConnector(active: boolean): DreaminaConnectorState {
  const [status, setStatus] = useState<DreaminaConnector | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const known = useRef<boolean | null>(null);
  const fetchStatus = useCallback(async (forceFresh: boolean) => {
    if (forceFresh) statusSaves += 1;
    const saves = statusSaves;
    let request = !forceFresh && inFlightRefresh && inFlightRefresh.saves === saves ? inFlightRefresh.promise : null;
    if (!request) {
      const started = invoke<DreaminaConnector>('getDreaminaConnector');
      inFlightRefresh = { saves, promise: started };
      const clear = () => {
        if (inFlightRefresh?.promise === started) inFlightRefresh = null;
      };
      void started.then(clear, clear);
      request = started;
    }
    try {
      const next = await request;
      if (saves !== statusSaves) return;
      publishStatus(next);
    } catch (reason) {
      if (saves === statusSaves) setError(errorMessage(reason));
    }
  }, []);
  const refresh = useCallback(() => fetchStatus(false), [fetchStatus]);
  useEffect(() => {
    const onStatus = (next: DreaminaConnector) => {
      const changed = known.current !== null && known.current !== next.connected;
      known.current = next.connected;
      setStatus(next);
      setError('');
      return changed;
    };
    statusListeners.add(onStatus);
    return () => {
      statusListeners.delete(onStatus);
    };
  }, []);
  useEffect(() => {
    if (active) void refresh();
  }, [active, refresh]);
  // A connection made or dropped in another view (the Connectors tab) is read here too.
  useEffect(() => {
    if (!active) return undefined;
    const reread = (event: Event) => {
      if (announcingOwnChange) return;
      const fresh = event !== lastExternalEvent;
      lastExternalEvent = event;
      void fetchStatus(fresh);
    };
    window.addEventListener(CONNECTORS_CHANGED_EVENT, reread);
    return () => window.removeEventListener(CONNECTORS_CHANGED_EVENT, reread);
  }, [active, fetchStatus]);
  const signingIn = Boolean(status?.signIn);
  useEffect(() => {
    if (!active || !signingIn) return undefined;
    const timer = window.setInterval(() => void refresh(), SIGN_IN_POLL_MS);
    return () => window.clearInterval(timer);
  }, [active, signingIn, refresh]);
  const update = useCallback(async (input: DreaminaConnectorInput) => {
    setBusy(true);
    try {
      const next = await invoke<DreaminaConnector>('setDreaminaConnector', [input]);
      statusSaves += 1;
      publishStatus(next);
      setError('');
    } catch (reason) {
      setError(errorMessage(reason));
    } finally {
      setBusy(false);
    }
  }, []);
  return { status, busy, error, refresh, update };
}
