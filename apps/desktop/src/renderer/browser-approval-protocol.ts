// The browser approval card as the core asks for it: `item/browser/requestApproval` arrives on the protocol client as a
// server request, the card's answer goes back as a `ToolApprovalDecision`, and the core resolving the request elsewhere
// (`serverRequest/resolved`) closes the card.
import type { ProtocolClient } from '../../../../packages/protocol-client/src/index.ts';
import type { ToolApprovalDecision } from '../../../../packages/protocol/src/index';
import {
  type ApprovalPageSnapshotData,
  parseApprovalPageSnapshot,
  safeApprovalImageUrl,
} from './approval-prompt-media';

const FALLBACK_KINDS = [
  'field',
  'button',
  'link',
  'checkbox',
  'radio',
  'switch',
  'tab',
  'menuItem',
  'option',
  'select',
] as const;
type BrowserApprovalFallbackKind = (typeof FALLBACK_KINDS)[number];

const STEP_VERBS = [
  'fill',
  'select',
  'click',
  'press',
  'upload',
  'hover',
  'scroll',
  'read',
  'navigate',
  'other',
] as const;
type BrowserApprovalStepVerb = (typeof STEP_VERBS)[number];

export type BrowserApprovalStepSummary = {
  verb: BrowserApprovalStepVerb;
  action?: string;
  label: string;
  fallback?: BrowserApprovalFallbackKind;
  key?: string;
  value?: string;
  masked?: boolean;
  submit?: boolean;
  lowRisk?: boolean;
  marked?: boolean;
};

export type BrowserApprovalPrompt = {
  id: string;
  action: string;
  url: string;
  sessionId: string;
  /** The top-level chat the card docks in (a sub-agent's root chat); the
   *  asking session itself when absent. */
  surfaceSessionId?: string;
  /** The bot whose face the card shows ('' = a coding session's Lead). */
  agentId?: string;
  requester: string;
  target: string;
  /** Structured step summaries localized by the UI in all 11 locales. */
  steps?: BrowserApprovalStepSummary[];
  /** Masked raw step list (refs/selectors) shown only behind "Show details". */
  details?: string;
  /** Page title for the plate header. */
  pageTitle?: string;
  /** Page favicon data URL for the plate header. */
  favicon?: string;
  /** Ask-time page snapshot with optional target highlight box. */
  snapshot?: ApprovalPageSnapshotData;
  /** Click-only submit form field/value rows (secrets masked). */
  formFields?: Array<{ label: string; value: string; masked?: boolean }>;
  /** The text that is sent, whole unless `sendTextOmitted`. */
  sendText?: string;
  /** Characters that are sent but not in `sendText`. */
  sendTextOmitted?: number;
  /** The step may send a text the card has none of. */
  sendTextUnread?: boolean;
  /** The person may change it before allowing: it is the editor's own, nothing masked or cut. */
  sendTextEditable?: boolean;
  paths: string[];
  origin?: string;
  receiverOrigin?: string;
  files?: Array<{ name: string; path: string; size: number; outside: boolean; thumbnail?: string }>;
  remember: { kinds: string[]; session?: boolean } | null;
  /** The step commits payment details: asked once, every time. */
  payment?: boolean;
};

export type BrowserApprovalChoice = 'once' | 'session' | 'always' | 'deny';

/** The decision a card choice stands for. A deny carries the reason typed on the card, when there is one; an allow the text the
 *  person changed there. */
export function browserApprovalDecision(
  choice: BrowserApprovalChoice,
  reason?: string,
  sendText?: string
): ToolApprovalDecision {
  if (choice === 'deny') return { approved: false, ...(reason ? { reason } : {}) };
  return { approved: true, remember: choice, ...(sendText === undefined ? {} : { editedArgs: { sendText } }) };
}

type Obj = Record<string, unknown>;
const isObj = (value: unknown): value is Obj => typeof value === 'object' && value !== null && !Array.isArray(value);
const text = (value: unknown): string => (typeof value === 'string' ? value : '');
const strings = (value: unknown): string[] =>
  Array.isArray(value) ? value.filter((v): v is string => typeof v === 'string') : [];

function normalizeFiles(value: unknown): BrowserApprovalPrompt['files'] {
  if (!Array.isArray(value)) return undefined;
  return value.filter(isObj).map((file) => {
    const thumbnail = safeApprovalImageUrl(file.thumbnail);
    return {
      name: text(file.name),
      path: text(file.path),
      size: typeof file.size === 'number' ? file.size : 0,
      outside: file.outside === true,
      ...(thumbnail ? { thumbnail } : {}),
    };
  });
}

/** The form's rows, and apart from them the row that is the text being sent. */
function normalizeFormFields(value: unknown): Pick<BrowserApprovalPrompt, 'formFields' | 'sendText'> {
  if (!Array.isArray(value)) return {};
  const rows = value.filter(isObj);
  const sendText = text(rows.find((field) => field.sentText === true)?.value);
  const formFields = rows
    .filter((field) => field.sentText !== true)
    .map((field) => ({
      label: text(field.label),
      value: text(field.value),
      ...(field.masked === true ? { masked: true } : {}),
    }))
    .filter((field) => field.value.length > 0);
  return { ...(formFields.length ? { formFields } : {}), ...(sendText ? { sendText } : {}) };
}

const VALID_VERBS: ReadonlySet<string> = new Set(STEP_VERBS);
const VALID_FALLBACKS: ReadonlySet<string> = new Set(FALLBACK_KINDS);

function normalizeSteps(value: unknown): BrowserApprovalPrompt['steps'] {
  if (!Array.isArray(value)) return undefined;
  const out = value.filter(isObj).map((step) => {
    const rawVerb = text(step.verb);
    const verb = (VALID_VERBS.has(rawVerb) ? rawVerb : 'other') as BrowserApprovalStepVerb;
    const rawFallback = text(step.fallback);
    const fallback = VALID_FALLBACKS.has(rawFallback) ? (rawFallback as BrowserApprovalFallbackKind) : undefined;
    return {
      verb,
      ...(text(step.action) ? { action: text(step.action) } : {}),
      label: text(step.label),
      ...(fallback ? { fallback } : {}),
      ...(text(step.key) ? { key: text(step.key) } : {}),
      ...(typeof step.value === 'string' ? { value: step.value } : {}),
      ...(step.masked === true ? { masked: true } : {}),
      ...(step.submit === true ? { submit: true } : {}),
      ...(step.lowRisk === true ? { lowRisk: true } : {}),
      ...(step.marked === true ? { marked: true } : {}),
    };
  });
  return out.length ? out : undefined;
}

/** The card's prompt from a request: the core's `request` carries the card fields; the envelope fills the ids it leaves out. */
export function browserApprovalPrompt(
  requestId: string,
  params: { action: string; request: unknown; threadId: string; surfaceThreadId?: string | null }
): BrowserApprovalPrompt {
  const card: Obj = isObj(params.request) ? params.request : {};
  const remember = isObj(card.remember)
    ? { kinds: strings(card.remember.kinds), ...(card.remember.session === true ? { session: true } : {}) }
    : null;
  const files = normalizeFiles(card.files);
  const steps = normalizeSteps(card.steps);
  const pageTitle = text(card.pageTitle).trim();
  const favicon = safeApprovalImageUrl(card.favicon);
  const snapshot = parseApprovalPageSnapshot(card.snapshot);
  const surface = text(card.surfaceSessionId) || params.surfaceThreadId || undefined;
  return {
    id: requestId,
    action: text(card.action) || params.action,
    url: text(card.url),
    sessionId: text(card.sessionId) || params.threadId,
    ...(surface ? { surfaceSessionId: surface } : {}),
    ...(text(card.agentId) ? { agentId: text(card.agentId) } : {}),
    requester: text(card.requester),
    target: text(card.target),
    ...(steps ? { steps } : {}),
    ...(text(card.details) ? { details: text(card.details) } : {}),
    ...(pageTitle ? { pageTitle } : {}),
    ...(favicon ? { favicon } : {}),
    ...(snapshot ? { snapshot } : {}),
    ...normalizeFormFields(card.formFields),
    ...(typeof card.sendTextOmitted === 'number' && card.sendTextOmitted > 0
      ? { sendTextOmitted: card.sendTextOmitted }
      : {}),
    ...(card.sendTextUnread === true ? { sendTextUnread: true } : {}),
    ...(card.sendTextEditable === true ? { sendTextEditable: true } : {}),
    paths: strings(card.paths),
    ...(text(card.origin) ? { origin: text(card.origin) } : {}),
    ...(text(card.receiverOrigin) ? { receiverOrigin: text(card.receiverOrigin) } : {}),
    ...(files ? { files } : {}),
    remember,
    ...(card.payment === true ? { payment: true } : {}),
  };
}

/** Answers the card; false when the answer could not leave (the card stays until the core resolves it or the connection drops). */
export type BrowserApprovalAnswer = (choice: BrowserApprovalChoice, reason?: string, sendText?: string) => boolean;

/** Calls `onPrompt` for every browser approval the core offers (the ones already held included) and `onResolved(promptId)`
 *  when the core resolved one elsewhere or the connection dropped (the client drops its held requests with the socket and the
 *  core offers the open ones again after the reconnect). Returns the stop function. */
export function subscribeBrowserApprovals(
  client: Pick<ProtocolClient, 'on' | 'pendingServerRequests' | 'respond'>,
  onPrompt: (prompt: BrowserApprovalPrompt, answer: BrowserApprovalAnswer) => void,
  onResolved: (promptId: string) => void = () => undefined
): () => void {
  // The ids of the cards this subscription opened (a card's prompt id is its request id).
  const prompts = new Set<string>();
  const close = (requestId: string): void => {
    if (prompts.delete(requestId)) onResolved(requestId);
  };
  const offer = (request: { id: unknown; method: string; params: unknown }): void => {
    if (request.method !== 'item/browser/requestApproval' || !isObj(request.params)) return;
    const params = request.params as {
      action?: unknown;
      request?: unknown;
      threadId?: unknown;
      surfaceThreadId?: unknown;
    };
    const requestId = String(request.id);
    const prompt = browserApprovalPrompt(requestId, {
      action: text(params.action),
      request: params.request,
      threadId: text(params.threadId),
      surfaceThreadId: text(params.surfaceThreadId) || undefined,
    });
    prompts.add(requestId);
    onPrompt(prompt, (choice, reason, sendText) => {
      try {
        client.respond(request.id as never, { result: browserApprovalDecision(choice, reason, sendText) as never });
        return true;
      } catch (error) {
        console.error('browser approval answer did not leave', error);
        return false;
      }
    });
  };
  for (const request of client.pendingServerRequests()) offer(request);
  const stop = client.on((event) => {
    if (event.type === 'serverRequest') offer(event.request);
    else if (event.type === 'serverRequestResolved') close(String(event.params.requestId));
    else if (event.type === 'status' && event.status.state !== 'ready')
      for (const requestId of [...prompts]) close(requestId);
  });
  return () => {
    stop();
    for (const requestId of [...prompts]) close(requestId);
  };
}
