import { LINK_EVENTS } from '../../../../packages/protocol-client/src/link-log.mjs';
import { VIEW_CHANGE_CAUSES, VIEW_TAB_KINDS } from '../shared/contract-workspace';
import { record as recordOf } from '../shared/core-lanes/section-reads';
import { MAX_SESSION_ID_LENGTH, SESSION_ID_PATTERN } from '../shared/session-link';

/** Holds three ends of an interface that hangs on every load, each of which takes about 45 s to be ended. */
const RECOVERY_WINDOW_MS = 180_000;
const AUTO_RELOAD_LIMIT = 2;
/** The one end of a renderer that leaves nothing to recover: every other reason, a new one of Electron's included
 *  (`killed` and `memory-eviction` are how a renderer ends when the machine runs out of memory), left a dead window. */
const CLEAN_EXIT = 'clean-exit';

interface RendererRecoveryDecision {
  failures: number[];
  action: 'none' | 'reload' | 'prompt';
}

export function rendererRecoveryDecision(
  previousFailures: readonly number[],
  reason: string,
  now = Date.now()
): RendererRecoveryDecision {
  const failures = previousFailures.filter((at) => Number.isFinite(at) && now >= at && now - at < RECOVERY_WINDOW_MS);
  if (reason === CLEAN_EXIT) return { failures, action: 'none' };
  failures.push(now);
  return {
    failures,
    action: failures.length <= AUTO_RELOAD_LIMIT ? 'reload' : 'prompt',
  };
}

/** As long as Chromium itself waits for a page to take its input before it reports the window. */
const HANG_ANSWER_MS = 15_000;

/** Whether `ask` stays unanswered. A rejection is an answer: the interface ended, which has its own recovery. */
async function unanswered(ask: () => Promise<unknown>): Promise<boolean> {
  let limit: ReturnType<typeof setTimeout> | undefined;
  const silent = new Promise<boolean>((resolve) => {
    limit = setTimeout(resolve, HANG_ANSWER_MS, true);
  });
  const answered = (async () => ask())().then(
    () => false,
    () => false
  );
  try {
    return await Promise.race([answered, silent]);
  } finally {
    clearTimeout(limit);
  }
}

/** Whether an interface reported as unresponsive is hung itself: `ask` settles once its main frame runs a script. It is
 *  asked twice, since a sleep of the PC can run out the first wait before the answer is read. */
export async function interfaceStaysHung(ask: () => Promise<unknown>): Promise<boolean> {
  return (await unanswered(ask)) && (await unanswered(ask));
}

function token(value: unknown, fallback: string, limit = 80): string {
  const normalized = String(value || '')
    .replace(/[^A-Za-z0-9_.:-]/g, '')
    .slice(0, limit);
  return normalized || fallback;
}

function sourceName(value: unknown): string {
  const text = String(value || '').split(/[?#]/, 1)[0];
  const name = text.split(/[\\/]/).at(-1) || '';
  return token(name, '', 120);
}

function boundedCoordinate(value: unknown): number | undefined {
  const numeric = Number(value);
  if (!Number.isFinite(numeric)) return undefined;
  return Math.min(10_000_000, Math.max(0, Math.floor(numeric)));
}

/** A frame as the renderer sends it: `function@file:line:column` with the file's name alone, or a component's name alone. */
const FRAME = /^(?:[\w$.<>[\] ]{1,80}@[^\s/\\:@]{1,120}:\d{1,9}:\d{1,9}|[A-Za-z_$][\w$]{0,79})$/;

/** Stack frames as the renderer sends them: an entry that is not a frame of that shape is left out whole, so no free text rides along. */
function frames(value: unknown): string[] {
  if (!Array.isArray(value)) return [];
  return value
    .map((frame) => String(frame ?? ''))
    .filter((frame) => FRAME.test(frame))
    .slice(0, 40);
}

function componentToken(value: unknown): string {
  const text = String(value || '').trim();
  return /^[A-Za-z][A-Za-z0-9_.$:-]{0,79}$/.test(text) ? text : '';
}

/** Free text a user already read on screen. Control characters and runaway
 *  length are the only real risks, so both are bounded and nothing else is. */
function noticeMessage(value: unknown): string {
  return (
    String(value || '')
      // biome-ignore lint/suspicious/noControlCharactersInRegex: control characters are what this strips
      .replace(/[\u0000-\u001f\u007f]+/g, ' ')
      .replace(/\s+/g, ' ')
      .trim()
      .slice(0, 300)
  );
}

export function normalizeRendererDiagnostic(input: unknown): Record<string, unknown> {
  const record = recordOf(input);
  const allowedPhases = new Set(['boundary', 'window-error', 'unhandled-rejection', 'notice', 'console']);
  const phase = allowedPhases.has(String(record.phase)) ? String(record.phase) : 'unknown';
  const details: Record<string, unknown> = {
    phase,
    errorName: token(record.errorName, 'Unknown'),
    fingerprint: /^[a-f0-9]{8}$/i.test(String(record.fingerprint || ''))
      ? String(record.fingerprint).toLowerCase()
      : '00000000',
  };
  const source = sourceName(record.source);
  const line = boundedCoordinate(record.line);
  const column = boundedCoordinate(record.column);
  const failureCode = componentToken(record.failureCode);
  const components = Array.isArray(record.components)
    ? record.components.map(componentToken).filter(Boolean).slice(0, 12)
    : [];
  if (failureCode) details.failureCode = failureCode;
  if (components.length) details.components = components;
  if (source) details.source = source;
  if (line !== undefined) details.line = line;
  if (column !== undefined) details.column = column;
  const stack = frames(record.stack);
  const componentStack = frames(record.componentStack);
  const sessionId = token(record.sessionId, '', 120);
  if (stack.length) details.stack = stack;
  if (componentStack.length) details.componentStack = componentStack;
  if (sessionId) details.sessionId = sessionId;
  // A crash report is identified by its fingerprint; a notice is only useful
  // if the sentence the user saw survives with it.
  if (phase === 'notice' || phase === 'console') {
    const message = noticeMessage(record.message);
    if (message) details.message = message;
  }
  return details;
}

export function normalizeRendererLongTaskDiagnostic(input: unknown): Record<string, unknown> | null {
  const record = recordOf(input);
  if (record.kind !== 'long-task') return null;
  const durationMs = Number(record.durationMs);
  if (!Number.isFinite(durationMs) || durationMs < 50) return null;
  return {
    durationMs: Math.min(60_000, Math.round(durationMs)),
  };
}

/** A renderer-direct core link line (`kind: 'core-link'`, renderer/core-direct/client.ts `reportCoreLink`): an event of the
 *  link vocabulary and its scalar fields, bounded; frames and anything not a number, boolean or short text are dropped. */
export function normalizeRendererCoreLinkDiagnostic(
  input: unknown
): { event: string; fields: Record<string, unknown> } | null {
  const record = recordOf(input);
  if (record.kind !== 'core-link' || typeof record.event !== 'string' || !LINK_EVENTS.has(record.event)) return null;
  const fields: Record<string, unknown> = {};
  for (const [key, value] of Object.entries(record).slice(0, 24)) {
    if (key === 'kind' || key === 'event') continue;
    if (typeof value === 'number' || typeof value === 'boolean') fields[key.slice(0, 40)] = value;
    else if (typeof value === 'string') fields[key.slice(0, 40)] = value.slice(0, 120);
  }
  return { event: record.event, fields };
}

const followReason = (value: unknown) =>
  String(value ?? '')
    .replace(/[^a-z-]/g, '')
    .slice(0, 24);

const pixels = (value: unknown) => {
  const number = Number(value);
  return Number.isFinite(number) ? Math.round(number) : 0;
};

export function normalizeRendererFollowReleaseDiagnostic(input: unknown): Record<string, unknown> | null {
  const record = recordOf(input);
  if (record.kind !== 'follow-release') return null;
  const reason = followReason(record.reason);
  if (!reason) return null;
  return {
    reason,
    input: followReason(record.input),
    top: pixels(record.top),
    delta: pixels(record.delta),
    distance: pixels(record.distance),
    windowFocused: record.windowFocused === true,
    pageHidden: record.pageHidden === true,
  };
}

export function normalizeRendererFollowRearmDiagnostic(input: unknown): Record<string, unknown> | null {
  const record = recordOf(input);
  if (record.kind !== 'follow-rearm') return null;
  const reason = followReason(record.reason);
  if (!reason) return null;
  return { reason, top: pixels(record.top), distance: pixels(record.distance) };
}

/** A transcript's reading place moved past the jump threshold with no reader input (renderer/transcript-scroll-jump-log.ts). */
export function normalizeRendererScrollJumpDiagnostic(input: unknown): Record<string, unknown> | null {
  const record = recordOf(input);
  if (record.kind !== 'scroll-jump') return null;
  const place = (value: unknown) => {
    const at = recordOf(value);
    return {
      scrollTop: pixels(at.scrollTop),
      scrollHeight: pixels(at.scrollHeight),
      clientHeight: pixels(at.clientHeight),
      anchorKey: token(at.anchorKey, '', 160),
      anchorOffset: pixels(at.anchorOffset),
    };
  };
  const list = (value: unknown, limit: number) => (Array.isArray(value) ? value.slice(0, limit) : []);
  // The line's own `at` is the time; `wallAt` is when the renderer saw the move.
  return {
    wallAt: pixels(record.at),
    session: token(record.session, '', 160),
    delta: pixels(record.delta),
    following: record.following === true,
    before: place(record.before),
    after: place(record.after),
    events: list(record.events, 10).map((value) => {
      const event = recordOf(value);
      return {
        at: pixels(event.at),
        kind: token(event.kind, 'unknown', 40),
        key: token(event.key, '', 160),
        a: pixels(event.a),
        b: pixels(event.b),
      };
    }),
    visible: list(record.visible, 12).map((key) => token(key, '', 160)),
  };
}

export function normalizeRendererWhatsNewDiagnostic(input: unknown): Record<string, unknown> | null {
  const record = recordOf(input);
  if (record.kind !== 'whats-new') return null;
  const event = String(record.event || '');
  if (!['taken', 'shown', 'skipped', 'failed'].includes(event)) return null;
  const text = (value: unknown, max: number) =>
    String(value ?? '')
      .replace(/\s+/g, ' ')
      .trim()
      .slice(0, max);
  const reason = text(record.reason, 80);
  const errorName = text(record.errorName, 80);
  const message = text(record.message, 300);
  // `step`, not `event`: the diagnostics line's own `event` names the record.
  return {
    step: event,
    version: text(record.version, 40),
    ...(reason ? { reason } : {}),
    ...(errorName ? { errorName } : {}),
    ...(message ? { message } : {}),
  };
}

/** A tab label the renderer sends: `session:<id>` with an id the core accepts, a tab kind with the digest of its key, or
 *  `new` (no draft tab yet). Anything else is no label, so no path or title text reaches the log. */
const VIEW_TAB_DIGEST = new RegExp(`^(?:${VIEW_TAB_KINDS.join('|')}):[0-9a-f]{8}$`);
const viewLabel = (value: unknown): string => {
  if (typeof value !== 'string') return '';
  if (value === 'new' || VIEW_TAB_DIGEST.test(value)) return value;
  const id = value.startsWith('session:') ? value.slice('session:'.length) : '';
  return id.length <= MAX_SESSION_ID_LENGTH && SESSION_ID_PATTERN.test(id) ? value : '';
};

/** The focused pane's shown tab changed with no gesture of the user's behind it (renderer/view-change-log.ts). */
export function normalizeRendererViewChangeDiagnostic(input: unknown): Record<string, unknown> | null {
  const record = recordOf(input);
  if (record.kind !== 'view-change') return null;
  const cause = (VIEW_CHANGE_CAUSES as readonly unknown[]).includes(record.cause) ? record.cause : 'unknown';
  return { from: viewLabel(record.from), to: viewLabel(record.to), cause };
}

/** Every change of the focused pane's shown tab (renderer/view-change-log.ts `logViewObserved`). The stack keeps each
 *  frame's function and bundle position, without the install path. */
export function normalizeRendererViewObservedDiagnostic(input: unknown): Record<string, unknown> | null {
  const record = recordOf(input);
  if (record.kind !== 'view-observed') return null;
  const stack = String(record.stack || '')
    .split('\n')
    .slice(1)
    .map((frame) =>
      frame
        .trim()
        .replace(/^at /, '')
        .replace(/\(?[a-z-]+:\/\/[^\s)]*\/([^/\s)]+)\)?/gi, '$1')
        .replace(/[^A-Za-z0-9_.:<>$ -]/g, '')
    )
    .filter(Boolean)
    .slice(0, 14)
    .join(' < ')
    .slice(0, 1200);
  return {
    from: viewLabel(record.from),
    to: viewLabel(record.to),
    input: String(record.input || '')
      .replace(/[^A-Za-z0-9_.:@|-]/g, '')
      .slice(0, 240),
    windowFocused: record.windowFocused === true,
    stack,
  };
}

export function normalizeRendererComposerActionDiagnostic(input: unknown): Record<string, unknown> | null {
  const record = recordOf(input);
  if (record.kind !== 'composer-action') return null;
  const actions = new Set(['submit', 'restore-queue', 'stop']);
  const sources = new Set([
    'keyboard-enter',
    'form-submit',
    'slash-keyboard',
    'slash-click',
    'escape',
    'arrow-up',
    'queue-row',
    'stop-button',
  ]);
  const stopOutcome = ['stopped', 'restored', 'nothing', 'failed'].includes(String(record.stopOutcome))
    ? String(record.stopOutcome)
    : '';
  const stopReason = String(record.stopReason ?? '')
    .replace(/\s+/g, ' ')
    .trim()
    .slice(0, 120);
  const action = String(record.action || '');
  const source = String(record.source || '');
  if (!actions.has(action) || !sources.has(source)) return null;
  const metric = (value: unknown, max: number) => {
    const numeric = Number(value);
    return Number.isFinite(numeric) ? Math.min(max, Math.max(0, Math.round(numeric))) : 0;
  };
  return {
    action,
    source,
    turnBusy: record.turnBusy === true,
    queueCount: metric(record.queueCount, 10_000),
    draftLength: metric(record.draftLength, 10_000_000),
    composing: record.composing === true,
    uptimeMs: metric(record.uptimeMs, 1_000_000_000),
    ...(record.targeted === true ? { targeted: true } : {}),
    ...(stopOutcome ? { stopOutcome } : {}),
    ...(typeof record.aborted === 'boolean' ? { aborted: record.aborted } : {}),
    ...(stopReason ? { stopReason } : {}),
  };
}
