// Credentials, browser registration and the approval handoff.
import { relayDeviceKeyId, type RelayE2EEDeviceKey, type RelayE2EEPairingMaterial } from '../shared/remote-e2ee';
import { earlyUiT } from './early-ui-i18n';
import { isInstalledMobileWebAppSurface, markDirectBrowserSurface } from './mobile-surface';
import {
  REMOTE_PAIRING_STORAGE_KEYS,
  clearStoredRemotePairing,
  durableRevokedKey,
  isRemoteClientCredential,
} from './remote-pairing-recovery';
import { browserProfile, newBrowserId } from './remote-browser-identity';
import {
  DurablePairingHeldError,
  claimDurableDeviceKey,
  clearDurablePairing,
  durableDeviceKeysOffered,
  ensureDurableDeviceKey,
  loadDurablePairing,
  saveDurablePairing,
  type DurableDeviceKey,
  type DurablePairing,
} from './remote-pairing-durable';
import { createRemotePairingScreen } from './remote-pairing-screen';
import { clearControllerKey, ensureControllerKey } from './remote-screen-controller-key';
import { REMOTE_CONTROLLER_KEY_METHOD } from '../shared/remote-controller-key';
import { clearRemoteConnectionState, setRemoteConnectionPhase } from './remote-connection-state';
import {
  DEVICE_STORAGE_KEY,
  REMOTE_CREDENTIAL_READY_EVENT,
  REMOTE_PAIRING_INVALID_EVENT,
  REMOTE_SECURE_CHANNEL_READY_EVENT,
} from './remote-shim-state';
import type { RemoteShimContext } from './remote-shim-state';

/** How long one dial of a fresh approval may take to become secure before it
 *  is dropped and redialed. */
export const APPROVED_CONNECTION_ATTEMPT_MS = 35_000;

export const installRemotePairing = (ctx: RemoteShimContext): void => {
  // Another tab shares localStorage and may have re-registered this browser,
  // rotating the per-browser credential; always dial with the freshest one.
  const currentToken = (): string => {
    try {
      const stored = localStorage.getItem(ctx.pairingKeys.token) || '';
      if (stored && isRemoteClientCredential(stored)) ctx.token = stored;
    } catch {
      /* keep the in-memory token */
    }
    return ctx.token;
  };

  // React mounts behind the pairing layer and immediately asks for snapshots.
  // Those calls must wait for the approval handoff instead of registering with
  // an empty token and turning a healthy in-progress claim into a 401 reset.
  const waitForCredential = (): Promise<void> => {
    if (currentToken() && ctx.e2eePairing) return Promise.resolve();
    setRemoteConnectionPhase('approval');
    return new Promise((resolve) => {
      const ready = () => {
        if (!currentToken() || !ctx.e2eePairing) return;
        window.removeEventListener(REMOTE_CREDENTIAL_READY_EVENT, ready);
        resolve();
      };
      window.addEventListener(REMOTE_CREDENTIAL_READY_EVENT, ready);
    });
  };

  const wsUrl = (): string => {
    const auth = encodeURIComponent(currentToken());
    if (ctx.serverBase) {
      const base = new URL(ctx.serverBase);
      const scheme = base.protocol === 'https:' ? 'wss' : 'ws';
      return `${scheme}://${base.host}/ws?token=${auth}&hold=1`;
    }
    const scheme = location.protocol === 'https:' ? 'wss' : 'ws';
    return `${scheme}://${location.host}/ws?token=${auth}&hold=1`;
  };

  const storeBrowserId = (): void => {
    try {
      localStorage.setItem(ctx.pairingKeys.browserId, ctx.browserId);
    } catch {
      /* session only */
    }
  };

  const ensureClientRegistration = (): Promise<void> => {
    if (ctx.clientRegistered) return Promise.resolve();
    // Single flight: the app fires several RPCs at startup and every one dials
    // connect(). Parallel registrations would each rotate this browser's
    // credential server-side, invalidating each other mid-pairing.
    ctx.registrationInFlight ??= (async () => {
      setRemoteConnectionPhase('registration');
      const endpoint = ctx.serverBase
        ? new URL('/client/register', ctx.serverBase).toString()
        : new URL('/client/register', location.origin).toString();
      const auth = currentToken();
      const response = await fetch(endpoint, {
        method: 'POST',
        credentials: 'include',
        headers: {
          'Content-Type': 'application/json',
          // localStorage outlives cookies in installed PWAs; the bearer keeps
          // registration working when the pairing cookie is gone.
          ...(auth ? { Authorization: `Bearer ${auth}` } : {}),
        },
        body: JSON.stringify({ clientId: ctx.browserId, ...(await browserProfile()) }),
      });
      if (!response.ok) {
        const failure: Error & { status?: number } = new Error(
          `Remote browser registration failed (${response.status}).`
        );
        failure.status = response.status;
        throw failure;
      }
      const result = (await response.json()) as { clientId?: unknown; token?: unknown };
      if (typeof result.clientId === 'string' && result.clientId) {
        ctx.browserId = result.clientId;
        storeBrowserId();
      }
      if (typeof result.token === 'string' && isRemoteClientCredential(result.token)) {
        ctx.token = result.token;
        try {
          localStorage.setItem(ctx.pairingKeys.token, ctx.token);
        } catch {
          /* session only */
        }
      }
      ctx.clientRegistered = true;
    })().finally(() => {
      ctx.registrationInFlight = null;
    });
    return ctx.registrationInFlight;
  };

  /** The device key the current claim is made with; its id is the id the
   *  claim names. */
  let claimKey: RelayE2EEDeviceKey | null = null;
  /** The id a claim names: its device key's id, so the PC approves this
   *  container's credential for that key alone. The key is kept in the record
   *  the approval is written to; `renew` makes a new one (the relay pairs an
   *  id once). A record that still holds a pairing this container did not
   *  drop (localStorage lost it, or its read failed at start) is not written
   *  over: the pairing is restored and the page reloads with it. */
  const claimClientId = async (renew: boolean): Promise<string> => {
    try {
      claimKey = await claimDurableDeviceKey(ctx.pairingKeys.token, renew, pairingDropped());
    } catch (error) {
      if (error instanceof DurablePairingHeldError) {
        await restoreDurablePairing();
        // A browser tab runs as the app only with its direct-browser mark, which went with the rest of localStorage. Without both
        // in storage the reloaded page would ask to pair again, and claim, restore and reload without end: it stays on this screen,
        // which says the attempt failed.
        if (storedToken() && (isInstalledMobileWebAppSurface() || markDirectBrowserSurface())) location.reload();
      }
      throw error;
    }
    ctx.browserId = await relayDeviceKeyId(claimKey.publicKey);
    storeBrowserId();
    return ctx.browserId;
  };

  // Created here: the browser's install offer fires once and early. With device keys off the claim names this container's own id,
  // as 1.5.5's did, and no key is made for it.
  const showPairingScreen = createRemotePairingScreen({
    deviceId: ctx.deviceId,
    claimStorageKey: ctx.pairingKeys.claim,
    serverBase: () => ctx.serverBase || location.origin,
    clientId: () => (ctx.deviceKeys ? claimClientId(false) : ctx.browserId),
    renewClientId: () => (ctx.deviceKeys ? claimClientId(true).then(() => undefined) : renewBrowserId()),
    acceptApproval: (credential, material) => adoptApproval(credential, material),
    verifyConnection: () => verifyApprovedConnection(),
    pcList: () => ctx.pcList,
  });

  /** localStorage's sign that a device key was made for the pairing of
   *  `browserId`: that id with the key's public half. A page that knows no
   *  device keys (1.5.5, served while the PC is rolled back) pairs again
   *  under a new id and leaves the sign as it was, so a sign made for another
   *  id says nothing of the current pairing's key. */
  const keyMark = (browserId: string, publicKey: string): string => `${browserId} ${publicKey}`;
  /** The public half of the key the sign says was made for `browserId`'s pairing, or empty. */
  const keyMadeFor = (browserId: string): string => {
    try {
      const [id, publicKey] = (localStorage.getItem(ctx.pairingKeys.deviceKey) || '').split(' ');
      return id === browserId && publicKey ? publicKey : '';
    } catch {
      return '';
    }
  };

  /** Write a restored or approved pairing into localStorage under this
   *  container's keys, with the sign of its device key if it has one (with
   *  device keys off no sign is written, nor one a dev build left read). */
  const writeLocalPairing = (pairing: DurablePairing): void => {
    const keys = ctx.pairingKeys;
    localStorage.setItem(keys.server, pairing.server);
    // The origin-wide label catalog-storage-scope reads.
    localStorage.setItem(REMOTE_PAIRING_STORAGE_KEYS.server, pairing.server);
    localStorage.setItem(keys.token, pairing.token);
    localStorage.setItem(keys.e2eePublicKey, pairing.e2eePublicKey);
    localStorage.setItem(keys.e2eeSecret, pairing.e2eeSecret);
    localStorage.setItem(keys.browserId, pairing.browserId);
    if (ctx.deviceKeys && pairing.deviceKey)
      localStorage.setItem(keys.deviceKey, keyMark(pairing.browserId, pairing.deviceKey.publicKey));
    else if (ctx.deviceKeys) localStorage.removeItem(keys.deviceKey);
    if (ctx.deviceId) localStorage.setItem(DEVICE_STORAGE_KEY, ctx.deviceId);
  };

  const markDurableRevoked = (): void => {
    try {
      localStorage.setItem(durableRevokedKey(ctx.pairingKeys), '1');
    } catch {
      /* no storage: the durable copy is the only one left to delete */
    }
  };
  /** Delete the durable copy; the revoked flag goes only once that commits. */
  const dropDurablePairing = async (): Promise<void> => {
    await clearDurablePairing(ctx.pairingKeys.token);
    try {
      localStorage.removeItem(durableRevokedKey(ctx.pairingKeys));
    } catch {
      /* the flag stays; restore retries the delete */
    }
  };
  /** Whether this container dropped the pairing its durable record may still hold (its delete not committed yet). */
  const pairingDropped = (): boolean => {
    try {
      return localStorage.getItem(durableRevokedKey(ctx.pairingKeys)) === '1';
    } catch {
      return false;
    }
  };
  const storedToken = (): string => {
    try {
      return localStorage.getItem(ctx.pairingKeys.token) || '';
    } catch {
      return '';
    }
  };
  /** An id goes with the credential minted for it: the relay keeps it paired and refuses to pair it again. */
  const renewBrowserId = (): void => {
    ctx.browserId = newBrowserId();
    storeBrowserId();
  };
  const dropLocalCredential = (): void => {
    try {
      const keys = ctx.pairingKeys;
      const dropped = [keys.token, keys.e2eePublicKey, keys.e2eeSecret, ...(ctx.deviceKeys ? [keys.deviceKey] : [])];
      for (const key of dropped) localStorage.removeItem(key);
    } catch {
      /* nothing was written */
    }
    renewBrowserId();
  };

  /** What an approval hands back: a credential minted for THIS container, plus
   *  E2EE material that travelled sealed to a key only this container holds,
   *  and the approval secret the PC confirms the approval with (kept with the
   *  device key it goes with). Nothing usable is published before the durable
   *  copy has committed — the one that survives an OS trimming this web app's
   *  localStorage — and a failure after it rolls both back. */
  const persistApproval = async (
    credential: string,
    material: RelayE2EEPairingMaterial & { approval?: string }
  ): Promise<boolean> => {
    const claimed = claimKey && (await relayDeviceKeyId(claimKey.publicKey)) === ctx.browserId ? claimKey : null;
    const pairing: DurablePairing = {
      token: credential,
      e2eePublicKey: material.serverPublicKey,
      e2eeSecret: material.pairingSecret,
      browserId: ctx.browserId,
      server: ctx.serverBase || location.origin,
      ...(claimed ? { deviceKey: claimed } : {}),
      ...(claimed && material.approval ? { approval: material.approval } : {}),
    };
    try {
      await saveDurablePairing(ctx.pairingKeys.token, pairing);
    } catch {
      return false;
    }
    try {
      // The committed copy is this approval now, not a revoked one.
      localStorage.removeItem(durableRevokedKey(ctx.pairingKeys));
      writeLocalPairing(pairing);
      return true;
    } catch {
      dropLocalCredential();
      markDurableRevoked();
      await dropDurablePairing().catch(() => undefined);
      return false;
    }
  };

  /** localStorage came back without this container's credential: take the
   *  durable copy, if one was committed, and put it back. */
  const restoreDurablePairing = async (): Promise<void> => {
    let revoked = false;
    try {
      revoked = localStorage.getItem(durableRevokedKey(ctx.pairingKeys)) === '1';
    } catch {
      /* no storage: nothing says the copy was dropped */
    }
    if (revoked) {
      // This container dropped that credential; its delete failed last time.
      await dropDurablePairing().catch(() => undefined);
      return;
    }
    let pairing: DurablePairing | null = null;
    try {
      pairing = await loadDurablePairing(ctx.pairingKeys.token);
    } catch {
      return;
    }
    if (!pairing || !isRemoteClientCredential(pairing.token)) return;
    try {
      writeLocalPairing(pairing);
    } catch {
      /* this session still runs on the restored copy */
    }
    ctx.token = pairing.token;
    ctx.e2eePairing = { version: 1, serverPublicKey: pairing.e2eePublicKey, pairingSecret: pairing.e2eeSecret };
    ctx.browserId = pairing.browserId;
    ctx.serverBase = pairing.server;
    // The relay may have dropped this browser's registration meanwhile; the
    // bearer credential re-registers it.
    ctx.clientRegistered = false;
    // Calls the app made while this was read are waiting for a credential.
    window.dispatchEvent(new Event(REMOTE_CREDENTIAL_READY_EVENT));
  };

  const waitForSecureChannel = (ms: number): Promise<boolean> => {
    if (ctx.connectionReady) return Promise.resolve(true);
    return new Promise((resolve, reject) => {
      const cleanup = () => {
        window.clearTimeout(timer);
        window.removeEventListener(REMOTE_SECURE_CHANNEL_READY_EVENT, ready);
        window.removeEventListener(REMOTE_PAIRING_INVALID_EVENT, invalid);
      };
      const ready = () => {
        cleanup();
        resolve(true);
      };
      const invalid = (event: Event) => {
        cleanup();
        const message =
          event instanceof CustomEvent && typeof event.detail === 'string'
            ? event.detail
            : earlyUiT('Could not complete the connection.');
        reject(new Error(message));
      };
      const timer = window.setTimeout(() => {
        cleanup();
        resolve(false);
      }, ms);
      window.addEventListener(REMOTE_SECURE_CHANNEL_READY_EVENT, ready);
      window.addEventListener(REMOTE_PAIRING_INVALID_EVENT, invalid);
    });
  };

  /** An approval this container may keep: stored first, because a credential
   *  that cannot be stored is a refused approval rather than a half pairing. */
  const adoptApproval = async (
    credential: string,
    material: RelayE2EEPairingMaterial & { approval?: string }
  ): Promise<boolean> => {
    if (!(await persistApproval(credential, material))) return false;
    ctx.storedView?.forget();
    ctx.rosterCache.clear();
    ctx.visualizePages.clear();
    ctx.token = credential;
    ctx.e2eePairing = material;
    // Claim approval already minted this browser's credential server-side.
    ctx.clientRegistered = true;
    window.dispatchEvent(new Event(REMOTE_CREDENTIAL_READY_EVENT));
    return true;
  };

  /** This pairing's controller key (made now on first use), its public half
   *  handed to the PC over the E2EE RPC channel of the approved connection.
   *  The PC binds it to the credential that connection authenticated with. */
  const deliverControllerKey = async (): Promise<void> => {
    const key = await ensureControllerKey(ctx.pairingKeys.token);
    await ctx.invoke<boolean>(REMOTE_CONTROLLER_KEY_METHOD, [key.publicKey]);
  };

  /** This pairing's device key, kept in its durable record so the two are
   *  kept or lost together (`ensureDurableDeviceKey`): the one it was claimed
   *  and approved with, or, for a pairing approved before device keys, one made
   *  on first use. Null when the record cannot hold it: the phone presents no
   *  key it could lose, and a PC that has none bound for it keeps taking its
   *  credential on the pairing secret. A pairing whose key is gone is gone
   *  with it: the PC takes no other key for it, so it is dropped and the phone
   *  asks to be paired again. With device keys off: none, and none is made
   *  or read. */
  const deviceKey = async (): Promise<RelayE2EEDeviceKey | null> => {
    const keys = ctx.pairingKeys;
    const material = ctx.e2eePairing;
    if (!ctx.deviceKeys || !material) return null;
    const made = keyMadeFor(ctx.browserId);
    const pairing: DurablePairing = {
      token: currentToken(),
      e2eePublicKey: material.serverPublicKey,
      e2eeSecret: material.pairingSecret,
      browserId: ctx.browserId,
      server: ctx.serverBase || location.origin,
    };
    let outcome: DurableDeviceKey;
    try {
      outcome = await ensureDurableDeviceKey(keys.token, pairing, made);
    } catch {
      return null;
    }
    if ('lost' in outcome) {
      resetApprovalAndAsk(earlyUiT('This connection is incomplete. Connect again.'));
      throw new Error('This pairing lost its device key.');
    }
    try {
      localStorage.setItem(keys.deviceKey, keyMark(ctx.browserId, outcome.key.publicKey));
    } catch {
      /* the durable record holds it */
    }
    return outcome.key;
  };

  /** Whether this pairing's PC has offered device keys: kept in the durable
   *  record with the key, so the OS trimming localStorage does not forget it.
   *  With device keys off it is not read: never. */
  const deviceKeysOffered = async (): Promise<boolean> =>
    ctx.deviceKeys && durableDeviceKeysOffered(ctx.pairingKeys.token);

  const verifyApprovedConnection = async (): Promise<void> => {
    ctx.approvalVerificationInFlight = true;
    try {
      void ctx.connect().catch(() => {
        // Transient failures stay on the reconnect loop. Permanent pairing
        // failures raise REMOTE_PAIRING_INVALID_EVENT and end this attempt.
      });
      while (!(await waitForSecureChannel(APPROVED_CONNECTION_ATTEMPT_MS))) {
        ctx.phone.recycle();
        void ctx.connect().catch(() => {});
      }
      // The PC learns this pairing's secure-desktop controller key now, so
      // its PC access setup can enroll this phone. Best effort: without it
      // the phone's own helper request still carries the key.
      void deliverControllerKey().catch(() => undefined);
    } finally {
      ctx.approvalVerificationInFlight = false;
    }
  };

  // This credential is unrecoverable. Wipe it and hand the surface back to the
  // entry screen, which asks the desktop for a new approval; the device route
  // survives because it is a routing label, not a credential.
  const resetApprovalAndAsk = (message: string): void => {
    ctx.storedView?.forget();
    ctx.viewBaselines.clear();
    ctx.rosterCache.clear();
    ctx.visualizePages.clear();
    ctx.resetDeltaState();
    clearRemoteConnectionState();
    try {
      clearStoredRemotePairing(localStorage, ctx.pairingKeys);
      if (ctx.deviceId) localStorage.setItem(DEVICE_STORAGE_KEY, ctx.deviceId);
    } catch {
      /* private storage */
    }
    // A refused credential must not come back from its durable copy, even if
    // the delete fails and the app reloads before it is retried.
    markDurableRevoked();
    void dropDurablePairing().catch(() => undefined);
    // The secure-desktop helper's controller key belonged to this pairing; its
    // device key went with the durable record.
    void clearControllerKey(ctx.pairingKeys.token).catch(() => undefined);
    ctx.serverBase = location.origin;
    ctx.token = '';
    ctx.e2eePairing = null;
    ctx.everPaired = false;
    renewBrowserId();
    ctx.clientRegistered = false;
    showPairingScreen(message, false);
    window.dispatchEvent(new CustomEvent(REMOTE_PAIRING_INVALID_EVENT, { detail: message }));
  };

  Object.assign(ctx, {
    currentToken,
    waitForCredential,
    wsUrl,
    ensureClientRegistration,
    showPairingScreen,
    adoptApproval,
    restoreDurablePairing,
    verifyApprovedConnection,
    resetApprovalAndAsk,
    deviceKey,
    deviceKeysOffered,
  });
};
