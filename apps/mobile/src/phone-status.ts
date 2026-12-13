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
  /** An authenticated initialize refusal, not an offline WebSocket close; or a challenge that withheld the device-key offer. */
  | { readonly state: 'update-required'; readonly reason: ReloadReason }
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

/** The PC's close of a hello without the device key its credential takes (`clients/table.rs` `DEVICE_KEY_REQUIRED`). */
export const DEVICE_KEY_REQUIRED_CLOSE = { code: 4004, reason: 'this device answers with its device key' } as const;

/** The relay's close for a paired phone whose PC has no live leg. The core's version refusal also closes with 4002, but only
 *  after the `initialize` refusal frame, which the client library turns into `versionRefused` first; so a 4002 close seen here is
 *  always the PC being offline (transient), never a terminal state. */
export const CLOSE_DESKTOP_OFFLINE = DESKTOP_OFFLINE_CLOSE;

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
export function pairingLostOf(code: number, reason: string, deviceKeys: boolean): Extract<PhoneConnection, { state: 'pairing-lost' }> {
  return isDeviceTakenClose({ code, reason }, deviceKeys) ? { state: 'pairing-lost', taken: true } : { state: 'pairing-lost' };
}

export function phoneConnectionOf(status: ConnectionStatus): PhoneConnection {
  switch (status.state) {
    case 'ready':
      return { state: 'connected' };
    case 'reconnecting':
      return { state: 'reconnecting' };
    case 'closed':
      return status.reason.kind === 'versionRefused'
        ? { state: 'update-required', reason: status.reason.reason }
        : { state: 'closed' };
  }
}
