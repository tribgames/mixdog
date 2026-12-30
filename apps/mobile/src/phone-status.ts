// What the phone UI shows about its connection, derived from the client library's `ConnectionStatus` and the relay socket's
// close codes. The renderer applies these to its existing connection indicator and pairing screen.
import type { ClientErrorDetail, ConnectionStatus } from '../../../packages/protocol-client/src/index.ts';
import { DESKTOP_OFFLINE_CLOSE } from '../../relay/lib/relay-close-codes.mjs';
import { isDeviceTakenClose, isInvalidRemotePairingClose } from '../../desktop/src/renderer/remote-pairing-recovery.ts';

export type VersionRefusal = Extract<ClientErrorDetail, { kind: 'versionRefused' }>['reason'];

/** Why the phone asks for a reload: a version refusal, `deviceKeyWithheld` (see {@link DEVICE_KEY_WITHHELD}) or
 *  `deviceKeyUnavailable` (see {@link DEVICE_KEY_UNAVAILABLE}). */
export type ReloadReason = VersionRefusal | 'deviceKeyWithheld' | 'deviceKeyUnavailable';

export type PhoneConnection =
  | { readonly state: 'connecting' }
  | { readonly state: 'reconnecting' }
  | { readonly state: 'connected' }
  /** An authenticated initialize refusal, not an offline WebSocket close; or a challenge that withheld the device-key offer.
   *  `serverVersion`: the version of the PC that refused this one. */
  | { readonly state: 'update-required'; readonly reason: ReloadReason; readonly serverVersion?: string }
  /** The PC revoked this device or refused its credential: only a new pairing recovers. `taken`: the PC refused this device's key
   *  because another device took its place. */
  | { readonly state: 'pairing-lost'; readonly taken?: true }
  | { readonly state: 'closed' };

/** How the phone ends an attempt whose PC's device-key offer was withheld: a challenge without the offer to a pairing whose PC
 *  offered it before, or the PC refusing a hello without the key that a challenge without the offer led to. The offer was removed
 *  on the way (the pairing is kept, and no hello without the key is sent), or the PC no longer runs a version with device keys. */
export const DEVICE_KEY_WITHHELD = 'device key withheld';

/** How the phone ends an attempt it cannot make with this pairing's device key because the pairing's durable record could not be
 *  read or written: the PC refused the hello it sent without the key, or whether its PC offered device keys could not be read.
 *  The pairing is kept; redialing would meet the same storage, so the page says so and offers a reload. */
export const DEVICE_KEY_UNAVAILABLE = 'device key unavailable';

/** The relay's code for every close the PC asked for; the reason is the PC's. */
const DESKTOP_REJECTED_CLOSE = 4004;

/** The PC's close of a hello without the device key its credential takes (`clients/table.rs` `DEVICE_KEY_REQUIRED`). */
export const DEVICE_KEY_REQUIRED_CLOSE = {
  code: DESKTOP_REJECTED_CLOSE,
  reason: 'this device answers with its device key',
} as const;

/** The relay's close for a paired phone whose PC has no live leg: transient, never a terminal state. The core's own 4002, its version
 *  refusal, does not reach a phone as that code: see {@link isVersionRefusedClose}. */
export const CLOSE_DESKTOP_OFFLINE = DESKTOP_OFFLINE_CLOSE;

/** The PC refused this page's version: the relay's code for a close the PC asked for, with the core's reason. The `initialize`
 *  refusal before it says which side is behind and names the PC's version; a PC up to 1.5.8 can close before that refusal left. */
export function isVersionRefusedClose(code: number, reason: string): boolean {
  return code === DESKTOP_REJECTED_CLOSE && reason === 'versionRefused';
}

/** Whether the phone runs with device keys on: the page gave it this pairing's key or its record of the PC's offer
 *  (`phone-boot.ts`, only with `RELAY_DEVICE_KEYS`). Off, no close is read as a device-key one, as in 1.5.5. */
export function deviceKeysOn(deps: { readonly deviceKey?: unknown; readonly deviceKeysOffered?: unknown }): boolean {
  return deps.deviceKey !== undefined || deps.deviceKeysOffered !== undefined;
}

/** The terminal state a relay close code names, if any; `deviceKeys` as {@link deviceKeysOn}. */
export function terminalOfClose(code: number, reason: string, deviceKeys: boolean): 'pairing-lost' | undefined {
  return isInvalidRemotePairingClose({ code, reason }, deviceKeys) ? 'pairing-lost' : undefined;
}

/** The pairing-lost state a terminal close names. */
export function pairingLostOf(
  code: number,
  reason: string,
  deviceKeys: boolean
): Extract<PhoneConnection, { state: 'pairing-lost' }> {
  return isDeviceTakenClose({ code, reason }, deviceKeys)
    ? { state: 'pairing-lost', taken: true }
    : { state: 'pairing-lost' };
}

export function phoneConnectionOf(status: ConnectionStatus): PhoneConnection {
  switch (status.state) {
    case 'ready':
      return { state: 'connected' };
    case 'reconnecting':
      return { state: 'reconnecting' };
    case 'closed':
      return status.reason.kind === 'versionRefused'
        ? { state: 'update-required', reason: status.reason.reason, serverVersion: status.reason.serverVersion }
        : { state: 'closed' };
  }
}
