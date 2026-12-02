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
const statusListeners = new Set<(next: DreaminaConnector) => void>();
// Counts the saved statuses: a read that started before one answers with what that save replaced.
let statusSaves = 0;

export function useDreaminaConnector(active: boolean): DreaminaConnectorState {
  const [status, setStatus] = useState<DreaminaConnector | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const known = useRef<boolean | null>(null);
  const refresh = useCallback(async () => {
    const saves = statusSaves;
    try {
      const next = await invoke<DreaminaConnector>('getDreaminaConnector');
      if (saves !== statusSaves) return;
      setStatus(next);
      setError('');
    } catch (reason) {
      if (saves === statusSaves) setError(errorMessage(reason));
    }
  }, []);
  useEffect(() => {
    const onStatus = (next: DreaminaConnector) => {
      known.current = next.connected;
      setStatus(next);
      setError('');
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
    const reread = () => void refresh();
    window.addEventListener(CONNECTORS_CHANGED_EVENT, reread);
    return () => window.removeEventListener(CONNECTORS_CHANGED_EVENT, reread);
  }, [active, refresh]);
  const signingIn = Boolean(status?.signIn);
  useEffect(() => {
    if (!active || !signingIn) return undefined;
    const timer = window.setInterval(() => void refresh(), SIGN_IN_POLL_MS);
    return () => window.clearInterval(timer);
  }, [active, signingIn, refresh]);
  useEffect(() => {
    if (!status) return;
    if (known.current !== null && known.current !== status.connected) announceConnectorsChanged();
    known.current = status.connected;
  }, [status]);
  const update = useCallback(async (input: DreaminaConnectorInput) => {
    setBusy(true);
    try {
      const previous = known.current;
      const next = await invoke<DreaminaConnector>('setDreaminaConnector', [input]);
      statusSaves += 1;
      for (const listener of statusListeners) listener(next);
      if (previous !== null && previous !== next.connected) announceConnectorsChanged();
      setError('');
    } catch (reason) {
      setError(errorMessage(reason));
    } finally {
      setBusy(false);
    }
  }, []);
  return { status, busy, error, refresh, update };
}
