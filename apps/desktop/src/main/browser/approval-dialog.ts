import { randomUUID } from 'node:crypto';
import { realpath } from 'node:fs/promises';
import { basename, isAbsolute, relative } from 'node:path';
import type { BrowserWindow, WebContents } from 'electron';
import { DESKTOP_IPC } from '../../shared/contract-ipc';
import { browserSiteAction, browserUploadSiteAction } from '../../shared/login-site';
import { withHumanOnlyApproval } from '../human-only-approval';
import { registerBrowserApprovalSessionEnder } from '../session-runtime-end';
import {
  browserNotApproved,
  originOfUrl,
  type BrowserApprovalKind,
  type BrowserApprovalRequest,
} from './action-approval';
import { cleanPageTitle, createUploadImageThumbnails } from './approval-card-media';
import { type ApprovalRequester, ownBotOfSession } from './approval-requester';
import { redactBrowserUrl } from './redaction';
import { createSessionGrants } from '../../shared/core-src/runtime/agent/orchestrator/session/human-gate/session-grants.mjs';

/** Approvals wait here for the in-app card's answer (never an OS dialog),
 *  each with the renderers its card was sent to. */
type Decision = 'once' | 'session' | 'always' | 'deny';

/** "Allow for this session" answers, in memory: per session and kind of step
 *  (never per page), ended with the session (endBrowserApprovalSession) or after
 *  the registry's time limit. A schedule/webhook run never reaches them. */
const sessionGrants = createSessionGrants();

/** The session ended or was reset: what it was allowed for this session is gone. */
export function endBrowserApprovalSession(sessionId: string): void {
  sessionGrants.end(sessionId);
}
registerBrowserApprovalSessionEnder(endBrowserApprovalSession);
interface PendingApproval {
  /** The renderers the card is in, with the end of what is followed of each. */
  cards: ReadonlyMap<WebContents, unknown>;
  sessionIds: string[];
  show(window: BrowserWindow): void;
  finish(decision: Decision, reason?: string): void;
}
const pending = new Map<string, PendingApproval>();

/** A window that shows the session came up: the cards that wait for its answer are in it too. */
export function showBrowserApprovals(window: BrowserWindow, sessionId: string): void {
  for (const { sessionIds, show } of pending.values()) if (sessionIds.includes(sessionId)) show(window);
}

/** The store action (human-gate ACTION_KINDS) a standing allow is kept under,
 *  per kind of gated step. `confirm` has none: it always asks. */
const GRANT_ACTION: Partial<Record<BrowserApprovalKind, string>> = {
  submit: 'browser_submit',
  post: 'browser_post',
  upload: 'browser_upload',
};

const inside = (root: string, path: string) => {
  const rel = relative(root, path);
  return rel === '' || (!rel.startsWith('..') && !isAbsolute(rel));
};

/** An upload's files for the card: name, full path, size, and whether the file
 *  lies outside the session's working directory and Downloads. Unknown (no
 *  working directory) is not marked. */
async function cardFiles(
  files: Array<{ path: string; size: number }>,
  cwd: string,
  downloads: string,
  signal?: AbortSignal
) {
  const [roots, thumbnails] = await Promise.all([
    Promise.all([cwd, downloads].filter(Boolean).map((root) => realpath(root).catch(() => root))),
    createUploadImageThumbnails(files, {
      signal,
      ...(hooks.uploadThumbnailBudgetMs !== undefined ? { budgetMs: hooks.uploadThumbnailBudgetMs } : {}),
      ...(hooks.createUploadThumbnail ? { createThumbnail: hooks.createUploadThumbnail } : {}),
    }),
  ]);
  return files.map(({ path, size }, index) => {
    const thumbnail = thumbnails[index];
    return {
      name: basename(path),
      path,
      size,
      outside: cwd ? !roots.some((root) => inside(root, path)) : false,
      ...(thumbnail ? { thumbnail } : {}),
    };
  });
}

/** The store actions of the kinds that have one (`confirm` has none): what a
 *  bot's `block` is read for under "Allow all actions", and what its audit names. */
const kindActions = (kinds: readonly BrowserApprovalKind[]): string[] =>
  kinds.map((kind) => GRANT_ACTION[kind]).filter((action): action is string => Boolean(action));

/** The actions a standing allow would cover, or null when any of the request's
 *  kinds can never have one (then the card offers only once / deny). */
function grantActions(kinds: readonly BrowserApprovalKind[]): string[] | null {
  const actions = kinds.map((kind) => GRANT_ACTION[kind]);
  return actions.length > 0 && actions.every((action): action is string => Boolean(action)) ? actions : null;
}

/** The sessions with a card waiting (the asking session and the chat it docks
 *  in), told to `hooks.onPendingSessions` on every change. */
function pendingSessionIds(): string[] {
  return [...new Set([...pending.values()].flatMap((entry) => entry.sessionIds))];
}
const publishPendingSessions = (): void => {
  try {
    hooks.onPendingSessions?.(pendingSessionIds());
  } catch {
    /* a lost mark never decides an approval */
  }
};

interface BrowserApprovalHooks {
  /** The asking session's display name and working directory; empty when
   *  unknown. Never decides whether the session asks (that is its id). */
  resolveRequester?(sessionId: string): Promise<ApprovalRequester>;
  /** Whether `agentId` has a standing allow for every one of `actions`. */
  isAllowed?(agentId: string, actions: string[]): Promise<boolean>;
  /** Whether `agentId`'s mode is `block` for any of `actions`. */
  isBlocked?(agentId: string, actions: string[]): Promise<boolean>;
  /** Record a standing allow for `agentId` for each of `actions`. */
  remember?(agentId: string, actions: string[]): Promise<void>;
  /** Whether the "Allow all actions" developer option is on (Settings →
   *  Developer; the runtime's `developer.allowAllActions`). */
  allowAllActions?(): Promise<boolean>;
  /** Audit line: `approve` / `deny` (the card), `granted` (always allow saved),
   *  `remembered` (a saved allow let it run unasked), `run-allowed` (a
   *  schedule/webhook run did it unasked), `dev-allow-all` (the developer
   *  option did), `blocked` (the bot's block stopped a step). */
  audit?(agentId: string, actions: string[], decision: string): Promise<void>;
  /** The user's Downloads folder: an upload from it is not marked "outside the project". */
  downloadsDir?(): string;
  /** An approval opened while the window is not focused: show an app
   *  notification whose click opens that session. Never takes focus itself. */
  notify?(window: BrowserWindow, requester: { sessionId: string; name: string }): void;
  /** The windows beside the main one that show one of the sessions: the card is in them too. */
  cardWindows?(sessionIds: string[]): BrowserWindow[];
  /** The top-level chat a session's card docks in (a sub-agent's root chat). */
  surfaceSessionId?(sessionId: string): string;
  /** Every session with an Electron-local card waiting, after each change
   *  (empty once none waits): paired devices mark them by id. Core-routed
   *  approvals (`item/browser/requestApproval`) deliver the card to paired
   *  devices directly. */
  onPendingSessions?(sessionIds: string[]): void;
  /** Optional override for upload thumbnail generation (tests). */
  createUploadThumbnail?(filePath: string, size: number): Promise<string | undefined>;
  /** Optional override for total thumbnail time budget in ms (tests). */
  uploadThumbnailBudgetMs?: number;
}
let hooks: BrowserApprovalHooks = {};

export function setBrowserApprovalHooks(next: BrowserApprovalHooks): void {
  hooks = next;
}

const REQUESTER_TIMEOUT_MS = 1_500;
const UNKNOWN_REQUESTER: ApprovalRequester = { name: '' };

async function requesterOf(sessionId: string): Promise<ApprovalRequester> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  try {
    if (!hooks.resolveRequester) return UNKNOWN_REQUESTER;
    return await Promise.race([
      hooks.resolveRequester(sessionId),
      new Promise<ApprovalRequester>((resolve) => {
        timer = setTimeout(() => resolve(UNKNOWN_REQUESTER), REQUESTER_TIMEOUT_MS);
      }),
    ]);
  } catch {
    return UNKNOWN_REQUESTER;
  } finally {
    clearTimeout(timer);
  }
}

/** The renderer card's answer (`once`, `always`, `deny`; anything else denies).
 *  Only a renderer the card was sent to can answer it; an unknown, settled
 *  or foreign id is ignored. `always` stores a grant only for a bot's own
 *  card; where none was offered (no bot) it is a single allow.
 *  A denial may carry the person's note for the asking agent. */
export function decideBrowserApproval(sender: WebContents, id: unknown, decision: unknown, reason?: unknown): void {
  if (typeof id !== 'string') return;
  const entry = pending.get(id);
  if (!entry?.cards.has(sender)) return;
  if (decision === 'always') entry.finish('always');
  else if (decision === 'session') entry.finish('session');
  else if (decision === 'once') entry.finish('once');
  else entry.finish('deny', typeof reason === 'string' ? reason.trim().slice(0, 4_000) : '');
}

/** Whether `agentId` already holds a standing allow for all of `actions`; a
 *  store that cannot answer means "ask". */
async function standingAllow(agentId: string, actions: string[]): Promise<boolean> {
  try {
    return (await hooks.isAllowed?.(agentId, actions)) === true;
  } catch {
    return false;
  }
}

/** Whether `agentId` has blocked any of `actions`; a store that cannot answer
 *  means blocked (a run must not act on a permission it could not read). */
async function blockedBy(agentId: string, actions: string[]): Promise<boolean> {
  try {
    return hooks.isBlocked ? (await hooks.isBlocked(agentId, actions)) === true : false;
  } catch {
    return true;
  }
}

/** Whether the "Allow all actions" option is on; a store that cannot answer means "ask". */
async function allowsAllActions(): Promise<boolean> {
  try {
    return (await hooks.allowAllActions?.()) === true;
  } catch {
    return false;
  }
}

/** Records the decision in the audit; a failing audit never decides a step. */
function auditStep(agentId: string, actions: string[], decision: string): void {
  void (async () => hooks.audit?.(agentId, actions, decision))().catch(() => undefined);
}

const PAYMENT_IN_RUN =
  "Browser Use step refused: payments aren't allowed in schedule/webhook runs; nothing was dispatched";
const BLOCKED_BY_PERMISSION = "Browser Use step blocked by this bot's permission; nothing was dispatched";

interface ApprovalStanding {
  ownBot: string;
  bot: string;
  actions: string[] | null;
  siteAction: string;
  life: string;
}

function auditStanding({ bot, actions }: ApprovalStanding, decision: string): void {
  if (bot && actions) auditStep(bot, actions, decision);
}

/** URL carried by a card prompt: scheme + host[:port] + path only, never query parameters, fragments, or userinfo. */
function cardDisplayUrl(raw: string): string {
  const trimmed = String(raw ?? '').trim();
  if (!trimmed) return '';
  try {
    const parsed = new URL(trimmed);
    parsed.search = '';
    parsed.hash = '';
    parsed.username = '';
    parsed.password = '';
    return redactBrowserUrl(parsed.toString());
  } catch {
    return redactBrowserUrl(trimmed.split(/[?#]/, 1)[0]);
  }
}

function isCertainPayment(request: BrowserApprovalRequest): boolean {
  return request.payment === true;
}

function hasSubmitRisk(request: BrowserApprovalRequest): boolean {
  return request.kinds.includes('submit') && request.submitRisk !== 'clear';
}

/** Site grant key = bot + the page's registrable site, applicable ONLY when the
 *  receiver (form action / default submitter formaction / upload receiver / frame)
 *  is confirmed and on the same registrable site as the page. Uploads use their
 *  own `browser_upload_site:<origin>` grant separate from submit/post grants
 *  (`browser_site:<origin>`); mixed submit+upload requests cannot be remembered. */
export function siteGrantAction(
  request: Pick<BrowserApprovalRequest, 'url' | 'receiverOrigin' | 'receiverUnconfirmed' | 'files'> & {
    kinds?: readonly BrowserApprovalKind[];
  }
): string {
  if (request.receiverUnconfirmed === true) return '';
  const hasUpload = Boolean(request.files?.length) || Boolean(request.kinds?.includes('upload'));
  const hasNonUpload = Boolean(request.kinds?.some((kind) => kind !== 'upload'));
  if (hasUpload && hasNonUpload) return '';
  const keyFor = hasUpload ? browserUploadSiteAction : browserSiteAction;
  const pageSite = keyFor(request.url);
  if (!pageSite) return '';
  if (request.receiverOrigin?.trim()) {
    const receiverSite = keyFor(request.receiverOrigin);
    if (!receiverSite || receiverSite !== pageSite) return '';
    return pageSite;
  }
  if (hasUpload) return '';
  return pageSite;
}

async function allowedWithoutCard(request: BrowserApprovalRequest, standing: ApprovalStanding): Promise<boolean> {
  const { ownBot, bot, actions, siteAction, life } = standing;
  const audit = (decision: string) => auditStanding(standing, decision);
  // Unattended runs refuse certain payment always.
  if (request.unattended === true && isCertainPayment(request)) {
    throw new Error(PAYMENT_IN_RUN);
  }
  if (request.unattended === true && !request.kinds.includes('confirm')) {
    // The run's owning bot is the one recorded for the run (never the
    // requester, whose lookup can time out or name no bot for a task session).
    // Without it, or without a readable permission, the step is refused.
    const owner = (request.unattendedAgent || '').trim();
    const runAudit = (decision: string) => {
      if (owner && actions) auditStep(owner, actions, decision);
    };
    if (!owner) {
      throw new Error(
        "Browser Use step refused: the run's owning bot could not be established; nothing was dispatched"
      );
    }
    if (actions && (!hooks.isBlocked || (await blockedBy(owner, actions)))) {
      runAudit('blocked');
      throw new Error(BLOCKED_BY_PERMISSION);
    }
    runAudit('run-allowed');
    return true;
  }
  if (isCertainPayment(request)) return false;
  if (ownBot && request.unattended !== true && (await allowsAllActions())) {
    const stepActions = kindActions(request.kinds);
    const auditAs = (decision: string) => {
      if (stepActions.length) auditStep(ownBot, stepActions, decision);
    };
    if (stepActions.length && (await blockedBy(ownBot, stepActions))) {
      auditAs('blocked');
      throw new Error(BLOCKED_BY_PERMISSION);
    }
    auditAs('dev-allow-all');
    return true;
  }
  // Structurally risk-free submits run unasked by default unless blocked (matches core `BrowserApprovals::judge`).
  if (
    bot &&
    actions &&
    !hasSubmitRisk(request) &&
    request.kinds.length > 0 &&
    request.kinds.every((kind) => kind === 'submit') &&
    !(await blockedBy(bot, actions))
  ) {
    return true;
  }
  if (bot && actions && !(await blockedBy(bot, actions))) {
    // Per-kind standing allows cover every site; already-saved per-site rows keep working for their site.
    if ((await standingAllow(bot, actions)) || (siteAction && (await standingAllow(bot, [siteAction])))) {
      audit('remembered');
      return true;
    }
    if (
      life &&
      (actions.every((action) =>
        sessionGrants.has({ sessionId: request.sessionId, agentId: bot, action, mark: life })
      ) ||
        (siteAction &&
          sessionGrants.has({ sessionId: request.sessionId, agentId: bot, action: siteAction, mark: life })))
    ) {
      audit('session-remembered');
      return true;
    }
  }
  return false;
}

export async function requestBrowserApproval(
  window: BrowserWindow,
  request: BrowserApprovalRequest,
  signal?: AbortSignal
): Promise<boolean> {
  const ownBot = ownBotOfSession(request.sessionId);
  const certainPayment = isCertainPayment(request);
  if (!ownBot && request.unattended !== true && !certainPayment) return !signal?.aborted;
  const requester = await requesterOf(request.sessionId);
  const actions = certainPayment ? null : grantActions(request.kinds);
  const siteAction = actions ? siteGrantAction(request) : '';
  const standing: ApprovalStanding = {
    ownBot,
    bot: actions ? ownBot : '',
    actions,
    siteAction,
    life: request.sessionLife || '',
  };
  if (await allowedWithoutCard(request, standing)) return !signal?.aborted;
  return askOnCard(window, request, standing, requester, signal);
}

async function askOnCard(
  window: BrowserWindow,
  request: BrowserApprovalRequest,
  standing: ApprovalStanding,
  requester: ApprovalRequester,
  signal?: AbortSignal
): Promise<boolean> {
  const { ownBot, bot, actions, life } = standing;
  const canRemember = Boolean(bot && actions && !request.receiverUnconfirmed);
  const audit = (decision: string) => auditStanding(standing, decision);
  const asked = withHumanOnlyApproval(async () => {
    if (signal?.aborted || window.isDestroyed() || window.webContents.isDestroyed()) return false;
    const id = randomUUID();
    const [files, captured] = await Promise.all([
      request.files
        ? cardFiles(request.files, requester.cwd || '', hooks.downloadsDir?.() || '', signal)
        : Promise.resolve([]),
      request.captureCard && (!request.pageTitle || !request.favicon || !request.snapshot)
        ? request.captureCard().catch(() => null)
        : Promise.resolve(null),
    ]);
    if (signal?.aborted || window.isDestroyed() || window.webContents.isDestroyed()) return false;
    const pageTitle =
      cleanPageTitle(request.pageTitle, request.url) ?? cleanPageTitle(captured?.pageTitle, request.url);
    const favicon = request.favicon || captured?.favicon;
    const snapshot = request.snapshot || captured?.snapshot;
    return await new Promise<boolean>((resolve, reject) => {
      let settled = false;
      const cards = new Map<WebContents, { window: BrowserWindow; unfollow(): void }>();
      const sendTo = (contents: WebContents, payload: unknown) => {
        if (!contents.isDestroyed()) contents.send(DESKTOP_IPC.browserApproval, payload);
      };
      const send = (payload: unknown) => {
        for (const contents of cards.keys()) sendTo(contents, payload);
      };
      const show = (shownIn: BrowserWindow) => {
        const contents = shownIn.webContents;
        if (cards.has(contents) || shownIn.isDestroyed() || contents.isDestroyed()) return;
        // The card lives in that renderer document: once every document that has it is left (reload,
        // navigation, crash, teardown) it is denied, so the human-only lock is freed.
        const onDocumentGone = () => {
          unfollow();
          if (cards.size > 1) cards.delete(contents);
          else finish('deny');
        };
        const onNavigation = (details: { isMainFrame: boolean; isSameDocument: boolean }) => {
          if (details.isMainFrame && !details.isSameDocument) onDocumentGone();
        };
        const unfollow = () => {
          contents.removeListener('did-start-navigation', onNavigation as never);
          contents.removeListener('render-process-gone', onDocumentGone);
          contents.removeListener('destroyed', onDocumentGone);
          shownIn.removeListener('closed', onDocumentGone);
        };
        cards.set(contents, { window: shownIn, unfollow });
        contents.on('did-start-navigation', onNavigation as never);
        contents.on('render-process-gone', onDocumentGone);
        contents.once('destroyed', onDocumentGone);
        shownIn.once('closed', onDocumentGone);
        sendTo(contents, card);
      };
      const onAbort = () => finish('deny');
      const finish = (decision: Decision, reason = '') => {
        if (settled) return;
        settled = true;
        signal?.removeEventListener('abort', onAbort);
        for (const { unfollow } of cards.values()) unfollow();
        pending.delete(id);
        publishPendingSessions();
        send({ id, closed: true });
        // The person's note reaches the agent as the command's error.
        if (decision === 'deny' && reason) reject(new Error(browserNotApproved(reason)));
        else resolve(decision !== 'deny');
        audit(decision === 'deny' ? 'deny' : 'approve');
        if (decision === 'session' && canRemember && life && actions) {
          let granted = false;
          for (const action of actions) {
            if (sessionGrants.grant({ sessionId: request.sessionId, agentId: bot, action, mark: life })) {
              granted = true;
            }
          }
          if (granted) audit('session-granted');
        }
        if (decision === 'always' && canRemember && actions) {
          // Not saved (store unreachable): this action ran once, the next asks
          // again, and the person is told so.
          void (async () => hooks.remember?.(bot, actions))().then(
            () => audit('granted'),
            () => send({ id, saveFailed: true })
          );
        }
      };
      const surfaceSessionId = hooks.surfaceSessionId?.(request.sessionId) || request.sessionId;
      const sessionIds = [surfaceSessionId, request.sessionId];
      pending.set(id, { cards, sessionIds, show, finish });
      publishPendingSessions();
      signal?.addEventListener('abort', onAbort, { once: true });
      const pageOrigin = originOfUrl(request.url);
      const safeReceiverOrigin = request.receiverOrigin ? originOfUrl(request.receiverOrigin) : '';
      const card = {
        id,
        action: request.action,
        url: cardDisplayUrl(request.url),
        sessionId: request.sessionId,
        surfaceSessionId,
        agentId: ownBot,
        requester: requester.name || ownBot,
        target: request.target,
        ...(request.steps?.length ? { steps: request.steps } : {}),
        ...(request.details ? { details: request.details } : {}),
        ...(pageTitle ? { pageTitle } : {}),
        ...(favicon ? { favicon } : {}),
        ...(snapshot ? { snapshot } : {}),
        ...(request.formFields?.length ? { formFields: request.formFields } : {}),
        paths: request.paths,
        ...(files.length
          ? { origin: pageOrigin, receiverOrigin: safeReceiverOrigin, files }
          : safeReceiverOrigin
            ? { origin: pageOrigin, receiverOrigin: safeReceiverOrigin }
            : {}),
        // What "always allow" would change, or null when it only asks once.
        remember: canRemember ? { kinds: request.kinds, ...(life ? { session: true } : {}) } : null,
        ...(isCertainPayment(request) ? { payment: true } : {}),
      };
      for (const shownIn of [window, ...(hooks.cardWindows?.(sessionIds) ?? [])]) show(shownIn);
      if (![...cards.values()].some((shown) => shown.window.isFocused())) {
        hooks.notify?.(window, { sessionId: request.sessionId, name: requester.name || ownBot });
      }
    });
  }, signal);
  return asked.catch((error) => {
    if (signal?.aborted) return false;
    throw error;
  });
}
