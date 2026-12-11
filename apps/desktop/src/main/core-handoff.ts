// A planned relaunch hands the core this app owns to the app that starts next, instead of stopping it: a deploy that
// replaces only the app shell (dev-update-windows.ps1) asks through `release-core-request`, and the quit that follows tells
// the core so (`/mgmt/handoff`) instead of stopping it. The core, which otherwise ends with the process of the app that owns
// it, then waits a bounded window for the next app. The core alone decides who takes it (`/mgmt/adopt`), once: that app owns
// it from then on, so every turn, shell and agent the core runs goes on untouched, and any other app is an ordinary client.
import { EventEmitter } from 'node:events';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import type { CoreProcess } from './protocol/local-core';
import type { CoreControl } from './updater-core';

/** In the profile directory, beside `quit-request`: the pid of the app asked to quit and leave its core running. */
export const CORE_RELEASE_REQUEST_FILE = 'release-core-request';
/** In the profile directory: which running app can release its core (a deploy asks only an app that can). */
export const DESKTOP_INSTANCE_FILE = 'desktop-instance.json';

/** A serving core: its pid with the identity it published (`instanceId`, and the OS start time that tells it from a later
 *  process with the same pid). */
export interface ServingCore {
  readonly pid: number;
  readonly instanceId: string;
  readonly processStartTime: string;
}

/** The core `daemon.json` names, with what identifies it; null for no file or another document. */
export function discoveryIdentity(text: string): ServingCore | null {
  let parsed: { pid?: unknown; core?: { instanceId?: unknown; processStartTime?: unknown } };
  try {
    parsed = JSON.parse(text);
  } catch {
    return null;
  }
  const { pid } = parsed ?? {};
  const instanceId = parsed?.core?.instanceId;
  const processStartTime = parsed?.core?.processStartTime;
  if (typeof pid !== 'number' || !Number.isInteger(pid) || pid <= 0) return null;
  if (typeof instanceId !== 'string' || !instanceId || typeof processStartTime !== 'string') return null;
  return { pid, instanceId, processStartTime };
}

/** The core the discovery file in `runtimeRoot` names; null for none. */
export function servingCore(runtimeRoot: string): ServingCore | null {
  let text: string;
  try {
    text = readFileSync(join(runtimeRoot, 'daemon.json'), 'utf8');
  } catch (error) {
    if ((error as NodeJS.ErrnoException)?.code === 'ENOENT') return null;
    throw error;
  }
  return discoveryIdentity(text);
}

/** Leaves the core `pid` this app owns running for the next app. `false` when the discovery file names another process;
 *  throws when the core refuses (this process is not its owner) or cannot be asked. */
export async function handOffCore(
  runtimeRoot: string,
  pid: number | undefined,
  control: Pick<CoreControl, 'handOff'>
): Promise<boolean> {
  const serving = servingCore(runtimeRoot);
  if (!pid || serving?.pid !== pid) return false;
  await control.handOff(serving.instanceId);
  return true;
}

/** The serving core `pid` this app found, taken over when its owner handed it off; null when the core refuses (no
 *  handoff, or another app took it first), and this app is an ordinary client of it. */
export async function adoptServingCore(
  runtimeRoot: string,
  pid: number,
  control: Pick<CoreControl, 'adopt'>,
  waitExit: (core: ServingCore) => Promise<void>,
  onWaitFailed?: (error: unknown) => void
): Promise<CoreProcess | null> {
  const serving = servingCore(runtimeRoot);
  if (serving?.pid !== pid) return null;
  if (!(await control.adopt(serving.instanceId))) return null;
  return adoptedCore(serving.pid, () => waitExit(serving), onWaitFailed);
}

/** A core this app did not start but owns: its end is reported by `waitExit` (the OS wait of `mixdogd ctl wait-exit`,
 *  which holds a handle opened on the pid and its start time). That wait is also what proves the pid is still the core:
 *  once it fails, nothing may be sent to the pid by number (`identityProven`). */
export function adoptedCore(
  pid: number,
  waitExit: () => Promise<void>,
  onWaitFailed: (error: unknown) => void = () => undefined
): CoreProcess {
  const events = new EventEmitter();
  let waiting = true;
  const core = {
    pid,
    exitCode: null as number | null,
    signalCode: null as NodeJS.Signals | null,
    identityProven: () => waiting,
    once(event: 'exit', listener: () => void) {
      events.once(event, listener);
      return core;
    },
    off(event: 'exit', listener: () => void) {
      events.off(event, listener);
      return core;
    },
    removeListener(event: 'exit', listener: () => void) {
      events.removeListener(event, listener);
      return core;
    },
  };
  waitExit().then(
    () => {
      waiting = false;
      core.exitCode = 0;
      events.emit('exit');
    },
    (error) => {
      waiting = false;
      onWaitFailed(error);
    }
  );
  return core;
}
