import {
  approvalSurface,
  desktopSessionState,
  sessionReducer,
} from '../../../../../packages/protocol-client/src/index.ts';
import {
  ACTION_OVERRIDES,
  OVERRIDE_THREAD_SOURCE,
} from '../../../../../packages/protocol-client/src/actions/action-overrides.mjs';
import { resolveAction } from '../../../../../packages/protocol-client/src/actions/action-route.mjs';
import { METHOD_ARGS } from '../../../../../packages/protocol-client/src/actions/method-args.generated.mjs';
import type {
  DesktopCapability,
  DesktopCapabilityReadRequest,
  DesktopCapabilityReadResult,
  DesktopCapabilityResult,
  DesktopShellJobOutput,
  DesktopShellStopResult,
  SessionSnapshot,
} from '../contract';
import type { DesktopSectionsSnapshot } from '../contract-sections';
import { remoteSessionIdOf, withRemoteSession } from '../blank-snapshot';
import { isOutcomeUnknown } from '../outcome-unknown';
import { SCHEDULE_RENAME_UNCERTAIN } from '../schedule-error-codes';
import { normalizeSessionTitle } from '../session-title.mjs';
import { isSessionId } from '../desktop-state';
import { coreErrorForWindow } from './core-error';

/** The session id a call names; throws when it is not a session id. Kept here because the harness loads this file with
 *  Node's strip-only mode, which cannot take a module that uses TypeScript parameter properties. */
const sessionIdOf = (value: unknown): string => {
  const id = String(value || '');
  if (!isSessionId(id)) throw new TypeError('session id is invalid.');
  return id;
};

/** What the lane needs from the desktop's protocol connection (`ProtocolConnection` of main/protocol/connection.ts), declared
 *  here so the shared lane imports nothing from main. */
export interface CapabilityProtocol {
  call(method: string, params: unknown): Promise<unknown>;
  snapshot(): DesktopSectionsSnapshot;
  noteUserInput(at: number): void;
  noteDraftProviders(providers: readonly string[]): void;
  respond(
    id: string | number,
    answer:
      | { readonly result: unknown }
      | { readonly error: { readonly code: number; readonly message: string; readonly data?: unknown } }
  ): void;
  pendingServerRequests(): ReadonlyArray<{
    readonly id: string | number;
    readonly method: string;
    readonly params: unknown;
  }>;
  /** The client open now (null while none is), as the connection wrappers expose it. The library holds a control thread its
   *  client started (`threadSubscription(id).held`) and subscribes it again after every redial, so the lane keeps the thread's id
   *  for as long as the current client holds it; a replaced client does not hold it. */
  client?(): object | null;
}

export interface CapabilityRoute {
  method: string;
  params: Record<string, unknown>;
}

type Override = (args: readonly unknown[], ctx: { threadId?: string }) => CapabilityRoute;

const defined = (params: Record<string, unknown>, threadId: string | undefined): Record<string, unknown> =>
  Object.fromEntries(Object.entries({ threadId, ...params }).filter(([, value]) => value !== undefined));

// Actions whose Rust op exists under another namespace or name than `<namespace>/<action>` (operations_map.json:
// `getBotOrder`/`setBotOrder` → `config/*`, `setAgentRoute` → `route/set{agentId, route}`) and that the TUI lacks, plus the
// seven the gap analysis closed (desktop-gaps-1: queue edits, review reads, `setModel`).
export const DESKTOP_OVERRIDES: Readonly<Record<string, Override>> = {
  getBotOrder: (_args, { threadId }) => ({ method: 'config/getBotOrder', params: defined({}, threadId) }),
  setBotOrder: ([order], { threadId }) => ({ method: 'config/setBotOrder', params: defined({ order }, threadId) }),
  setAgentRoute: ([agentId, route], { threadId }) => ({
    method: 'route/set',
    params: defined({ agentId, route }, threadId),
  }),
  restoreQueued: ([currentText, selectedId], { threadId }) => ({
    method: 'thread/queue/delete',
    params: defined({ queuedId: selectedId, currentText, restore: true }, threadId),
  }),
  prioritizeQueued: ([queuedId, expectedTurnId], { threadId }) => ({
    method: 'turn/steer',
    params: defined({ queuedId, expectedTurnId }, threadId),
  }),
  getSessionReviewDiff: (_args, { threadId }) => ({
    method: 'review/diff/get',
    params: defined({ scope: 'session' }, threadId),
  }),
  getSessionReviewFilePatch: ([file, oldPath], { threadId }) => ({
    method: 'review/diff/get',
    params: defined({ scope: 'session', path: file, oldPath }, threadId),
  }),
  // `refresh`/`poll` are dropped: the core's review read has no such options.
  getTurnReviewDiff: ([options], { threadId }) => {
    const { summary, known } = (options ?? {}) as { summary?: unknown; known?: unknown };
    return {
      method: 'review/diff/get',
      params: defined({ scope: 'turn', summary: summary === true ? true : undefined, known }, threadId),
    };
  },
  getTurnReviewFilePatch: ([file], { threadId }) => ({
    method: 'review/diff/get',
    params: defined({ scope: 'turn', path: file }, threadId),
  }),
  getTurnChanges: ([options], { threadId }) => {
    const { checkpointId, patch, file } = (options ?? {}) as {
      checkpointId?: unknown;
      patch?: unknown;
      file?: unknown;
    };
    return {
      method: 'review/diff/get',
      params: defined({ scope: 'turn', checkpointId, patch, path: file }, threadId),
    };
  },
  setModel: ([model], { threadId }) => ({ method: 'route/set', params: defined({ route: { model } }, threadId) }),
  // `clear(options)` rebuilds the prompt of the emptied session only for `rebuildPrompt === true`; its other options
  // (`archiveAs`, `recoverAgent`) are the TUI's.
  clear: ([options], { threadId }) => ({
    method: 'thread/clear',
    params: defined(
      {
        rebuildPrompt:
          (options as { rebuildPrompt?: unknown } | null | undefined)?.rebuildPrompt === true ? true : undefined,
      },
      threadId
    ),
  }),
  // /doctor judges the conversation that asked; one that names none (Settings) judges the default route, never the
  // control thread's.
  runDoctor: ([options], { threadId }) => ({ method: 'diagnostics/runDoctor', params: defined({ options }, threadId) }),
};

/** Where each desktop override's thread comes from (see `OVERRIDE_THREAD_SOURCE`): the call's session, or for
 *  `session-if-named` the call's session when it names one and no thread otherwise. */
export const DESKTOP_OVERRIDE_THREAD_SOURCE: Readonly<Record<string, string>> = {
  getBotOrder: 'session',
  setBotOrder: 'session',
  setAgentRoute: 'session',
  restoreQueued: 'session',
  prioritizeQueued: 'session',
  getSessionReviewDiff: 'session',
  getSessionReviewFilePatch: 'session',
  getTurnReviewDiff: 'session',
  getTurnReviewFilePatch: 'session',
  getTurnChanges: 'session',
  setModel: 'session',
  clear: 'session',
  runDoctor: 'session-if-named',
};
/** The core request for `capability(...args)` issued by the surface that paints `sessionId` (none = control session).
 *  An action with no Rust op is refused here, before anything is sent: `unknownMethod`. */
export function routeCapability(capability: string, args: readonly unknown[], sessionId?: string): CapabilityRoute {
  const ctx = sessionId ? { threadId: sessionId } : {};
  const override = DESKTOP_OVERRIDES[capability];
  return override ? override(args, ctx) : resolveAction(capability, args, ctx);
}

export interface CapabilityLane {
  invoke<T = unknown>(
    capability: DesktopCapability | 'setFast',
    args: unknown[] | undefined,
    sessionId: string | undefined
  ): Promise<DesktopCapabilityResult<T>>;
  /** `invoke` without the read of the session's state that follows it, for a caller that uses the value alone. */
  invokeValue<T = unknown>(
    capability: DesktopCapability | 'setFast',
    args: unknown[] | undefined,
    sessionId: string | undefined
  ): Promise<{ value: T }>;
  read(requests: ReadonlyArray<DesktopCapabilityReadRequest>): Promise<DesktopCapabilityReadResult[]>;
  /** `SessionHostLifecycle.renameSession` on a core connection: the host's own checks, then `thread/name/set`. */
  renameSession(sessionId: string, title: string): Promise<void>;
  /** The DesktopService session methods a core connection serves itself (protocol.md §12.3).
   *  `setSessionFavorite`/`setSessionProject` are `thread/metadata/update` (the metadata lives on the thread, SPEC.md metadata
   *  row), `setSessionArchived` is `thread/archive`/`thread/unarchive` (the core cascades over sub-agent sessions). */
  setSessionFavorite(sessionId: string, favorite: boolean): Promise<void>;
  setSessionProject(sessionId: string, projectPath: string): Promise<void>;
  setSessionArchived(sessionId: string, archived: boolean): Promise<void>;
  /** `thread/delete`. A session the core does not have is a no-op, as in Node (`deleteSessionLocked`: deleting a missing session is
   *  never an error surfaced to the UI); the harness case `deleteSession-missing` records Node ok / Rust `threadNotFound`. */
  deleteSession(sessionId: string): Promise<void>;
  /** `thread/backgroundTerminals/terminate` | `release`, answered as the host did: a failed call is `{stopped|released: false, error}`. */
  stopShellJob(sessionId: string, taskId: string): Promise<DesktopShellStopResult>;
  releaseShellJob(sessionId: string, taskId: string): Promise<{ released: boolean; error?: string }>;
  /** `thread/backgroundTerminals/output`: reads visible combined output from `offset` with optional long-poll `waitMs`. */
  readShellJobOutput(
    sessionId: string,
    taskId: string,
    offset?: number,
    waitMs?: number
  ): Promise<DesktopShellJobOutput>;
  /** The config key `quotaAutoResume` (desktop-services.md A2/D1): read from the `config` section, written with
   *  `config/value/write`; on unless it is `false`. */
  getQuotaAutoResume(): Promise<boolean>;
  setQuotaAutoResume(enabled: boolean): Promise<boolean>;
  /** `resolveToolApprovalForSession`: `thread/approval/answer` on the `item/*` server request the card of `sessionId` shows (the
   *  card's `id` is the request id). The core stamps the device itself, so the decision's `device` is not sent. `false` when the
   *  core is no longer asking for that id or another decision resolved it first, as Node answered a settled approval. */
  resolveToolApproval(sessionId: string, id: string, decision: Record<string, unknown>): Promise<boolean>;
}

/** The capabilities that name their session as an argument and that Node answers, for a session that is not there, with
 *  `session is not the active session` (`session-api/lifecycle.mjs`, `quota-resume.mjs` `requireAddressed`); the core
 *  answers `threadNotFound`. */
const ADDRESSED_SESSION_CAPABILITIES: ReadonlySet<string> = new Set([
  'continueSessionInModel',
  'scheduleQuotaResume',
  'cancelQuotaResume',
]);

/** Capabilities whose callers use only `value` (never a session snapshot), so
 *  reading the control thread's state afterwards would be pure wasted work. */
export const VALUE_ONLY_CAPABILITIES: ReadonlySet<string> = new Set([
  'resizeImage',
  'stageAttachmentOriginal',
  'runDoctor',
  'getProjectUndoSnapshots',
  'clearProjectUndoSnapshots',
]);

const hasRpcReason = (error: unknown, ...reasons: string[]): boolean => {
  const detail = (error as { detail?: { kind?: unknown; data?: { reason?: unknown } } } | null)?.detail;
  return detail?.kind === 'rpc' && typeof detail.data?.reason === 'string' && reasons.includes(detail.data.reason);
};

const isThreadNotFound = (error: unknown): boolean => hasRpcReason(error, 'threadNotFound');

/** Whether a `saveSchedule` entry renames its schedule: it does when `newName`, trimmed, is not empty and is not the
 *  trimmed `name`. */
const renamesSchedule = (entry: unknown): boolean => {
  const { name, newName } = (entry ?? {}) as { name?: unknown; newName?: unknown };
  const to = newName == null ? '' : String(newName).trim();
  return to !== '' && to !== String(name || '').trim();
};

/** The error raised by a schedule rename when the call to the scheduler went unanswered, so the rename may or may not
 *  have happened. */
const scheduleRenameUncertain = (cause: string): Error =>
  Object.assign(
    new Error(
      `The rename may or may not have applied (the scheduler did not answer: ${cause}). Check the schedule list.`
    ),
    {
      code: SCHEDULE_RENAME_UNCERTAIN,
    }
  );

/** Whether `capability(...args)` addresses the call's own session, from declared metadata: `METHOD_ARGS` `thread` for an
 *  ordinary mapping, the override's declared source otherwise. Node sends a call naming no session to the control session,
 *  so such a call is addressed to the control thread. An op with no thread, or whose thread is an argument
 *  (`deleteSession(sessionId)`, `inheritFrom(sourceId)`), is left as it is; `retryFailedTurn` takes the session only when
 *  its argument is left out. An action with no op throws. */
const usesCallSession = (capability: string, args: readonly unknown[]): boolean => {
  const { method } = routeCapability(capability, args);
  let source: string | undefined;
  if (Object.hasOwn(DESKTOP_OVERRIDES, capability)) source = DESKTOP_OVERRIDE_THREAD_SOURCE[capability];
  else if (Object.hasOwn(ACTION_OVERRIDES, capability)) source = OVERRIDE_THREAD_SOURCE[capability];
  else source = METHOD_ARGS[method]?.thread ? 'session' : 'none';
  if (source === undefined) throw new Error(`capability ${capability} declares no thread source`);
  return source === 'session' || (source === 'argument-else-session' && !args[0]);
};
const failureMessage = (error: unknown): string => {
  const shown = coreErrorForWindow(error);
  return shown instanceof Error ? shown.message : String(shown);
};

const startedThreadId = (started: unknown): string => {
  const id = (started as { thread?: { id?: unknown } } | null)?.thread?.id;
  if (typeof id !== 'string' || !id) throw new Error('The core did not start a control thread.');
  return id;
};

type CoreRequest = (method: string, params: unknown) => Promise<unknown>;

type HeldClient = {
  threadSubscription?(threadId: string): { readonly held: boolean };
  whenHeldSettled?(threadId: string): Promise<void>;
};

/** The control thread's id, settled before any capability names it: the client's resume of it after a redial has ended and the
 *  current client holds it. One it does not hold is not named; a new one is started and that one is named. */
const createControlThread = (request: CoreRequest, protocol: CapabilityProtocol) => {
  let control: Promise<string> | null = null;
  const heldClient = (): HeldClient | null | undefined => protocol.client?.() as HeldClient | null | undefined;
  return async (): Promise<string> => {
    for (;;) {
      if (!control) {
        const mine = request('thread/start', { kind: 'control' }).then(startedThreadId);
        control = mine;
        // A failed start is tried again by the next call; this one still rejects to its caller.
        mine.catch(() => {
          if (control === mine) control = null;
        });
      }
      const mine = control;
      const id = await mine;
      // A client closed or replaced while waiting is answered by the check below, against the client current then; a wait past
      // the call's bound is the call's failure.
      await heldClient()
        ?.whenHeldSettled?.(id)
        .catch((error: unknown) => {
          if ((error as { detail?: { kind?: string } } | null)?.detail?.kind === 'requestTimeout') throw error;
        });
      if (heldClient()?.threadSubscription?.(id).held ?? true) return id;
      if (control === mine) control = null;
    }
  };
};

const callCapability = async (
  request: CoreRequest,
  protocol: CapabilityProtocol,
  capability: string,
  args: readonly unknown[],
  sessionId?: string
): Promise<unknown> => {
  // `noteUserInput(at)` is the `client/activity {at}` notification (rate-limited by the connection), not a request, and answers
  // `{ ok: true }`.
  if (capability === 'noteUserInput') {
    protocol.noteUserInput(args[0] as number);
    return { ok: true };
  }
  if (capability === 'noteDraftProviders') {
    protocol.noteDraftProviders(args[0] as readonly string[]);
    return { ok: true };
  }
  // A call without a session reaches here only with its control thread (`send`); one whose op has no thread names none.
  const thread = sessionId;
  // `retryFailedTurn(sessionId, turnKey)` names its thread as its first argument; left out, it is the one addressed.
  const named = capability === 'retryFailedTurn' && !args[0] ? [thread, ...args.slice(1)] : args;
  const { method, params } = routeCapability(capability, named, thread);
  // `inheritFrom` answers the heir, its source, the messages carried and its route.
  if (capability === 'inheritFrom') {
    // The core answers a source thread it does not have with `threadNotFound`; the caller gets its own text.
    const forked = (await request(method, params).catch((error: unknown) => {
      throw isThreadNotFound(error) ? new Error(`inheritFrom: session ${String(args[0]).trim()} was not found`) : error;
    })) as { thread: { id: string }; messages: number; provider: unknown; model: unknown };
    return {
      sessionId: forked.thread.id,
      sourceSessionId: args[0],
      messages: forked.messages,
      provider: forked.provider,
      model: forked.model,
    };
  }
  // The core answers these route ops with the route object / normalized mode; the capability answers
  // the effort in force, nothing, and `true`.
  if (capability === 'setEffort') {
    const route = ((await request(method, params)) ?? {}) as {
      effectiveEffort?: unknown;
      effort?: unknown;
      preset?: { effort?: unknown } | null;
    };
    return route.effectiveEffort || route.effort || route.preset?.effort || 'auto';
  }
  if (capability === 'setToolMode') {
    await request(method, params);
    return undefined;
  }
  if (capability === 'setModel') {
    await request(method, params);
    return true;
  }
  // `rewindToItem` (`intake/rewind.mjs`) answers `null`, never an error, for an item that is not a rewindable prompt and for a
  // session that is busy; the core refuses those as `itemNotFound` / `preconditionFailed`.
  if (capability === 'rewindToItem') {
    return request(method, params).catch((error: unknown) => {
      if (hasRpcReason(error, 'itemNotFound', 'preconditionFailed')) return null;
      throw error;
    });
  }
  // A rename whose op was sent and whose outcome the reconciliation could not learn (the connection cut after sending and
  // `op/status` failing, or the op record gone): the user is told, as Node told them when its scheduler did not answer,
  // that the rename may or may not have applied.
  if (capability === 'saveSchedule' && renamesSchedule(args[0])) {
    return request(method, params).catch((error: unknown) => {
      throw isOutcomeUnknown(error) ? scheduleRenameUncertain((error as Error).message) : error;
    });
  }
  if (!ADDRESSED_SESSION_CAPABILITIES.has(capability)) return request(method, params);
  return request(method, params).catch((error: unknown) => {
    throw isThreadNotFound(error) ? new Error('session is not the active session') : error;
  });
};

/** Every call is a core request. A reply carries the state of the addressed thread, read from the core when it arrives
 *  (`thread/read` folded by `sessionReducer`/`desktopSessionState`); nothing is held between calls. */
export function createCapabilityLane({ protocol }: { protocol: CapabilityProtocol }): CapabilityLane {
  const request = (method: string, params: unknown): Promise<unknown> =>
    protocol.call(method, params).catch((error: unknown) => {
      throw coreErrorForWindow(error);
    });
  const pendingApprovals = (): readonly unknown[] => protocol.pendingServerRequests();
  const controlThread = createControlThread(request, protocol);
  /** A call of the control session (`invokeControlResult`, session-host-transport.ts): it names a control thread the client holds,
   *  whatever happened to the socket since the thread was started; one that fails is that call's failure and nothing more. */
  const send = async (capability: string, args: readonly unknown[], sessionId?: string): Promise<unknown> => {
    if (
      sessionId ||
      capability === 'noteUserInput' ||
      capability === 'noteDraftProviders' ||
      !usesCallSession(capability, args)
    )
      return callCapability(request, protocol, capability, args, sessionId);
    return callCapability(request, protocol, capability, args, await controlThread());
  };
  const stateOf = async (threadId: string): Promise<SessionSnapshot> => {
    const read = await request('thread/read', { threadId, window: { none: true } });
    const { entries } = protocol.snapshot();
    const hostShellJobs = entries.find((entry) => entry.section === 'hostShellJobs')?.value;
    const remoteSession = entries.find(
      (entry) => entry.section === 'hostState' && entry.key === 'remoteSession'
    )?.value;
    // Every session snapshot answered is stamped with the remote channel's session.
    return withRemoteSession(
      desktopSessionState(
        sessionReducer.initial(read as Parameters<typeof sessionReducer.initial>[0]),
        pendingApprovals() as Parameters<typeof desktopSessionState>[1],
        hostShellJobs as Parameters<typeof desktopSessionState>[2]
      ),
      remoteSessionIdOf(remoteSession)
    ) as unknown as SessionSnapshot;
  };
  async function invokeCapability<T>(
    capability: DesktopCapability | 'setFast',
    args: unknown[],
    sessionId: string | undefined,
    withState: true
  ): Promise<DesktopCapabilityResult<T>>;
  async function invokeCapability<T>(
    capability: DesktopCapability | 'setFast',
    args: unknown[],
    sessionId: string | undefined,
    withState: false
  ): Promise<{ value: T }>;
  async function invokeCapability<T>(
    capability: DesktopCapability | 'setFast',
    args: unknown[],
    sessionId: string | undefined,
    withState: boolean
  ): Promise<{ value: T } | DesktopCapabilityResult<T>> {
    try {
      const value = (await send(capability, args, sessionId)) as T;
      return withState && !VALUE_ONLY_CAPABILITIES.has(capability)
        ? { value, snapshot: await stateOf(sessionId ?? (await controlThread())) }
        : { value };
    } catch (error) {
      // Node sent a call naming its session to that session (`session-host-lifecycle.ts` `invokeCapability` -> the daemon's
      // `session-action.mjs`), which answers a session it does not have with its own text; the core answers `threadNotFound`.
      throw sessionId && isThreadNotFound(error) ? new Error(`session ${sessionId} is not available`) : error;
    }
  }
  return {
    invoke: <T>(capability: DesktopCapability | 'setFast', args: unknown[] = [], sessionId?: string) =>
      invokeCapability<T>(capability, args, sessionId, true),
    invokeValue: <T>(capability: DesktopCapability | 'setFast', args: unknown[] = [], sessionId?: string) =>
      invokeCapability<T>(capability, args, sessionId, false),
    async setSessionFavorite(sessionId, favorite) {
      await request('thread/metadata/update', { threadId: sessionIdOf(sessionId), favorite });
    },
    async setSessionProject(sessionId, projectPath) {
      await request('thread/metadata/update', { threadId: sessionIdOf(sessionId), projectPath });
    },
    async setSessionArchived(sessionId, archived) {
      await request(archived ? 'thread/archive' : 'thread/unarchive', { threadId: sessionIdOf(sessionId) });
    },
    async deleteSession(sessionId) {
      try {
        await request('thread/delete', { threadId: sessionIdOf(sessionId) });
      } catch (error) {
        if (isThreadNotFound(error)) return;
        throw error;
      }
    },
    async stopShellJob(sessionId, taskId) {
      const id = sessionIdOf(sessionId);
      try {
        const result = ((await send('stopShellJob', [taskId], id)) ?? {}) as {
          stopped?: unknown;
          unconfirmed?: unknown;
          finished?: unknown;
          error?: unknown;
        };
        if (result.stopped === true) return { stopped: true };
        return {
          stopped: false,
          ...(result.unconfirmed === true ? { unconfirmed: true } : {}),
          ...(result.finished === true ? { finished: true } : {}),
          error: typeof result.error === 'string' && result.error ? result.error : 'The job was not stopped.',
        };
      } catch (error) {
        return { stopped: false, error: failureMessage(error) };
      }
    },
    async releaseShellJob(sessionId, taskId) {
      const id = sessionIdOf(sessionId);
      try {
        const result = ((await send('releaseShellJob', [taskId], id)) ?? {}) as { released?: unknown; error?: unknown };
        if (result.released === true) return { released: true };
        return {
          released: false,
          error: typeof result.error === 'string' && result.error ? result.error : 'The job was not released.',
        };
      } catch (error) {
        return { released: false, error: failureMessage(error) };
      }
    },
    async readShellJobOutput(sessionId, taskId, offset, waitMs) {
      const id = sessionIdOf(sessionId);
      const at = typeof offset === 'number' && Number.isFinite(offset) && offset >= 0 ? Math.floor(offset) : undefined;
      const params: Record<string, unknown> = { threadId: id, taskId };
      if (at !== undefined) params.offset = at;
      if (typeof waitMs === 'number' && Number.isFinite(waitMs) && waitMs > 0) params.waitMs = Math.floor(waitMs);
      try {
        const result = ((await request('thread/backgroundTerminals/output', params)) ?? {}) as Record<string, unknown>;
        return {
          found: result.found === true,
          running: result.running === true,
          status: typeof result.status === 'string' ? result.status : '',
          exitCode: typeof result.exitCode === 'number' ? result.exitCode : null,
          text: typeof result.text === 'string' ? result.text : '',
          offset: typeof result.offset === 'number' ? result.offset : 0,
          nextOffset: typeof result.nextOffset === 'number' ? result.nextOffset : 0,
          truncated: result.truncated === true,
        };
      } catch (error) {
        const fallbackOffset = at ?? 0;
        return {
          found: false,
          running: false,
          status: '',
          exitCode: null,
          text: '',
          offset: fallbackOffset,
          nextOffset: fallbackOffset,
          truncated: false,
          error: failureMessage(error),
        };
      }
    },
    async resolveToolApproval(sessionId, id, decision) {
      // The card shows the core's card id (room_approval.rs `card_id`, derived from the request id), not the request's own.
      const asked = pendingApprovals().find((candidate) => {
        const { id: requestId, params } = candidate as {
          id: string | number;
          params?: { threadId?: unknown; card?: { id?: unknown } };
        };
        const named = String(requestId) === id || params?.card?.id === id;
        // A sub-agent's or room member's request is answered from the chat that shows it or from the thread that asked.
        return (
          named &&
          (params?.threadId === sessionId ||
            approvalSurface(candidate as Parameters<typeof approvalSurface>[0]) === sessionId)
        );
      }) as { id: string | number; params: { threadId: string } } | undefined;
      // A question of a session this chat handed work to is shown here as a copy under its card id: the core answers it by the chat.
      const copied = asked
        ? undefined
        : (pendingApprovals().find((candidate) => {
            const { id: requestId, params } = candidate as {
              id: string | number;
              params?: { card?: { id?: unknown; kind?: unknown } };
            };
            return params?.card?.kind === 'question' && (String(requestId) === id || params.card.id === id);
          }) as { params: { card: { id: string } } } | undefined);
      if (!asked && !copied) return false;
      const { device: _device, ...answer } = decision;
      // Answered once the core's thread took the decision or another one had: `accepted` is false for the card that lost.
      const answered = await request('thread/approval/answer', {
        threadId: asked ? asked.params.threadId : sessionId,
        approvalId: asked ? String(asked.id) : copied?.params.card.id,
        result: answer,
      });
      return (answered as { accepted?: unknown } | null)?.accepted === true;
    },
    async getQuotaAutoResume() {
      // The core publishes each subtree of the `config` section as an entry of its own, keyed by the subtree's name; this
      // switch's subtree is the boolean itself. Reading the section's first entry reads another subtree.
      const held = protocol
        .snapshot()
        .entries.find((entry) => entry.section === 'config' && entry.key === 'quotaAutoResume');
      return held?.value !== false;
    },
    async setQuotaAutoResume(enabled) {
      const reply = (await request('config/value/write', { path: 'quotaAutoResume', value: enabled })) as {
        values?: unknown;
      } | null;
      const saved = Array.isArray(reply?.values) ? reply.values[0] : undefined;
      if (typeof saved !== 'boolean') throw new Error('The quota auto-resume write did not return the stored value.');
      return saved;
    },
    // The host rejects an empty normalized title with `TypeError('Session title is invalid.')`; the core cannot tell that
    // from a refusal (a code-less `domainError`), so the check stays here.
    async renameSession(sessionId, title) {
      const id = sessionIdOf(sessionId);
      const normalized = normalizeSessionTitle(title, '');
      if (!normalized) throw new TypeError('Session title is invalid.');
      await send('renameSessionTitle', [id, normalized], id);
    },
    // Node answers every read from the control session and ignores the request's `sessionId`; so does this (a read that takes a
    // `threadId` is addressed to the control thread). Reads are
    // independent getters, answered together; the result order stays positional.
    read: (requests) =>
      Promise.all(
        requests.map(async (item): Promise<DesktopCapabilityReadResult> => {
          try {
            return { ok: true, value: await send(item.capability, item.args ?? []) };
          } catch (error) {
            const code =
              error && typeof error === 'object' && typeof (error as { code?: unknown }).code === 'string'
                ? (error as { code: string }).code
                : undefined;
            return code
              ? { ok: false, error: failureMessage(error), code }
              : { ok: false, error: failureMessage(error) };
          }
        })
      ),
  };
}
