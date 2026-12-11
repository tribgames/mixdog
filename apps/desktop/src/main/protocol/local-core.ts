// Attach-or-start of this PC's core (lifecycle spec §5.4): the one place the desktop launches `mixdogd serve`, then waits
// until the discovery file says `serving`. The endpoint itself is read by `readLocalDiscovery` on every dial.
import { spawn } from 'node:child_process';
import type { ChildProcess } from 'node:child_process';
import { linkSync, readdirSync, renameSync, rmSync, statSync } from 'node:fs';
import { readFile } from 'node:fs/promises';
import { basename, dirname, join } from 'node:path';
import {
  CORE_PING_TIMEOUT_MS,
  ensureCore,
  launchCore,
  legacyRetirement,
} from '../../../../../packages/protocol-client/src/launch/ensure-core.mjs';
import { recordForcedTermination } from '../../../../../packages/protocol-client/src/launch/crash-capture/daemon-exit-record.mjs';
import { noteChildForcedTermination } from '../../../../../packages/protocol-client/src/launch/crash-capture/spawn-capture.mjs';
import type { BootFailure, LaunchAttempt } from '../core-port/boot-progress';
import { readLocalDiscovery } from './discovery';
import type { WsEndpoint } from './ws-connector';

/** The core binary: the packaged one beside the app's resources, `MIXDOGD_BIN` in development. */
export function coreBinaryPath(
  packaged: boolean,
  resourcesPath: string,
  platform: NodeJS.Platform = process.platform
): string {
  if (!packaged) return process.env.MIXDOGD_BIN || 'mixdogd';
  return join(resourcesPath, 'core', platform === 'win32' ? 'mixdogd.exe' : 'mixdogd');
}

/** What `coreLaunchPath` asks of the file system. */
export interface CoreLinkFs {
  identity(path: string): string | null;
  link(existing: string, path: string): void;
  remove(path: string): void;
}

const coreLinkFs: CoreLinkFs = {
  identity(path) {
    try {
      const stat = statSync(path, { bigint: true });
      return stat.ino === 0n ? null : `${stat.dev}:${stat.ino}`;
    } catch {
      return null;
    }
  },
  link: (existing, path) => linkSync(existing, path),
  remove: (path) => {
    // Earlier names moved aside below, once their core has ended.
    const dir = dirname(path);
    for (const name of readdirSync(dir)) {
      if (name.startsWith(`${basename(path)}.replaced-`)) {
        try {
          rmSync(join(dir, name), { force: true });
        } catch {
          // Still running: a later launch removes it.
        }
      }
    }
    try {
      rmSync(path, { force: true });
    } catch {
      // A core still running under the name (the one a deploy replaced) cannot be removed, but the name can be moved:
      // left in place, the new core started as `mixdogd.exe`, out of the app's group in Task Manager.
      renameSync(path, `${path}.replaced-${Date.now()}`);
    }
  },
};

/** The binary the packaged app starts its core from. On Windows that is `core/Mixdog.exe`, a hard link to
 *  `core/mixdogd.exe` the app makes (and makes again when the core was replaced): Task Manager lists a child under
 *  its app only when the child's image carries the app's name, so a core started as `mixdogd.exe` shows inside the
 *  Mixdog group for a moment and then on a row of its own. A link costs no space and needs no packaging; where it
 *  cannot be made (a read-only install, another volume) the core starts as `mixdogd.exe`. The command-line
 *  `mixdogd.exe` stays what scripts and `ctl` run. */
export function coreLaunchPath(
  packaged: boolean,
  resourcesPath: string,
  platform: NodeJS.Platform = process.platform,
  fs: CoreLinkFs = coreLinkFs
): string {
  const bin = coreBinaryPath(packaged, resourcesPath, platform);
  if (!packaged || platform !== 'win32') return bin;
  const named = join(resourcesPath, 'core', 'Mixdog.exe');
  try {
    const core = fs.identity(bin);
    if (!core) return bin;
    if (fs.identity(named) === core) return named;
    // A core that was replaced leaves the name on the old file.
    fs.remove(named);
    fs.link(bin, named);
    return fs.identity(named) === core ? named : bin;
  } catch {
    return bin;
  }
}

// Switches to `desktopMixdogRoot` of scripts/core-layout.mjs when k1-packaging combines.
/** The core's resource root in a packaged app: the unpacked `src/` of the mixdog package (the same rule as
 *  `desktopMixdogRoot` in scripts/core-layout.mjs, which stages it). */
export function packagedMixdogRoot(resourcesPath: string): string {
  return join(resourcesPath, 'runtime.asar.unpacked', 'node_modules', 'mixdog', 'src');
}

/** What the started core inherits: a packaged app tells it where its resources are and which Electron profile is
 *  its own. The core never guesses a profile (`migration_roots` in the daemon's boot.rs): `MIXDOG_DESKTOP_USER_DATA`
 *  is the only way the one-time migration reaches the profile's session metadata and remote state. */
export function coreEnvironment(
  packaged: boolean,
  resourcesPath: string,
  userData: string,
  base: NodeJS.ProcessEnv = process.env
): NodeJS.ProcessEnv {
  if (!packaged) return base;
  // The test hooks belong to a dev core built with `--features test-hooks`; a packaged core never receives them.
  const { MIXDOG_DEV_COMPUTER_RUN: _run, MIXDOGD_TEST_HOOKS: _hooks, ...inherited } = base;
  return { ...inherited, MIXDOG_ROOT: packagedMixdogRoot(resourcesPath), MIXDOG_DESKTOP_USER_DATA: userData };
}

export interface CoreState {
  state: string;
  rpcPort: number | null;
  blocked: unknown;
  pid: number | null;
  controlPort: number | null;
  token: string | null;
  /** The session endpoint's port: on the earlier version's file, where its own management requests go. */
  sessionPort: number | null;
  rebuild: { done: number; total: number } | null;
}

/** No core is named: no file, or one that is not a discovery document (empty, zero-filled or cut short by a power loss). Every core
 *  replaces the file whole (a staging file renamed over it), so such bytes are never a live core's, and the core started then
 *  publishes over them. */
function absent(runtimeRoot: string, why: string): Error {
  return Object.assign(new Error(`no core is running (${runtimeRoot}: ${why})`), {
    name: 'CoreDiscoveryError',
    code: 'absent',
  });
}

export async function readCoreState(runtimeRoot: string): Promise<CoreState> {
  let text: string;
  try {
    text = await readFile(join(runtimeRoot, 'daemon.json'), 'utf8');
  } catch (error) {
    if ((error as NodeJS.ErrnoException)?.code === 'ENOENT') throw absent(runtimeRoot, 'no daemon.json');
    throw error;
  }
  let parsed: unknown;
  try {
    parsed = JSON.parse(text);
  } catch {
    throw absent(runtimeRoot, `daemon.json is not a discovery document (${text.length} characters)`);
  }
  if (parsed === null || typeof parsed !== 'object' || Array.isArray(parsed)) {
    throw absent(runtimeRoot, 'daemon.json is not a discovery document');
  }
  const discovery = parsed as {
    pid?: unknown;
    core?: {
      state?: unknown;
      rpc?: { port?: unknown };
      control?: { port?: unknown };
      blocked?: unknown;
      rebuild?: { done?: unknown; total?: unknown };
    };
    protocol?: unknown;
    endpoints?: { session?: { port?: unknown; token?: unknown } };
  };
  const core = discovery.core;
  const sessionPort = discovery.endpoints?.session?.port;
  const legacy =
    core === undefined &&
    discovery.protocol === 1 &&
    typeof sessionPort === 'number' &&
    Number.isInteger(sessionPort) &&
    sessionPort > 0 &&
    sessionPort <= 65535;
  return {
    state: legacy ? 'legacy' : String(core?.state ?? 'unknown'),
    rpcPort: Number.isInteger(core?.rpc?.port) ? (core?.rpc?.port as number) : null,
    blocked: core?.blocked ?? null,
    // Whose file this is: a core this app started and saw end is not waited for when the file still names it.
    pid: Number.isInteger(discovery.pid) ? (discovery.pid as number) : null,
    // What a liveness ask of the core needs: its control listener and the session token (watchCore).
    controlPort: Number.isInteger(core?.control?.port) ? (core?.control?.port as number) : null,
    token: typeof discovery.endpoints?.session?.token === 'string' ? discovery.endpoints.session.token : null,
    sessionPort: legacy ? (sessionPort as number) : null,
    // Present only while the core rebuilds its conversation index at start.
    rebuild:
      Number.isInteger(core?.rebuild?.done) &&
      Number.isInteger(core?.rebuild?.total) &&
      (core?.rebuild?.total as number) > 0
        ? { done: core?.rebuild?.done as number, total: core?.rebuild?.total as number }
        : null,
  };
}

/** How long the desktop waits for its core to publish serving. The library default (15 s) is shorter than the core's first
 *  start on a large profile (12-17 s measured on a copy of a 11 GB profile, on a loaded machine), and a start that gives up
 *  leaves the app without a core. MIXDOG_DAEMON_READY_TIMEOUT_MS still overrides it. */
export const DESKTOP_CORE_READY_TIMEOUT_MS = 120_000;

/** A core this app started that ends is started again after a delay that doubles from 250 ms to 5 s with each core in a row
 *  that ended, counted again from one that served 30 s (1.4.5's restart backoff): a core that crashes soon after it serves is
 *  not started again at once, again and again. */
export const CORE_RELAUNCH_BASE_DELAY_MS = 250;
export const CORE_RELAUNCH_MAX_DELAY_MS = 5_000;
export const CORE_RELAUNCH_STABLE_MS = 30_000;

/** A launch asked for before the relaunch delay has run: the attach-or-start is made again once it has. */
class RelaunchDeferred extends Error {}

/** The wait after the `exits`-th core in a row ended before the next one starts. */
export function coreRelaunchDelayMs(exits: number): number {
  return Math.min(CORE_RELAUNCH_MAX_DELAY_MS, CORE_RELAUNCH_BASE_DELAY_MS * 2 ** Math.min(exits - 1, 10));
}

/** What `coreExit` reads of a child process. */
export interface CoreProcess {
  readonly pid?: number;
  readonly exitCode: number | null;
  readonly signalCode: NodeJS.Signals | null;
  once(event: 'exit', listener: () => void): unknown;
  off?(event: 'exit', listener: () => void): unknown;
  removeListener?(event: 'exit', listener: () => void): unknown;
  /** Whether `pid` is still proven to be this core. A child this app spawned is (its handle keeps the pid from reuse);
   *  an adopted core only while the OS wait on its pid and start time runs (core-handoff.ts `adoptedCore`). */
  identityProven?(): boolean;
}

/** One fixed action on this child only. It has no endpoint reachable from discovery, the renderer or tools. */
export function desktopConfirmationWriter({ stdin, stdout }: ChildProcess): (() => Promise<void>) | undefined {
  if (!stdin || !stdout) return undefined;
  let closed = false;
  let pending: ((applied: boolean) => void) | undefined;
  const close = () => {
    closed = true;
    pending?.(false);
  };
  stdin.on('error', close);
  stdin.once('close', close);
  stdout.on('error', close);
  stdout.once('close', close);
  stdout.on('data', (reply: Buffer) => {
    if (!pending || reply.length !== 1 || (reply[0] !== 89 && reply[0] !== 78)) {
      close();
      return;
    }
    pending(reply[0] === 89);
  });
  return async () => {
    if (closed || pending) throw new Error('The desktop confirmation channel is unavailable.');
    await new Promise<void>((resolve, reject) => {
      const timeout = setTimeout(close, 15_000);
      pending = (applied) => {
        clearTimeout(timeout);
        pending = undefined;
        if (applied) resolve();
        else reject(new Error('The local core did not confirm the change.'));
      };
      stdin.write('allow-all-actions\n', (error) => {
        if (error) close();
      });
    });
  };
}

/** Resolves when the core this app started has ended, or after `timeoutMs`: `true` when it ended (or there is none to
 *  wait for), `false` when the time ran out. A quitting app waits here after it has left the core: the stop it
 *  asked for (`requestCoreStop`) is what ends its PostgreSQL in order and closes a running turn's
 *  record; a core still running when the wait gives up is ended with its process tree (`forceEndCore`). */
export function coreExit(child: CoreProcess | null, timeoutMs: number): Promise<boolean> {
  if (!child || child.exitCode !== null || child.signalCode !== null) return Promise.resolve(true);
  return new Promise((resolve) => {
    const timer = setTimeout(() => resolve(false), timeoutMs);
    child.once('exit', () => {
      clearTimeout(timer);
      resolve(true);
    });
  });
}

const FORCE_END_CORE_TIMEOUT_MS = 3_000;
const inFlightForceEnds = new WeakMap<CoreProcess, Promise<boolean>>();

/** Ends the core this app started, and the processes it started (its workers, PostgreSQL), when a quit's stop left it running.
 *  The app's exit does not end its children on Windows, so a core that did not leave in time would outlive the app, keep the
 *  data directory and make the next launch wait on it. On Windows `taskkill` runs hidden (no `detached: true`, which would
 *  flash a console window) and is awaited up to `timeoutMs` so the quitting app does not terminate it mid-tree.
 *  Concurrent callers for the same core share the in-flight promise even if the root PID exits while `taskkill` is still
 *  ending descendants. Resolves true when a kill was sent. */
export function forceEndCore(
  child: CoreProcess | null,
  {
    platform = process.platform,
    spawnImpl = spawn,
    timeoutMs = FORCE_END_CORE_TIMEOUT_MS,
    by = 'desktop',
    reason = 'force-ended by desktop',
    captureDir,
    waitForExit = false,
  }: {
    platform?: NodeJS.Platform;
    spawnImpl?: typeof spawn;
    timeoutMs?: number;
    by?: string;
    reason?: string;
    captureDir?: string;
    waitForExit?: boolean;
  } = {}
): Promise<boolean> {
  if (!child) return Promise.resolve(false);
  const existing = inFlightForceEnds.get(child);
  if (existing) return existing;
  if (!child.pid || child.exitCode !== null || child.signalCode !== null) return Promise.resolve(false);
  // A kill by pid is sent only to a process proven to be the core: never to whatever now has its pid.
  if (child.identityProven && !child.identityProven()) return Promise.resolve(false);
  if (!noteChildForcedTermination(child, { by, reason })) {
    recordForcedTermination(child.pid, { by, reason, ...(captureDir ? { dir: captureDir } : {}) });
  }
  const detachExit = (listener: () => void): void => {
    if (typeof child.off === 'function') child.off('exit', listener);
    else child.removeListener?.('exit', listener);
  };
  if (platform !== 'win32') {
    if (!waitForExit) {
      try {
        process.kill(child.pid, 'SIGKILL');
        return Promise.resolve(true);
      } catch {
        return Promise.resolve(false);
      }
    }
    let finish: ((sent: boolean) => void) | null = null;
    let exited = false;
    const onChildExit = () => {
      exited = true;
      finish?.(true);
    };
    child.once('exit', onChildExit);
    try {
      process.kill(child.pid, 'SIGKILL');
    } catch {
      detachExit(onChildExit);
      return Promise.resolve(false);
    }
    if (exited || child.exitCode !== null || child.signalCode !== null) {
      detachExit(onChildExit);
      return Promise.resolve(true);
    }
    const pending = new Promise<boolean>((resolve) => {
      let settled = false;
      finish = (sent: boolean) => {
        if (settled) return;
        settled = true;
        clearTimeout(timer);
        detachExit(onChildExit);
        resolve(sent);
      };
      const timer = setTimeout(() => finish?.(true), timeoutMs);
    }).finally(() => {
      if (inFlightForceEnds.get(child) === pending) inFlightForceEnds.delete(child);
    });
    inFlightForceEnds.set(child, pending);
    return pending;
  }
  let childExited = !waitForExit || child.exitCode !== null || child.signalCode !== null;
  let killExited = false;
  let onChildExit: (() => void) | null = null;
  let checkDone: (() => void) | null = null;
  if (!childExited) {
    onChildExit = () => {
      childExited = true;
      checkDone?.();
    };
    child.once('exit', onChildExit);
  }
  let kill: ReturnType<typeof spawn>;
  try {
    kill = spawnImpl('taskkill', ['/PID', String(child.pid), '/T', '/F'], {
      stdio: 'ignore',
      windowsHide: true,
    });
  } catch {
    if (onChildExit) detachExit(onChildExit);
    return Promise.resolve(false);
  }
  const pending = new Promise<boolean>((resolve) => {
    let settled = false;
    const finish = (sent: boolean) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      if (onChildExit) detachExit(onChildExit);
      resolve(sent);
    };
    checkDone = () => {
      if (killExited && (childExited || child.exitCode !== null || child.signalCode !== null)) finish(true);
    };
    const timer = setTimeout(() => {
      try {
        kill.kill?.();
      } catch {
        /* already gone */
      }
      kill.unref?.();
      finish(true);
    }, timeoutMs);
    kill.once('exit', () => {
      killExited = true;
      checkDone?.();
    });
    kill.once('error', () => finish(false));
  }).finally(() => {
    if (inFlightForceEnds.get(child) === pending) inFlightForceEnds.delete(child);
  });
  inFlightForceEnds.set(child, pending);
  return pending;
}

/** What became of the request to stop the core: `none` (no core of this app's to stop), `not-ours` (the discovery file
 *  names another process), `sent` (the core answered: it is winding down), `refused` (the request failed; `error` says
 *  why) or `unanswered` (no answer within the limit). `elapsedMs` is how long the request took. */
export interface CoreStopRequest {
  request: 'none' | 'not-ours' | 'sent' | 'refused' | 'unanswered';
  error: string | null;
  elapsedMs: number;
}

/** Asks the core this app started to stop (`mixdogd ctl stop --force --reason userStop`) and resolves once the request
 *  was answered, or after `timeoutMs`. A quit's stop is forced, as 1.4.5's was: the core cancels its running turns, agent
 *  tasks and service calls, runs its exit hooks and leaves. A stop that waits for idle never ends a busy core: the app has
 *  detached from it before it asks, so no drain notice reaches a client to confirm an abort, and a core still running at
 *  the quit's limit is ended with its process tree and no exit hook. The stop is sent only while the discovery file names that very process, so
 *  a quit never stops a core another launcher owns. */
export async function requestCoreStop({
  child,
  bin,
  runtimeRoot,
  env,
  timeoutMs,
  spawnImpl = spawn,
  readDiscovery = readCoreState,
}: {
  child: CoreProcess | null;
  bin: string;
  runtimeRoot: string;
  env?: NodeJS.ProcessEnv;
  timeoutMs: number;
  spawnImpl?: typeof spawn;
  readDiscovery?: (runtimeRoot: string) => Promise<{ pid: number | null }>;
}): Promise<CoreStopRequest> {
  const began = Date.now();
  const outcome = (request: CoreStopRequest['request'], error: string | null = null): CoreStopRequest => ({
    request,
    error,
    elapsedMs: Date.now() - began,
  });
  if (!child?.pid || child.exitCode !== null || child.signalCode !== null) return outcome('none');
  let named: number | null = null;
  try {
    named = (await readDiscovery(runtimeRoot)).pid;
  } catch (error) {
    return outcome('refused', `discovery unreadable: ${error instanceof Error ? error.message : String(error)}`);
  }
  if (named !== child.pid) return outcome('not-ours');
  return new Promise((resolve) => {
    let settled = false;
    let stderr = '';
    const done = (result: CoreStopRequest['request'], error: string | null = null) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      resolve(outcome(result, error));
    };
    const timer = setTimeout(() => done('unanswered'), timeoutMs);
    try {
      const ctl = spawnImpl(bin, ['ctl', 'stop', '--force', '--reason', 'userStop', '--json'], {
        stdio: ['ignore', 'ignore', 'pipe'],
        windowsHide: true,
        // The ctl finds the core by the same runtime root the app selected.
        env: { ...(env ?? process.env), MIXDOG_RUNTIME_ROOT: runtimeRoot },
      });
      ctl.stderr?.on('data', (chunk: Buffer | string) => {
        if (stderr.length < 2_000) stderr += String(chunk);
      });
      ctl.once('error', (error: Error) => done('refused', error.message));
      ctl.once('exit', (code) =>
        code === 0 ? done('sent') : done('refused', stderr.trim() || `mixdogd ctl stop exited ${code}`)
      );
    } catch (error) {
      done('refused', error instanceof Error ? error.message : String(error));
    }
  });
}

/** The earlier version's (1.4) daemon speaks session protocol 1 and takes a replacement request from a build whose API revision is
 *  past its own (1.4.5: 6; 1.4.5 `session-wire.mjs`, `session-transport/routes.mjs` `upgrade`). */
const LEGACY_SESSION_PROTOCOL = 1;
const LEGACY_REPLACEMENT_REVISION = 7;

/** What the earlier version's daemon answered: `accepted` when it agreed to close once its running work has ended. */
export interface LegacyAnswer {
  readonly accepted: boolean;
  readonly status: number | null;
  readonly error: string | null;
}

async function legacyRequest(
  endpoint: { sessionPort: number | null; token: string | null },
  path: '/upgrade' | '/stop',
  body: Record<string, unknown>,
  fetchImpl: typeof fetch
): Promise<{ status: number | null; body: Record<string, unknown> | null; error: string | null }> {
  if (!endpoint.sessionPort || !endpoint.token) {
    return { status: null, body: null, error: 'the earlier Mixdog published no endpoint to ask' };
  }
  try {
    const response = await fetchImpl(`http://127.0.0.1:${endpoint.sessionPort}${path}`, {
      method: 'POST',
      headers: { 'X-Mixdog-Daemon-Token': endpoint.token, 'Content-Type': 'application/json' },
      body: JSON.stringify(body),
      signal: AbortSignal.timeout(CORE_PING_TIMEOUT_MS),
    });
    const answer = (await response.json().catch(() => null)) as Record<string, unknown> | null;
    const error = response.ok ? null : String(answer?.error ?? `HTTP ${response.status}`);
    return { status: response.status, body: answer, error };
  } catch (error) {
    return { status: null, body: null, error: error instanceof Error ? error.message : String(error) };
  }
}

/** Asks the earlier version's daemon the file names to step aside for this build, as every newer 1.4 build did: not forced, so it
 *  closes (its clients told it drains) once its running turns and calls have ended, and it runs its own teardown. */
export async function retireLegacyDaemon(
  discovery: { sessionPort: number | null; token: string | null },
  { version, fetchImpl = fetch }: { version: string; fetchImpl?: typeof fetch }
): Promise<LegacyAnswer> {
  const { status, body, error } = await legacyRequest(
    discovery,
    '/upgrade',
    { protocol: LEGACY_SESSION_PROTOCOL, revision: LEGACY_REPLACEMENT_REVISION, version, force: false },
    fetchImpl
  );
  return { accepted: body?.accepted === true, status, error };
}

/** The process a start is blocked on, as the launcher named it (`coreBlocked`, ensure-core.mjs). */
export interface CoreBlock {
  readonly pid: number | null;
  readonly kind: string;
  readonly image: string | null;
  readonly commandLine: string | null;
  readonly releasable: boolean;
  readonly legacy: boolean;
  readonly retire: Pick<LegacyAnswer, 'accepted' | 'error'> | null;
}

/** How the launcher can act on the block (`coreBlockedAccess`): the blocked core's control listener, the earlier daemon's endpoint. */
export interface CoreBlockAccess {
  readonly core: { controlPort: number; token: string } | null;
  readonly legacy: { port: number; token: string } | null;
}

/** The person's way past a block. An owner the core could not prove (`undecidable`) is released through the core's own decision
 *  (`/mgmt/release`, journaled by the core); the earlier version's daemon is stopped through its own forced stop, which ends its
 *  running work and runs its teardown; one that cannot be asked is ended with its process tree. The blocked core waits on the OS's
 *  word that the process has gone and then starts by itself. */
export async function resolveCoreBlock(
  block: CoreBlock,
  access: CoreBlockAccess,
  {
    fetchImpl = fetch,
    endProcess = (pid: number) => forceEndCore({ pid, exitCode: null, signalCode: null, once: () => undefined }),
  }: { fetchImpl?: typeof fetch; endProcess?: (pid: number) => boolean | Promise<boolean> } = {}
): Promise<void> {
  if (block.pid === null) throw new Error('The blocking process is not known.');
  if (block.releasable) {
    if (!access.core) throw new Error('The blocked core cannot be reached to release the process.');
    const base = `http://127.0.0.1:${access.core.controlPort}/mgmt`;
    const headers = { authorization: `Bearer ${access.core.token}`, 'Content-Type': 'application/json' };
    const asked = await fetchImpl(`${base}/status`, { headers, signal: AbortSignal.timeout(CORE_PING_TIMEOUT_MS) });
    if (!asked.ok) throw new Error(`The blocked core did not say what it waits on (HTTP ${asked.status}).`);
    const status = (await asked.json()) as { blocked?: { pid?: number; confirmToken?: string } | null };
    const confirmToken = status.blocked?.pid === block.pid ? status.blocked.confirmToken : undefined;
    if (!confirmToken) throw new Error(`The core is no longer blocked on process ${block.pid}.`);
    const released = await fetchImpl(`${base}/release`, {
      method: 'POST',
      headers,
      body: JSON.stringify({ pid: block.pid, confirmToken }),
      signal: AbortSignal.timeout(CORE_PING_TIMEOUT_MS),
    });
    if (!released.ok) throw new Error(`The core refused to release process ${block.pid} (HTTP ${released.status}).`);
    return;
  }
  if (access.legacy) {
    const { error } = await legacyRequest(
      { sessionPort: access.legacy.port, token: access.legacy.token },
      '/stop',
      { force: true },
      fetchImpl
    );
    if (!error) return;
  }
  if (!(await endProcess(block.pid))) throw new Error(`Process ${block.pid} could not be ended.`);
}

export function resolveLocalCore({
  runtimeRoot,
  bin,
  env,
  environmentReady,
  ensure = ensureCore,
  onLaunched,
  onAttached,
  desktopConfirmationPipe = false,
  reports,
  spawnImpl = spawn,
  beginCapture,
  launches,
  retireLegacy,
  quitting = () => false,
  readDiscovery = () => readCoreState(runtimeRoot),
  now = Date.now,
  sleep = (ms) => new Promise((done) => setTimeout(done, ms)),
}: {
  runtimeRoot: string;
  /** The binary to start, or how to choose it at each launch ([`coreLaunchPath`]): chosen once at the app's start, a
   *  link that could not be made then (the replaced core still running under the old name during a deploy) kept the
   *  core on `mixdogd.exe`, out of the app's group in Task Manager, for as long as the app ran. */
  bin: string | (() => string);
  /** The core's environment, read at spawn (after `environmentReady`). */
  env?: () => NodeJS.ProcessEnv;
  /** Settles once this process's environment is final: the core inherits it at spawn. */
  environmentReady(): Promise<unknown>;
  /** The attach-or-start routine; tests pass their own. */
  ensure?: typeof ensureCore;
  /** Told the core process this app started, each time it starts one (`coreExit` waits on it at quit). */
  onLaunched?: (child: ChildProcess) => void;
  /** Told the pid of a serving core this app did not start, each time an attempt attaches to one, before the attempt
   *  returns (core-handoff.ts: the core the app before it released). */
  onAttached?: (pid: number) => Promise<void> | void;
  desktopConfirmationPipe?: boolean;
  /** What this call reports while it waits for the core, as one launch attempt: the rebuild's progress, and how it ended. */
  reports?: { attempt(): LaunchAttempt; confirmed(): BootFailure | null; retries?(): number };
  /** The spawn of a launch; tests pass their own. */
  spawnImpl?: typeof spawn;
  /** Where a launch keeps the core's stderr and exit record (`<data>/daemon-crash`); tests pass their own. */
  beginCapture?: NonNullable<Parameters<typeof launchCore>[0]>['beginCapture'];
  /** Whether this app may launch a core now (`coreLaunches` of updater-core.ts): asked right before every spawn. */
  launches?: { assertOpen(): void };
  /** Asks the earlier version's daemon the file names to step aside ([`retireLegacyDaemon`]). */
  retireLegacy?: (discovery: CoreState) => Promise<LegacyAnswer>;
  /** A quit is under way: no core is started from then on, by an attempt that waited out the relaunch delay included. */
  quitting?: () => boolean;
  /** The discovery file; tests pass their own. */
  readDiscovery?: () => Promise<CoreState>;
  /** The clock and the wait of the relaunch delay; tests pass their own. */
  now?: () => number;
  sleep?: (ms: number) => Promise<unknown>;
}): () => Promise<WsEndpoint> {
  /** The core this app started last, and when an attempt first saw it serve: every attempt that would start one while it still runs
   *  (the main link's and each window's, concurrent at a start) waits on it instead. A second process would only find the first
   *  one's lock and yield. */
  let live: { child: ChildProcess; capture: ReturnType<typeof launchCore>; servedAt: number | null } | null = null;
  /** The cores of this app that ended in a row (counted again from one that served CORE_RELAUNCH_STABLE_MS), and when the next may start. */
  let exits = 0;
  let nextLaunchAt = 0;
  /** The wait for `nextLaunchAt`: every attempt that would start a core meanwhile shares it, and once it has run its deadline is met. */
  let pause: { until: number; over: boolean; done: Promise<unknown> } | null = null;
  /** The person's Try again choices already followed. */
  let retriesSeen = reports?.retries?.() ?? 0;
  /** A Try again belongs to the recovery it asked for (the launch it allows, or the blocked core that goes on): it clears the exits
   *  counted before it, never one that comes after. */
  const followRetries = (): void => {
    const retries = reports?.retries?.() ?? 0;
    if (retries === retriesSeen) return;
    retriesSeen = retries;
    exits = 0;
    nextLaunchAt = 0;
  };
  // A child that never started (no pid) is not one to wait on.
  const running = (child: ChildProcess): boolean =>
    child.pid !== undefined && child.exitCode === null && child.signalCode === null;
  const ended = (child: ChildProcess): void => {
    followRetries();
    const servedAt = live?.child === child ? live.servedAt : null;
    const at = now();
    exits = servedAt !== null && at - servedAt >= CORE_RELAUNCH_STABLE_MS ? 1 : exits + 1;
    nextLaunchAt = at + coreRelaunchDelayMs(exits);
  };
  // A start that is confirmed not to succeed is not tried again until the user asks, for an attempt already waiting on the core too:
  // it attaches to a core that serves (or is booting), and never starts one.
  const refuseConfirmed = (): void => {
    const confirmedNow = reports?.confirmed();
    if (confirmedNow) throw Object.assign(new Error(confirmedNow.message), { coreLaunchFailed: confirmedNow });
  };
  /** What an attempt waits out before it reads the file, after a core of this app ended (null when nothing): the attach-or-start
   *  that follows then judges what the file names at the end of the wait, a core another launcher brought up meanwhile included. */
  const relaunchPause = (): Promise<unknown> | null => {
    if ((live && running(live.child)) || reports?.confirmed()) return null;
    followRetries();
    const wait = nextLaunchAt - now();
    if (wait <= 0) return null;
    if (pause?.until !== nextLaunchAt) {
      const own = { until: nextLaunchAt, over: false, done: Promise.resolve() as Promise<unknown> };
      own.done = sleep(wait).then(() => {
        own.over = true;
      });
      pause = own;
    }
    return pause.over ? null : pause.done;
  };
  const launch = (): ReturnType<typeof launchCore> => {
    if (live && running(live.child)) return live.capture;
    // The quit stops the core it finds running: one started after that would outlive the app's wait for it.
    if (quitting()) throw new Error('The app is quitting: no core is started.');
    refuseConfirmed();
    launches?.assertOpen();
    // A read made before a core of this app ended (another attempt's, in flight across the exit) is not one to start a core on:
    // the attempt waits out the delay and reads the file again.
    if (relaunchPause()) throw new RelaunchDeferred();
    let started = null as ChildProcess | null;
    // The app owns its core: its quit stops it (`requestCoreStop`). On Windows an ordinary child joins the job object
    // Node's spawn puts its children in, which ends them with the app process at once, so a planned relaunch could never
    // leave it running for the next app (core-handoff.ts): there it is started outside that job and ends with this
    // process by its own watch of it (`--owner-stdin`), unless this app handed it off.
    const endsWithThisApp = process.platform === 'win32';
    const capture = launchCore({
      bin: typeof bin === 'function' ? bin() : bin,
      detached: endsWithThisApp,
      ownerStdin: endsWithThisApp,
      desktopConfirmationPipe,
      // The root this app selected and watches (it may be the live legacy tmp/mixdog): the core would otherwise default to tmp/mixdog-<uid>.
      env: { ...(env ? env() : process.env), MIXDOG_RUNTIME_ROOT: runtimeRoot },
      spawnImpl: ((...args: Parameters<typeof spawn>) => {
        const child = spawnImpl(...args);
        started = child;
        child.once('exit', () => ended(child));
        onLaunched?.(child);
        return child;
      }) as typeof spawn,
      ...(beginCapture ? { beginCapture } : {}),
    });
    // The spawn runs inside the launch's promise executor, so the child is known here.
    if (started) live = { child: started, capture, servedAt: null };
    return capture;
  };
  // One fact for every attempt (the main link's and each window's): the earlier daemon is asked once, and an attempt that sees only
  // the core blocked on it waits with the others, or acts on it through its own endpoint.
  const retirement = legacyRetirement(retireLegacy && ((discovery) => retireLegacy(discovery as CoreState)));
  return async () => {
    await environmentReady();
    const attempt = reports?.attempt();
    let served: { pid?: number | null };
    try {
      for (;;) {
        await relaunchPause();
        try {
          served = await ensure({
            readDiscovery,
            launch,
            readyTimeoutMs: Number(process.env.MIXDOG_DAEMON_READY_TIMEOUT_MS) || DESKTOP_CORE_READY_TIMEOUT_MS,
            ...(attempt ? { onProgress: attempt.progress } : {}),
            retirement,
          });
          break;
        } catch (error) {
          if (!(error instanceof RelaunchDeferred)) throw error;
        }
      }
    } catch (error) {
      throw attempt ? attempt.failed(error) : error;
    }
    // Service is credited to the core this app started only when it is the process that serves.
    if (live && running(live.child) && served.pid === live.child.pid) live.servedAt ??= now();
    else if (typeof served.pid === 'number') await onAttached?.(served.pid);
    attempt?.succeeded();
    return readLocalDiscovery(runtimeRoot);
  };
}
