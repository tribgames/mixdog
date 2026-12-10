/** One-shot, target-bound approvals. Submitting, posting and uploading files
 * ask by default: a command that submits a form (`submit`, Enter inside a
 * submitting form or search/submit control), clicks a native submit control
 * (language-independent) or non-opener send/post control, or is an `upload`.
 * MIXDOG_BROWSER_CONFIRM_ACTIONS names more actions to confirm;
 * MIXDOG_BROWSER_CONFIRM_SUBMIT=0 turns all of these defaults off (automation
 * harnesses). Each approval is a human confirmation that no page text or
 * agent-supplied field can mint.
 *
 * An approval waits until the person answers: only Deny, a cancelled command or
 * a closing window settle it sooner. Nothing about the time spent waiting makes
 * the answer stale; what does is the page — the document, its URL, the command
 * and (for an upload) the files and the receiving frame must be the ones that
 * were shown, or nothing is dispatched. */
import { BROWSER_ACTIONS } from '../../shared/core-src/runtime/browser-bridge/browser-action-contract.mjs';
import { registrableOrigin } from '../../shared/login-site';
import type { ApprovalBox, ApprovalSnapshot, ApprovalViewport, BoundPageCardContext } from './approval-card-media';
import { APPROVAL_RULES, type ApprovalInspectTarget, type StepDomFacts } from './approval-inspect';
import type { BrowserCommand } from './host-types';
import type { PaymentEvidenceTarget, PaymentProbeOutcome } from './payment-evidence';
import { RefRecoveryStopError } from './reply-ref-recovery';
import { describeBrowserTarget } from './target-resolve';
import { redactBrowserText } from './redaction';
import type { UserWait } from './user-wait';
import { realpath, stat } from 'node:fs/promises';
import { isAbsolute } from 'node:path';

/** Why a command asks. `submit` (form submit / Enter / native submit button),
 *  `post` (a click on a send/publish/reply/comment control) and `upload`
 *  (files handed to the page) are granted per action kind across
 *  sites (already-saved per-site grants continue to be honoured for their site);
 *  `confirm` is an action the operator named in MIXDOG_BROWSER_CONFIRM_ACTIONS,
 *  which always asks once. */
export type BrowserApprovalKind = 'submit' | 'post' | 'upload' | 'confirm';

/** Structural risk of a form submit from inspected DOM structure and payment
 *  state (matches core `SubmitRisk`). */
export type SubmitRisk = 'clear' | 'credential' | 'delete' | 'uncertain';

export type ApprovalStepVerb =
  | 'fill'
  | 'select'
  | 'click'
  | 'press'
  | 'upload'
  | 'hover'
  | 'scroll'
  | 'read'
  | 'navigate'
  | 'other';

export type ApprovalFallbackKind =
  | 'field'
  | 'button'
  | 'link'
  | 'checkbox'
  | 'radio'
  | 'switch'
  | 'tab'
  | 'menuItem'
  | 'option'
  | 'select';

export interface ApprovalStepSummary {
  verb: ApprovalStepVerb;
  action?: string;
  label: string;
  fallback?: ApprovalFallbackKind;
  key?: string;
  value?: string;
  masked?: boolean;
  submit?: boolean;
  lowRisk?: boolean;
  marked?: boolean;
}

export interface BrowserApprovalFormField {
  label: string;
  value: string;
  masked?: boolean;
}

export interface BrowserApprovalRequest {
  action: string;
  url: string;
  sessionId: string;
  /** Compact primary target label or generic `'field'`/`'control'` token;
   *  never a raw selector or English sentence. */
  target: string;
  /** Structured step summaries localized by the UI in all 11 locales. */
  steps?: ApprovalStepSummary[];
  /** Masked raw step list (refs/selectors/actions, with secret/unconfirmed
   *  values masked and never echoed in locators) shown behind "Show details". */
  details?: string;
  paths: string[];
  kinds: BrowserApprovalKind[];
  /** An upload's real files (name and size are read from the path). */
  files?: Array<{ path: string; size: number }>;
  /** The origin of the site/frame/form that receives the data; '' when
   *  unconfirmed or conflicting across steps. */
  receiverOrigin?: string;
  /** True when the receiving site could not be confirmed or steps target
   *  multiple receiving sites (blocks site grant fallback). */
  receiverUnconfirmed?: boolean;
  /** The command belongs to a schedule or webhook run (runtime-set): its saved
   *  routine granted submits, posts and uploads, so only a bot's `block`,
   *  certain payment floor, or an operator `confirm` applies (approval-dialog.ts). */
  unattended?: boolean;
  /** The bot that owns that run, from the run's own record (runtime-set, never
   *  display metadata); '' when it could not be established — the run is then
   *  refused (approval-dialog.ts). */
  unattendedAgent?: string;
  /** Runtime-set life mark of the asking session (command `session_life`); a
   *  session allowance is made and honoured only under one, and ends when it changes. */
  sessionLife?: string;
  /** True when the step commits payment details (own form/checkout container
   *  holds card evidence or a pay-labelled control beside page card evidence):
   *  asks once every time, never rememberable, refused unattended. */
  payment?: boolean;
  /** Structural risk of a form submit (`'clear'` runs unasked unless blocked). */
  submitRisk?: SubmitRisk;
  /** Page title for the plate header. */
  pageTitle?: string;
  /** Page favicon data URL for the plate header. */
  favicon?: string;
  /** Ask-time page snapshot with optional target bounding box. */
  snapshot?: ApprovalSnapshot;
  /** For click-only submits, the form's field/value rows (secrets masked). */
  formFields?: BrowserApprovalFormField[];
  /** Deferred ask-time capture of page title/favicon/snapshot, invoked only
   *  when a card is actually presented (never on standing allows). */
  captureCard?: () => Promise<BoundPageCardContext | null>;
}

/** Where an upload's files would land: `key` is bound by the approval,
 *  `url` is the receiving frame document (see ref-upload.ts `receiver`). */
export interface UploadReceiverBinding {
  key: string;
  url: string;
}

type ApprovalStepInput = Partial<Pick<BrowserCommand, 'action'>> &
  Pick<
    BrowserCommand,
    | 'submit'
    | 'key'
    | 'button'
    | 'target'
    | 'ref'
    | 'snapshotId'
    | 'name'
    | 'text'
    | 'value'
    | 'values'
    | 'checked'
    | 'savedAccount'
  > & {
    dom?: StepDomFacts | null;
    sensitive?: boolean;
  };

/** What the agent is told when a person did not approve a step: the wording of
 *  every tool denial (loop/tool-helpers.mjs), with the person's note as the
 *  reason when they gave one. */
export function browserNotApproved(reason = ''): string {
  const why = reason.trim().replace(/[.\s]+$/, '');
  return `tool "browser" was not approved${why ? `: ${why}` : ''}. Do not retry it or reach the same result another way unless the user asks for it again after this refusal; report it.`;
}

const TARGET_CHANGED = 'Browser Use approval target changed; nothing was dispatched';
export const PAYMENT_CHECK_FAILED =
  'Browser Use payment check failed: could not read the page; nothing was dispatched';

/** `scheme://host[:port]` of a URL; '' when it has no tuple origin. */
export function originOfUrl(url: string): string {
  try {
    const origin = new URL(url).origin;
    return origin === 'null' ? '' : origin;
  } catch {
    return '';
  }
}

/** Accessible names of non-native controls that send or publish (word match,
 *  any case). Conservative: keeps `reply` and `comment`; nothing about the
 *  control exempts a send word. */
const POST_CONTROL_NAME = new RegExp(APPROVAL_RULES.postControlName, 'i');

/** Publishing/posting words that classify even a native form submit control
 *  (`<button type="submit">Post comment</button>`) as `post` rather than `submit`. */
const SUBMIT_POST_CONTROL_NAME = /\b(?:post|publish|tweet|reply|comment)\b/i;

const SENSITIVE_FIELD_NAME = new RegExp(APPROVAL_RULES.sensitiveFieldName, 'i');
const CARD_NUMBER_VALUE = new RegExp(APPROVAL_RULES.cardNumberValue);
const INTERNAL_REF_PATTERN = /^(?:p\d+-s\d+-[a-z]\d+|s\d+-[a-z]\d+|p\d+:\d+|[er]\d+)$/i;
const SELECTOR_HUMAN_ATTR =
  /\[\s*(?:aria-label|placeholder|title|name|alt)\s*=\s*(?:"([^"]+)"|'([^']+)'|([^\]\s]+))\s*\]/i;
const SELECTOR_VALUE_ATTR = new RegExp(APPROVAL_RULES.selectorValueAttr, 'gi');

const MASKED_VALUE = '••••';
const MAX_STEP_VALUE_CHARS = 80;

function normalizedAction(raw: unknown): string {
  return String(raw ?? '')
    .trim()
    .toLowerCase();
}

function compactText(raw: string, maxChars: number): string {
  const collapsed = raw.trim().replace(/\s+/g, ' ');
  const cps = Array.from(collapsed);
  return cps.length <= maxChars ? collapsed : `${cps.slice(0, Math.max(0, maxChars - 1)).join('')}…`;
}

/** True for Enter or any chord ending in Enter (`Enter`, `Ctrl+Enter`, `Control+Enter`, `Meta+Enter`, `Shift+Enter`,
 *  `Alt+Enter`, `Return`, `NumpadEnter`, etc.). */
function isEnterKey(raw: unknown): boolean {
  const trimmed = String(raw ?? '').trim();
  if (!trimmed || trimmed.endsWith('+')) return false;
  const parts = trimmed
    .split('+')
    .map((part) => part.trim())
    .filter(Boolean);
  const last = (parts.at(-1) || '').toLowerCase();
  return last === 'enter' || last === 'return' || last === 'numpadenter';
}

/** True for a plain Space key (`" "`, `"Space"`, `"Spacebar"`) which activates a focused button/control. */
function isSpaceKey(raw: unknown): boolean {
  if (raw === ' ') return true;
  const trimmed = String(raw ?? '')
    .trim()
    .toLowerCase();
  return trimmed === 'space' || trimmed === 'spacebar';
}

/** True when typed text contains a newline (`\n` or `\r`) which dispatches Enter. */
function hasNewline(raw: unknown): boolean {
  const text = typeof raw === 'string' ? raw : '';
  return text.includes('\n') || text.includes('\r');
}

function looksLikeInternalRef(text: string): boolean {
  const trimmed = text.trim();
  return !trimmed || INTERNAL_REF_PATTERN.test(trimmed);
}

function labelFromSelector(selector?: string): string {
  if (!selector?.trim()) return '';
  const match = SELECTOR_HUMAN_ATTR.exec(selector);
  const raw = match?.[1] || match?.[2] || match?.[3] || '';
  return raw ? compactText(raw, MAX_STEP_VALUE_CHARS) : '';
}

function sanitizeRawLocator(raw: string, maskedValue?: string): string {
  let out = raw.replace(SELECTOR_VALUE_ATTR, '[value="••••"]');
  if (maskedValue !== undefined && maskedValue.length > 0) {
    out = out.split(maskedValue).join(MASKED_VALUE);
    const trimmed = maskedValue.trim();
    if (trimmed && trimmed !== maskedValue) {
      out = out.split(trimmed).join(MASKED_VALUE);
    }
  }
  return redactBrowserText(out);
}

function looksLikeCardNumber(raw: string): boolean {
  if (!CARD_NUMBER_VALUE.test(raw)) return false;
  const digits = [...raw.replace(/\D/g, '')].map((ch) => Number(ch));
  if (digits.length < 13 || digits.length > 19) return false;
  let sum = 0;
  for (let i = 0; i < digits.length; i++) {
    let val = digits[digits.length - 1 - i];
    if (i % 2 === 1) {
      val *= 2;
      if (val > 9) val -= 9;
    }
    sum += val;
  }
  return sum % 10 === 0;
}

function stepValueOf(step: ApprovalStepInput): { value?: string; sensitive: boolean } {
  if (typeof step.savedAccount === 'string' && step.savedAccount.trim()) {
    return { value: MASKED_VALUE, sensitive: true };
  }
  if (typeof step.text === 'string') return { value: step.text, sensitive: false };
  if (typeof step.value === 'string') return { value: step.value, sensitive: false };
  if (Array.isArray(step.values) && step.values.length) {
    const joined = step.values.filter((v): v is string => typeof v === 'string').join(', ');
    if (joined) return { value: joined, sensitive: false };
  }
  if (typeof step.checked === 'boolean') return { value: step.checked ? 'checked' : 'unchecked', sensitive: false };
  return { sensitive: false };
}

function resolvedHumanLabel(step: ApprovalStepInput): string {
  const dom = step.dom;
  if (dom) {
    for (const candidate of [dom.label || '', dom.text || '']) {
      const cleaned = compactText(candidate, MAX_STEP_VALUE_CHARS);
      if (cleaned && !looksLikeInternalRef(cleaned)) return redactBrowserText(cleaned);
    }
  }
  if (step.target?.name) {
    const cleaned = compactText(step.target.name, MAX_STEP_VALUE_CHARS);
    if (cleaned && !looksLikeInternalRef(cleaned)) return redactBrowserText(cleaned);
  }
  const fromSel = labelFromSelector(step.target?.selector);
  if (fromSel) return redactBrowserText(fromSel);
  return '';
}

function isStepSensitive(step: ApprovalStepInput, humanLabel: string, value?: string): boolean {
  return Boolean(
    step.sensitive ||
      step.dom?.sensitive ||
      (humanLabel && SENSITIVE_FIELD_NAME.test(humanLabel)) ||
      (step.target?.selector && SENSITIVE_FIELD_NAME.test(step.target.selector)) ||
      (step.target?.name && SENSITIVE_FIELD_NAME.test(step.target.name)) ||
      (value !== undefined && looksLikeCardNumber(value))
  );
}

/** An entered value is shown ONLY when the live probe positively identified a
 *  non-secret field and no secret heuristic matched. */
function isValueShown(step: ApprovalStepInput, humanLabel: string, raw: string, extractedSensitive: boolean): boolean {
  const dom = step.dom;
  const positivelyNonSecret = Boolean(
    dom && dom.resolved === true && dom.unresolved !== true && dom.nonSecret === true && dom.sensitive !== true
  );
  return positivelyNonSecret && !extractedSensitive && !isStepSensitive(step, humanLabel, raw);
}

function formatStepValue(
  step: ApprovalStepInput,
  humanLabel: string,
  raw: string,
  extractedSensitive: boolean
): { value: string; masked: boolean } {
  if (!isValueShown(step, humanLabel, raw, extractedSensitive)) {
    return { value: MASKED_VALUE, masked: true };
  }
  return { value: compactText(redactBrowserText(raw), MAX_STEP_VALUE_CHARS), masked: false };
}

/** For a submit/post made only of clicks, extracts the form's visible
 *  field/value rows with password/secret values masked identically to step
 *  masking (positive non-secret proof, secret field name heuristic, card
 *  number Luhn check, and browser text redaction). */
function collectClickOnlyFormFields(
  view: ApprovalStepInput & { steps?: ApprovalStepInput[]; fields?: ApprovalStepInput[] }
): BrowserApprovalFormField[] {
  const topAction = normalizedAction(view.action);
  let clickSteps: ApprovalStepInput[] = [];
  if (topAction === 'click') {
    clickSteps = [view];
  } else if (topAction === 'sequence' && view.steps?.length) {
    if (!view.steps.every((step) => normalizedAction(step.action) === 'click')) return [];
    clickSteps = view.steps;
  } else {
    return [];
  }
  const source =
    [...clickSteps].reverse().find((step) => stepKind(step) !== null && step.dom?.formFields?.length) ??
    [...clickSteps].reverse().find((step) => step.dom?.formFields?.length);
  const rawFields = source?.dom?.formFields;
  if (!rawFields?.length) return [];
  const rows: BrowserApprovalFormField[] = [];
  for (const field of rawFields) {
    const cleanedLabel = compactText(field.label || '', MAX_STEP_VALUE_CHARS);
    const label = cleanedLabel && !looksLikeInternalRef(cleanedLabel) ? redactBrowserText(cleanedLabel) : '';
    const masked =
      field.masked === true ||
      field.sensitive === true ||
      field.nonSecret !== true ||
      (label !== '' && SENSITIVE_FIELD_NAME.test(label)) ||
      looksLikeCardNumber(field.value);
    const value = masked ? MASKED_VALUE : compactText(redactBrowserText(field.value), MAX_STEP_VALUE_CHARS);
    if (!value) continue;
    rows.push({
      label,
      value,
      ...(masked ? { masked: true } : {}),
    });
  }
  return rows;
}

/** Viewport bounding box of the primary inspected target element, for framing
 *  the ask-time page snapshot around the touched control, along with the index
 *  of the corresponding summary row in `buildApprovalSteps`. */
function primaryTargetBox(
  view: ApprovalStepInput & { steps?: ApprovalStepInput[]; fields?: ApprovalStepInput[] }
): { rect: ApprovalBox; viewport: ApprovalViewport; stepIndex?: number } | undefined {
  const pickOne = (step: ApprovalStepInput, stepIndex?: number) => {
    if (step.dom?.resolved && step.dom.rect && step.dom.viewport) {
      return {
        rect: step.dom.rect,
        viewport: step.dom.viewport,
        ...(stepIndex !== undefined ? { stepIndex } : {}),
      };
    }
    return undefined;
  };
  const topAction = normalizedAction(view.action);
  if (topAction === 'sequence' && view.steps?.length) {
    for (let idx = view.steps.length - 1; idx >= 0; idx--) {
      const step = view.steps[idx];
      if (stepKind(step) !== null) {
        const found = pickOne(step, idx);
        if (found) return found;
      }
    }
    for (let idx = view.steps.length - 1; idx >= 0; idx--) {
      const found = pickOne(view.steps[idx], idx);
      if (found) return found;
    }
    return undefined;
  }
  if (topAction === 'fill' && view.fields?.length) {
    for (let idx = 0; idx < view.fields.length; idx++) {
      const found = pickOne(view.fields[idx], idx);
      if (found) return found;
    }
    return pickOne(view);
  }
  return pickOne(view, 0);
}

function stepVerbOf(action: string): ApprovalStepVerb {
  if (action === 'fill' || action === 'type') return 'fill';
  if (action === 'select') return 'select';
  if (action === 'click') return 'click';
  if (action === 'press') return 'press';
  if (action === 'upload') return 'upload';
  if (action === 'hover') return 'hover';
  if (action === 'scroll') return 'scroll';
  if (action === 'read') return 'read';
  if (action === 'navigate') return 'navigate';
  return 'other';
}

function fallbackKindFor(verb: ApprovalStepVerb, step: ApprovalStepInput): ApprovalFallbackKind | undefined {
  if (verb === 'upload') return 'field';
  const rawRole = (step.dom?.role?.trim() || step.target?.role?.trim() || '').toLowerCase();
  switch (rawRole) {
    case 'button':
    case 'submit':
    case 'reset':
    case 'summary':
      return 'button';
    case 'link':
    case 'a':
      return 'link';
    case 'checkbox':
      return 'checkbox';
    case 'radio':
      return 'radio';
    case 'switch':
      return 'switch';
    case 'tab':
      return 'tab';
    case 'menuitem':
    case 'menuitemcheckbox':
    case 'menuitemradio':
      return 'menuItem';
    case 'option':
      return 'option';
    case 'combobox':
    case 'listbox':
    case 'select':
      return 'select';
    case 'textbox':
    case 'searchbox':
    case 'textarea':
    case 'spinbutton':
    case 'file':
    case 'input':
      return 'field';
  }
  if (step.dom) {
    if (step.dom.isSubmitControl === true || step.dom.isButtonLike === true) return 'button';
    if (step.dom.isNavigatingLink === true) return 'link';
  }
  return verb === 'fill' || verb === 'select' ? 'field' : undefined;
}

function rawTargetOf(step: ApprovalStepInput): string {
  if (step.target) return describeBrowserTarget(step.target);
  if (step.ref) return `ref=${step.ref}`;
  if (step.snapshotId) return `snapshot=${step.snapshotId}`;
  if (step.name) return `name=${step.name}`;
  if (step.key) return `key=${String(step.key).trim()}`;
  return '';
}

function formatDetailStep(step: ApprovalStepInput): string {
  const action = normalizedAction(step.action);
  const human = resolvedHumanLabel(step);
  const extracted = stepValueOf(step);
  const formatted =
    extracted.value !== undefined ? formatStepValue(step, human, extracted.value, extracted.sensitive) : undefined;
  const secretRaw = formatted?.masked ? extracted.value : undefined;
  const parts = [`${redactBrowserText(action)}${step.submit === true ? ' (submit)' : ''}`];
  const raw = rawTargetOf(step);
  if (raw) parts.push(sanitizeRawLocator(raw, secretRaw));
  if (formatted !== undefined) parts.push(`value="${formatted.value}"`);
  return parts.join(' ');
}

/** A right click opens a context menu and a middle click scrolls or opens a link elsewhere: neither activates a control. */
function isRightClick(step: ApprovalStepInput): boolean {
  if (normalizedAction(step.action) !== 'click') return false;
  const button = String(step.button ?? '')
    .trim()
    .toLowerCase();
  return button === 'right' || button === 'middle';
}

function stepKind(step: ApprovalStepInput): 'submit' | 'post' | null {
  if (step.submit === true) return 'submit';
  const action = normalizedAction(step.action);
  if (action === 'press' && isEnterKey(step.key)) return 'submit';
  if (action === 'type') {
    const extracted = stepValueOf(step);
    if (typeof extracted.value === 'string' && hasNewline(extracted.value)) return 'submit';
  }
  if (action === 'press' && isSpaceKey(step.key)) {
    const dom = step.dom;
    if (!dom) return null;
    const candidates = [dom.text || '', dom.label || ''];
    if (dom.resolved === true && dom.isSubmitControl === true) {
      if (candidates.some((text) => text.trim() && SUBMIT_POST_CONTROL_NAME.test(text))) {
        return 'post';
      }
      return 'submit';
    }
    if (
      dom.resolved === true &&
      (dom.isButtonLike === true || (dom.role || '').toLowerCase() === 'button') &&
      candidates.some((text) => text.trim() && POST_CONTROL_NAME.test(text))
    ) {
      return 'post';
    }
    return null;
  }
  if (action === 'click') {
    if (isRightClick(step)) return null;
    const dom = step.dom;
    const candidates = [step.target?.name || '', dom?.text || '', dom?.label || ''];
    if (dom?.resolved === true && dom.isSubmitControl === true) {
      if (candidates.some((text) => text.trim() && SUBMIT_POST_CONTROL_NAME.test(text))) {
        return 'post';
      }
      return 'submit';
    }
    if (candidates.some((text) => text.trim() && POST_CONTROL_NAME.test(text))) {
      return 'post';
    }
  }
  return null;
}

/** Whether payment evidence must be probed for this step: every submit/post step AND every activating click (or Space press)
 *  on a button-like control (including button-like controls that are neither native submit nor send-word). */
export function stepProbesPayment(step: ApprovalStepInput): boolean {
  if (stepKind(step) !== null) return true;
  const action = normalizedAction(step.action);
  if (action === 'click') {
    if (isRightClick(step)) return false;
    const dom = step.dom;
    if (dom) {
      return (
        dom.isButtonLike === true ||
        (dom.role || '').toLowerCase() === 'button' ||
        dom.unresolved === true ||
        dom.inIframe === true
      );
    }
    return (step.target?.role || '').toLowerCase() === 'button';
  }
  if (action === 'press' && isSpaceKey(step.key)) {
    const dom = step.dom;
    if (dom) {
      return (
        dom.isButtonLike === true ||
        (dom.role || '').toLowerCase() === 'button' ||
        dom.unresolved === true ||
        dom.inIframe === true
      );
    }
  }
  return false;
}

function isLowRiskStep(step: ApprovalStepInput): boolean {
  if (stepKind(step) !== null) return false;
  const action = normalizedAction(step.action);
  return APPROVAL_RULES.lowRiskStepActions.includes(action);
}

function summarizeStep(step: ApprovalStepInput): ApprovalStepSummary {
  const action = normalizedAction(step.action);
  const verb = stepVerbOf(action);
  const fallback = fallbackKindFor(verb, step);
  const human = resolvedHumanLabel(step);
  const extracted = stepValueOf(step);
  const formatted =
    extracted.value !== undefined ? formatStepValue(step, human, extracted.value, extracted.sensitive) : undefined;
  const label =
    human && formatted?.masked && extracted.value !== undefined ? sanitizeRawLocator(human, extracted.value) : human;
  const key = verb === 'press' ? compactText(redactBrowserText(String(step.key || '').trim()), 40) : '';
  const lowRisk = isLowRiskStep(step);
  return {
    verb,
    ...(verb === 'other' && action ? { action: redactBrowserText(action) } : {}),
    label,
    ...(fallback ? { fallback } : {}),
    ...(key ? { key } : {}),
    ...(formatted !== undefined ? { value: formatted.value } : {}),
    ...(formatted?.masked ? { masked: true } : {}),
    ...(step.submit === true ? { submit: true } : {}),
    ...(lowRisk ? { lowRisk: true } : {}),
  };
}

/** Structured step summaries localized by the UI (no English sentences built in
 *  the classifier; no raw selectors in visible labels). */
export function buildApprovalSteps(
  command: ApprovalStepInput & { steps?: ApprovalStepInput[]; fields?: ApprovalStepInput[] }
): ApprovalStepSummary[] {
  const topAction = normalizedAction(command.action);
  let steps: ApprovalStepSummary[];
  if (topAction === 'sequence' && command.steps?.length) {
    steps = command.steps.map(summarizeStep);
  } else if (topAction === 'fill' && command.fields?.length) {
    steps = command.fields.map((field) =>
      summarizeStep({
        ...field,
        action: normalizedAction(field.action) || 'fill',
        ...(command.sensitive === true ? { sensitive: true } : {}),
      })
    );
  } else {
    steps = [summarizeStep(command)];
  }
  const markedIndex = primaryTargetBox(command)?.stepIndex;
  if (markedIndex !== undefined && steps[markedIndex]) {
    steps[markedIndex] = { ...steps[markedIndex], marked: true };
  }
  return steps;
}

const FALLBACK_TARGET_TEXT: Record<ApprovalFallbackKind, string> = {
  field: 'field',
  button: 'button',
  link: 'link',
  checkbox: 'checkbox',
  radio: 'radio button',
  switch: 'switch',
  tab: 'tab',
  menuItem: 'menu item',
  option: 'option',
  select: 'dropdown',
};

/** Compact non-sentence primary target token (never a raw selector or English sentence). */
export function describeApprovalTargets(
  command: ApprovalStepInput & { steps?: ApprovalStepInput[]; fields?: ApprovalStepInput[] }
): string {
  const steps = buildApprovalSteps(command);
  const first = steps[0];
  if (!first) return '';
  return first.label || (first.fallback ? FALLBACK_TARGET_TEXT[first.fallback] : '') || '';
}

/** Raw step list with refs/selectors for the collapsed details disclosure,
 *  with unconfirmed/secret values masked and never echoed in raw locators. */
function describeApprovalDetails(
  command: ApprovalStepInput & { steps?: ApprovalStepInput[]; fields?: ApprovalStepInput[] }
): string {
  const topAction = normalizedAction(command.action);
  if (topAction === 'sequence' && command.steps?.length) {
    return command.steps.map((step, index) => `${index + 1}. ${formatDetailStep(step)}`).join('\n');
  }
  if (topAction === 'fill' && command.fields?.length) {
    return command.fields
      .map(
        (field, index) =>
          `${index + 1}. ${formatDetailStep({
            ...field,
            action: normalizedAction(field.action) || 'fill',
            ...(command.sensitive === true ? { sensitive: true } : {}),
          })}`
      )
      .join('\n');
  }
  return formatDetailStep(command);
}

/** Every kind of gated step the command holds (`submit`, `post`). */
function submitKinds(command: ApprovalStepInput & { steps?: ApprovalStepInput[] }): Array<'submit' | 'post'> {
  const kinds = new Set<'submit' | 'post'>();
  for (const step of [command, ...(command.steps || [])]) {
    const kind = stepKind(step);
    if (kind) kinds.add(kind);
  }
  return [...kinds];
}

function computeSubmitRisk(
  command: ApprovalStepInput & { steps?: ApprovalStepInput[]; fields?: ApprovalStepInput[] },
  effectiveKinds: readonly BrowserApprovalKind[]
): SubmitRisk {
  if (!effectiveKinds.includes('submit')) return 'clear';
  const topAction = normalizedAction(command.action);
  const inspectedSteps =
    topAction === 'sequence' && command.steps?.length
      ? command.steps
      : topAction === 'fill' && command.fields?.length
        ? command.fields
        : [command];
  const submitSteps =
    topAction === 'sequence' && command.steps?.length
      ? command.steps.filter((step) => stepKind(step) === 'submit')
      : inspectedSteps;
  let hasDelete = false;
  let hasCredential = false;
  for (const step of inspectedSteps) {
    if (step.dom?.resolved === true) {
      if (step.dom.isDeleteForm === true) hasDelete = true;
      if (step.dom.hasCredentialField === true) hasCredential = true;
    }
  }
  if (hasDelete) return 'delete';
  if (hasCredential) return 'credential';
  const uncertain =
    submitSteps.length === 0 ||
    submitSteps.some(
      (step) =>
        !step.dom ||
        step.dom.resolved !== true ||
        step.dom.unresolved === true ||
        step.dom.inIframe === true ||
        step.dom.role === 'document'
    );
  if (uncertain) return 'uncertain';
  return 'clear';
}

export function stepIsImplicitSubmit(step: ApprovalStepInput, action = normalizedAction(step.action)): boolean {
  if (step.submit === true) return true;
  if (action === 'press') return isEnterKey(step.key);
  if (action === 'type') {
    const extracted = stepValueOf(step);
    return typeof extracted.value === 'string' && hasNewline(extracted.value);
  }
  return false;
}

/** The control the payment probe reads for a step: its ref, else its CSS
 *  selector when pre-resolution was skipped, else what the action acts on (a
 *  key press the focused control, a click by coordinates the element at
 *  `(x, y)`). A target named only by role or name has no node yet: it is
 *  resolved to a ref and read when its step is dispatched. */
function paymentTargetOf(
  step: ApprovalStepInput,
  action = normalizedAction(step.action)
): PaymentEvidenceTarget | null {
  const implicitSubmit = stepIsImplicitSubmit(step, action);
  const ref = typeof step.ref === 'string' && step.ref.trim() ? step.ref.trim() : undefined;
  if (ref) return implicitSubmit ? { ref, implicitSubmit: true } : { ref };
  if (step.target !== undefined && step.target !== null) {
    const selector = typeof step.target.selector === 'string' ? step.target.selector.trim() : '';
    if (selector) {
      const nth = step.target.nth;
      return {
        selector,
        ...(nth && Number.isInteger(nth) && nth > 0 ? { nth } : {}),
        ...(implicitSubmit ? { implicitSubmit: true } : {}),
      };
    }
    return null;
  }
  if (action === 'press' || action === 'type') {
    return implicitSubmit ? { focused: true } : { focused: true, implicitSubmit: false };
  }
  const rawX = (step as { x?: unknown }).x;
  const rawY = (step as { y?: unknown }).y;
  if (typeof rawX === 'number' && Number.isFinite(rawX) && typeof rawY === 'number' && Number.isFinite(rawY)) {
    return { point: { x: rawX, y: rawY } };
  }
  return null;
}

function paymentTargetsForStep(
  step: ApprovalStepInput,
  sequenceSteps?: ApprovalStepInput[],
  stepIndex?: number
): PaymentEvidenceTarget[] {
  if (!stepProbesPayment(step)) return [];
  const targets: PaymentEvidenceTarget[] = [];
  const fields = (step as { fields?: ApprovalStepInput[] }).fields || [];
  if (!fields.length) {
    const target = paymentTargetOf(step);
    if (target) {
      const before =
        'focused' in target && sequenceSteps && stepIndex !== undefined
          ? precedingFocusStep(sequenceSteps, stepIndex)
          : null;
      if (before && 'focused' in target) {
        const ref = typeof before.ref === 'string' ? before.ref.trim() : '';
        const selector = typeof before.target?.selector === 'string' ? before.target.selector.trim() : '';
        const implicit = target.implicitSubmit !== false;
        if (ref) {
          targets.push(implicit ? { ref, implicitSubmit: true } : { ref });
        } else if (selector) {
          const nth = before.target?.nth;
          targets.push({
            selector,
            ...(nth && Number.isInteger(nth) && nth > 0 ? { nth } : {}),
            ...(implicit ? { implicitSubmit: true } : {}),
          });
        } else {
          targets.push(target);
        }
      } else {
        targets.push(target);
      }
    }
  }
  for (const field of fields) {
    const target = paymentTargetOf({ ...field, ...(step.submit === true ? { submit: true } : {}) }, 'fill');
    if (target) targets.push(target);
  }
  return targets;
}

export function paymentTargetsOfCommand(
  command: ApprovalStepInput & { steps?: ApprovalStepInput[]; fields?: ApprovalStepInput[] }
): PaymentEvidenceTarget[] {
  const targets = paymentTargetsForStep(command);
  const steps = command.steps || [];
  steps.forEach((step, index) => {
    targets.push(...paymentTargetsForStep(step, steps, index));
  });
  return targets;
}

export function inspectTargetOfStep(step: ApprovalStepInput): ApprovalInspectTarget | null {
  const action = normalizedAction(step.action);
  const ref = typeof step.ref === 'string' && step.ref.trim() ? step.ref.trim() : undefined;
  const selector = step.target?.selector?.trim() || undefined;
  const name = step.target?.name?.trim() || undefined;
  const role = step.target?.role?.trim() || undefined;
  const nth = step.target?.nth;
  const exact = step.target?.exact === true ? true : undefined;
  const useActive =
    action === 'press' && (isEnterKey(step.key) || isSpaceKey(step.key)) && !ref && !selector && !name && !role;
  const rawX = (step as { x?: unknown }).x;
  const rawY = (step as { y?: unknown }).y;
  const point =
    action === 'click' &&
    !ref &&
    !selector &&
    !name &&
    !role &&
    typeof rawX === 'number' &&
    Number.isFinite(rawX) &&
    typeof rawY === 'number' &&
    Number.isFinite(rawY)
      ? { x: rawX, y: rawY }
      : undefined;
  if (!ref && !selector && !name && !role && !useActive && !point) return null;
  return {
    ...(ref ? { ref } : {}),
    ...(selector ? { selector } : {}),
    ...(nth ? { nth } : {}),
    ...(name ? { name } : {}),
    ...(role ? { role } : {}),
    ...(exact ? { exact } : {}),
    ...(useActive ? { useActive: true } : {}),
    ...(point ? { point } : {}),
  };
}

function stepIsInspectCandidate(step: ApprovalStepInput): boolean {
  const action = normalizedAction(step.action);
  return (
    step.submit === true ||
    (action === 'click' && !isRightClick(step)) ||
    action === 'upload' ||
    (action === 'press' && (isEnterKey(step.key) || isSpaceKey(step.key))) ||
    (action === 'type' && typeof stepValueOf(step).value === 'string' && hasNewline(stepValueOf(step).value))
  );
}

/** Enriches live DOM inspection facts with the trusted ref-set snapshot entry:
 *  keeps a known-good snapshot accessible name rather than letting a noisier
 *  live DOM label override it, and preserves snapshot sensitivity. */
export function enrichDomWithRefSnapshot(
  fp: { name?: string; role?: string; sensitive?: boolean },
  dom: StepDomFacts | null | undefined
): StepDomFacts {
  const snapshotName = (fp.name || '').trim();
  if (dom?.resolved) {
    return {
      ...dom,
      label: snapshotName || dom.label || '',
      text: dom.text || snapshotName || '',
      role: dom.role || fp.role || '',
      sensitive: Boolean(dom.sensitive || fp.sensitive),
      nonSecret: Boolean(dom.nonSecret && !fp.sensitive),
    };
  }
  return {
    resolved: false,
    unresolved: true,
    inIframe: Boolean(dom?.inIframe),
    label: fp.name || '',
    text: fp.name || '',
    role: fp.role || '',
    sensitive: Boolean(fp.sensitive),
    nonSecret: false,
  };
}

function mergeInspected(
  prev: StepDomFacts | null | undefined,
  inspected: StepDomFacts | null | undefined
): StepDomFacts {
  if (inspected && inspected.resolved === true) {
    if (!prev) return inspected;
    return {
      ...inspected,
      label: inspected.label || prev.label || '',
      text: inspected.text || prev.text || '',
      role: inspected.role || prev.role || '',
      sensitive: Boolean(inspected.sensitive || prev.sensitive),
      nonSecret: Boolean(inspected.nonSecret && !prev.sensitive),
    };
  }
  return {
    resolved: false,
    unresolved: true,
    inIframe: Boolean(inspected?.inIframe || prev?.inIframe),
    label: prev?.label || inspected?.label || '',
    text: prev?.text || inspected?.text || '',
    role: prev?.role || inspected?.role || '',
    sensitive: Boolean(prev?.sensitive || inspected?.sensitive),
    nonSecret: false,
  };
}

function resolveReceiverOrigin(
  isUpload: boolean,
  view: ApprovalStepInput & { steps?: ApprovalStepInput[]; fields?: ApprovalStepInput[] },
  pageUrl: string,
  uploadReceiverUrl?: string
): { receiverOrigin: string; receiverUnconfirmed: boolean } {
  if (isUpload) {
    const origin = originOfUrl(uploadReceiverUrl || '');
    return { receiverOrigin: origin, receiverUnconfirmed: !origin };
  }
  const observed: Array<{ exact: string; reg: string }> = [];
  let sawUnresolvedOrOpaque = false;
  const collect = (step: ApprovalStepInput) => {
    const dom = step.dom;
    if (!dom) return;
    if (dom.unresolved === true || dom.inIframe === true) {
      sawUnresolvedOrOpaque = true;
      return;
    }
    if (dom.receiverUrl?.trim()) {
      const exact = originOfUrl(dom.receiverUrl);
      const reg = registrableOrigin(dom.receiverUrl);
      if (!exact || !reg) sawUnresolvedOrOpaque = true;
      else observed.push({ exact, reg });
    }
  };
  const topAction = normalizedAction(view.action);
  if (topAction === 'sequence' && view.steps?.length) {
    let matchedSend = false;
    for (const step of view.steps) {
      if (stepKind(step) !== null) {
        matchedSend = true;
        collect(step);
      }
    }
    if (!matchedSend) {
      for (const step of view.steps) {
        if (stepProbesPayment(step)) collect(step);
      }
    }
  } else if (topAction === 'fill' && view.fields?.length) {
    for (const field of view.fields) collect(field);
  } else {
    collect(view);
  }
  if (sawUnresolvedOrOpaque) {
    return { receiverOrigin: '', receiverUnconfirmed: true };
  }
  if (observed.length > 0) {
    const firstReg = observed[0].reg;
    if (observed.some((entry) => entry.reg !== firstReg)) {
      return { receiverOrigin: '', receiverUnconfirmed: true };
    }
    const firstExact = observed[0].exact;
    const resolved = observed.every((entry) => entry.exact === firstExact) ? firstExact : firstReg;
    return { receiverOrigin: resolved, receiverUnconfirmed: false };
  }
  return { receiverOrigin: originOfUrl(pageUrl), receiverUnconfirmed: false };
}

type UploadFileSnapshot = { path: string; size: number; mtimeMs: number };

async function snapshotUploadFiles(command: BrowserCommand): Promise<UploadFileSnapshot[]> {
  if (!command.paths?.length || command.paths.length > 10)
    throw new Error('upload requires 1–10 approved absolute file paths');
  const files: UploadFileSnapshot[] = [];
  for (const path of command.paths) {
    if (!isAbsolute(path)) throw new Error('upload approval requires absolute file paths');
    const canonical = await realpath(path);
    const info = await stat(canonical);
    if (!info.isFile()) throw new Error('upload approval requires regular files');
    files.push({ path: canonical, size: info.size, mtimeMs: info.mtimeMs });
  }
  command.paths = files.map((file) => file.path);
  return files;
}

async function assertUploadFilesUnchanged(files: UploadFileSnapshot[]): Promise<void> {
  for (const file of files) {
    const info = await stat(file.path);
    if (!info.isFile() || info.size !== file.size || info.mtimeMs !== file.mtimeMs) {
      throw new Error('approved upload file changed; nothing was dispatched');
    }
  }
}

export interface ApprovedSequenceStepBinding {
  /** Per-document node identity key bound for this approved sequence step (non-empty). */
  key: string;
  /** True for a focus-acting step (e.g. Enter after fills) that binds to `document.activeElement` right before its own dispatch. */
  focusBound?: boolean;
  /** Whether the sequence was approved as a payment; dispatch refuses if it escalates to payment. */
  payment: boolean;
}

/** Finds the last target-bearing step in `steps[0..index)` whose element will hold focus when a focus-acting step runs. */
function precedingFocusStep(steps: ApprovalStepInput[], index: number): ApprovalStepInput | null {
  for (let i = index - 1; i >= 0; i--) {
    const prev = steps[i];
    const act = normalizedAction(prev.action);
    if (!['fill', 'type', 'select', 'click'].includes(act)) continue;
    const fields = (prev as { fields?: ApprovalStepInput[] }).fields;
    if (act === 'fill' && Array.isArray(fields) && fields.length > 0) {
      for (let f = fields.length - 1; f >= 0; f--) {
        if (inspectTargetOfStep(fields[f])) return fields[f];
      }
    }
    if (inspectTargetOfStep(prev)) return prev;
  }
  return null;
}

export function createBrowserActionApproval(host: {
  ask(request: BrowserApprovalRequest, signal?: AbortSignal): Promise<boolean>;
  confirmActions?: string;
  denyActions?: string;
  /** Default true: submits, posts and uploads ask. Certain payment floor holds regardless. */
  confirmSubmit?: boolean;
}) {
  function actions(raw = '') {
    const names = raw
      .split(',')
      .map((name) => name.trim())
      .filter(Boolean);
    if (names.some((name) => name !== '*' && !BROWSER_ACTIONS.includes(name))) {
      throw new Error('invalid Browser Use action policy; refusing dispatch');
    }
    return new Set(names);
  }
  async function approve(
    command: BrowserCommand & { dom?: StepDomFacts | null },
    target: () => { url: string; identity: string },
    signal?: AbortSignal,
    uploadReceiver?: () => Promise<UploadReceiverBinding>,
    userWait?: UserWait,
    /** Payment detection of the probed control (payment-evidence.ts);
     *  read for any submit, post, or button-like click/Space, even when confirmSubmit is false. */
    paymentEvidence?: (
      targets: PaymentEvidenceTarget[],
      options?: { recheck?: boolean }
    ) => Promise<boolean | PaymentProbeOutcome>,
    /** Optional live DOM inspector for language-independent submit/button/Enter/Space
     *  classification, positive non-secret detection, receiver URL, and element binding. */
    inspectTargets?: (
      targets: ApprovalInspectTarget[],
      options?: { recheck?: boolean }
    ) => Promise<Array<StepDomFacts | null>>,
    /** Optional ask-time reader for page title, favicon, and target-framed snapshot
     *  of the bound page (invoked lazily only when a card is actually shown). */
    readPageCard?: (
      targetBox?: { rect: ApprovalBox; viewport: ApprovalViewport },
      payment?: boolean
    ) => Promise<BoundPageCardContext | null>
  ): Promise<{
    receiver?: string;
    elementKey?: string;
    payment?: boolean;
    approvedSequenceSteps?: Array<ApprovedSequenceStepBinding | null>;
  }> {
    const denied = actions(host.denyActions);
    const confirmation = actions(host.confirmActions);
    const topAction = normalizedAction(command.action);
    const names = [topAction, ...(command.steps || []).map((step) => normalizedAction(step.action))];
    if (denied.has('*') || names.some((name) => denied.has(name))) {
      throw new Error('Browser Use action is denied by policy; nothing was dispatched');
    }
    // When live DOM inspection runs, ignore any `dom` property carried on the
    // input command so untrusted tool arguments cannot spoof labels or DOM facts.
    const stripDom = <T extends ApprovalStepInput>(step: T): T =>
      inspectTargets ? ({ ...step, dom: undefined } as T) : step;
    const view: ApprovalStepInput & { steps?: ApprovalStepInput[]; fields?: ApprovalStepInput[] } = {
      ...stripDom(command as ApprovalStepInput),
      action: topAction,
      steps: command.steps?.map((step) => ({
        ...stripDom(step as ApprovalStepInput),
        action: normalizedAction(step.action),
      })),
      fields: command.fields?.map((field) => ({
        ...stripDom(field as ApprovalStepInput),
        action: normalizedAction((field as ApprovalStepInput).action) || 'fill',
        ...(command.sensitive === true ? { sensitive: true } : {}),
      })),
    };
    const confirmed = confirmation.has('*') || names.some((name) => confirmation.has(name));
    const boundSpecs: ApprovalInspectTarget[] = [];
    const boundElementKeys: string[] = [];
    const boundStepIndices: Array<number | null> = [];
    const sequenceFocusSteps = new Set<number>();
    const hasCandidate = confirmed || stepIsInspectCandidate(view) || (view.steps || []).some(stepIsInspectCandidate);
    if (inspectTargets && hasCandidate) {
      const slots: Array<{ kind: 'top' } | { kind: 'step'; idx: number } | { kind: 'field'; idx: number }> = [];
      const specs: ApprovalInspectTarget[] = [];
      const topSpec = inspectTargetOfStep(view);
      if (topSpec) {
        slots.push({ kind: 'top' });
        specs.push(topSpec);
      } else if (view.action === 'click') {
        view.dom = mergeInspected(view.dom, null);
      }
      const steps = view.steps || [];
      for (let idx = 0; idx < steps.length; idx++) {
        const step = steps[idx];
        let spec = inspectTargetOfStep(step);
        // Rule 5: a focus-acting step (Enter/Space after fills/clicks) in a sequence binds to the preceding focused target,
        // not to whatever happened to hold focus before step 1 ran.
        if (spec?.useActive) {
          const prevTargetStep = precedingFocusStep(steps, idx);
          const prevSpec = prevTargetStep ? inspectTargetOfStep(prevTargetStep) : null;
          if (prevSpec && !prevSpec.useActive) {
            spec = prevSpec;
            sequenceFocusSteps.add(idx);
          }
        }
        if (spec) {
          slots.push({ kind: 'step', idx });
          specs.push(spec);
        } else if (step.action === 'click') {
          step.dom = mergeInspected(step.dom, null);
        }
      }
      const fields = view.fields || [];
      for (let idx = 0; idx < fields.length; idx++) {
        const spec = inspectTargetOfStep(fields[idx]);
        if (spec) {
          slots.push({ kind: 'field', idx });
          specs.push(spec);
        }
      }
      if (specs.length) {
        const inspected = await inspectTargets(specs).catch((error) => {
          if (error instanceof RefRecoveryStopError || signal?.aborted) throw error;
          return specs.map(() => null);
        });
        for (let i = 0; i < slots.length; i++) {
          const slot = slots[i];
          const item = slot.kind === 'top' ? view : slot.kind === 'step' ? steps[slot.idx] : fields[slot.idx];
          if (!item) continue;
          const merged = mergeInspected(item.dom, inspected[i]);
          item.dom = merged;
          if (merged.sensitive) item.sensitive = true;
          // Bind every non-deferred target so recheck immediately before dispatch verifies node identity.
          boundSpecs.push(specs[i]);
          boundElementKeys.push(merged.resolved ? merged.elementKey || '' : '');
          boundStepIndices.push(slot.kind === 'step' ? slot.idx : null);
        }
      }
    }
    const kindsOfSteps = submitKinds(view);
    const hasSubmitSteps = kindsOfSteps.length > 0;
    const probesPayment = [view, ...(view.steps || [])].some(stepProbesPayment);
    const submits = host.confirmSubmit !== false && hasSubmitSteps;
    const isUpload = topAction === 'upload';
    const uploads = host.confirmSubmit !== false && isUpload;
    const paymentFloorOnly = !submits && !uploads && !confirmed && probesPayment;
    if (!submits && !uploads && !confirmed && !paymentFloorOnly) return {};

    const runPaymentProbe = async (
      targets: PaymentEvidenceTarget[],
      options?: { recheck?: boolean }
    ): Promise<PaymentProbeOutcome> => {
      if (!paymentEvidence) return { payment: false, failed: false };
      try {
        const raw = options ? await paymentEvidence(targets, options) : await paymentEvidence(targets);
        if (typeof raw === 'boolean') return { payment: raw, failed: false };
        if (raw && typeof raw === 'object') {
          return { payment: raw.payment === true, failed: raw.failed === true };
        }
        return { payment: false, failed: true };
      } catch (error) {
        if (error instanceof RefRecoveryStopError || signal?.aborted) throw error;
        return { payment: false, failed: true };
      }
    };

    const isSequence = topAction === 'sequence' && Boolean(view.steps?.length);
    const seqSteps = isSequence ? view.steps || [] : [];
    const stepProbes: PaymentProbeOutcome[] = [];
    const stepPaymentTargets: PaymentEvidenceTarget[][] = [];
    let singlePaymentTargets: PaymentEvidenceTarget[] = [];
    let singleProbe: PaymentProbeOutcome = { payment: false, failed: false };

    if (probesPayment) {
      if (isSequence) {
        for (let idx = 0; idx < seqSteps.length; idx++) {
          if (!stepProbesPayment(seqSteps[idx])) {
            stepPaymentTargets.push([]);
            stepProbes.push({ payment: false, failed: false });
            continue;
          }
          const targets = paymentTargetsForStep(seqSteps[idx], seqSteps, idx);
          stepPaymentTargets.push(targets);
          stepProbes.push(await runPaymentProbe(targets));
        }
      } else {
        singlePaymentTargets = paymentTargetsForStep(view);
        singleProbe = await runPaymentProbe(singlePaymentTargets);
      }
    }

    const unattended = command.unattended_run === true;
    const stepPaymentAt = (idx: number): boolean => stepProbes[idx]?.payment === true;
    const paymentIndices = seqSteps.map((_, idx) => (stepPaymentAt(idx) ? idx : -1)).filter((idx) => idx >= 0);
    const splitSequence = isSequence && paymentIndices.length > 1;
    const coverEnd = splitSequence ? paymentIndices[0] : seqSteps.length - 1;

    if (isSequence) {
      for (let idx = 0; idx <= coverEnd && idx < seqSteps.length; idx++) {
        const probe = stepProbes[idx];
        if (stepProbesPayment(seqSteps[idx]) && probe?.failed && !probe.payment) {
          throw new Error(PAYMENT_CHECK_FAILED);
        }
      }
    } else if (probesPayment && singleProbe.failed && !singleProbe.payment) {
      throw new Error(PAYMENT_CHECK_FAILED);
    }

    const payment = isSequence ? paymentIndices.length > 0 : singleProbe.payment;
    if (paymentFloorOnly && !payment) return {};

    const cardView = splitSequence ? { ...view, steps: seqSteps.slice(0, coverEnd + 1) } : view;
    const cardKindsOfSteps = splitSequence ? submitKinds(cardView) : kindsOfSteps;
    const cardHasSubmitSteps = cardKindsOfSteps.length > 0;
    const cardProbesPayment = splitSequence
      ? [cardView, ...(cardView.steps || [])].some(stepProbesPayment)
      : probesPayment;
    const cardSubmits = host.confirmSubmit !== false && cardHasSubmitSteps;
    const cardConfirmed =
      confirmation.has('*') ||
      [topAction, ...(cardView.steps || []).map((step) => normalizedAction(step.action))].some((name) =>
        confirmation.has(name)
      );
    const cardPaymentFloorOnly = !cardSubmits && !uploads && !cardConfirmed && cardProbesPayment;

    const cardBoundSpecs: ApprovalInspectTarget[] = [];
    const cardBoundKeys: string[] = [];
    for (let i = 0; i < boundSpecs.length; i++) {
      const idx = boundStepIndices[i];
      if (!splitSequence || idx === null || idx <= coverEnd) {
        cardBoundSpecs.push(boundSpecs[i]);
        cardBoundKeys.push(boundElementKeys[i]);
      }
    }
    const cardPaymentTargets = isSequence ? stepPaymentTargets.slice(0, coverEnd + 1).flat() : singlePaymentTargets;

    const effectiveSubmitKinds: Array<'submit' | 'post'> = cardKindsOfSteps.length
      ? cardKindsOfSteps
      : cardProbesPayment
        ? ['post']
        : [];
    const kinds: BrowserApprovalKind[] = cardSubmits || cardPaymentFloorOnly ? [...effectiveSubmitKinds] : [];
    if (uploads) kinds.push('upload');
    if (cardConfirmed) kinds.push('confirm');
    const submitRisk = computeSubmitRisk(cardView, kinds);
    const files = isUpload ? await snapshotUploadFiles(command) : [];
    const receiver = isUpload ? await uploadReceiver?.() : undefined;
    const original = target();
    const { receiverOrigin, receiverUnconfirmed } = resolveReceiverOrigin(
      isUpload,
      cardView,
      original.url,
      receiver?.url
    );
    const serialized = JSON.stringify(command);
    if (signal?.aborted) throw signal.reason || new Error('approval cancelled');
    const releaseWait = userWait?.begin();
    let allowed: boolean;
    try {
      const steps = buildApprovalSteps(cardView);
      const details = describeApprovalDetails(cardView);
      const formFields = collectClickOnlyFormFields(cardView);
      const targetBox = primaryTargetBox(cardView);
      const cardTargetBox = targetBox ? { rect: targetBox.rect, viewport: targetBox.viewport } : undefined;
      allowed = await host.ask(
        {
          action: topAction,
          url: original.url,
          sessionId: command.session_id || '',
          target: describeApprovalTargets(cardView),
          steps,
          ...(details ? { details } : {}),
          ...(formFields.length ? { formFields } : {}),
          ...(readPageCard ? { captureCard: () => readPageCard(cardTargetBox, payment) } : {}),
          paths: command.paths || [],
          kinds,
          submitRisk,
          ...(command.session_life ? { sessionLife: command.session_life } : {}),
          ...(payment ? { payment: true } : {}),
          ...(unattended ? { unattended: true, unattendedAgent: String(command.unattended_agent || '').trim() } : {}),
          ...(receiverOrigin ? { receiverOrigin } : {}),
          ...(receiverUnconfirmed ? { receiverUnconfirmed: true } : {}),
          ...(files.length
            ? {
                files: files.map(({ path, size }) => ({ path, size })),
                receiverOrigin,
              }
            : {}),
        },
        signal
      );
    } finally {
      releaseWait?.();
    }
    if (signal?.aborted) throw signal.reason || new Error('approval cancelled');
    const current = target();
    if (!allowed) throw new Error(browserNotApproved());
    if (
      current.identity !== original.identity ||
      current.url !== original.url ||
      JSON.stringify(command) !== serialized
    ) {
      throw new Error(TARGET_CHANGED);
    }
    await assertUploadFilesUnchanged(files);
    // A target that was resolved when the person was asked must still be that
    // node; one that was not (its key is empty) was shown by what the command
    // names, and the command is bound above.
    if (inspectTargets && cardBoundKeys.some((key) => key)) {
      const rechecked = await inspectTargets(cardBoundSpecs, { recheck: true }).catch(() =>
        cardBoundSpecs.map(() => null)
      );
      const currentKeys = rechecked.map((dom) => (dom?.resolved ? dom.elementKey || '' : ''));
      if (
        currentKeys.length !== cardBoundKeys.length ||
        cardBoundKeys.some((key, idx) => key && key !== currentKeys[idx])
      ) {
        throw new Error(TARGET_CHANGED);
      }
    }
    // Payment is re-evaluated at dispatch; escalation to payment or a failed
    // payment check on any probed step blocks dispatch.
    if (cardProbesPayment && paymentEvidence) {
      const liveProbe = await runPaymentProbe(cardPaymentTargets, { recheck: true });
      if (liveProbe.payment && !payment) {
        throw new Error(TARGET_CHANGED);
      }
      if (liveProbe.failed && !liveProbe.payment && (unattended || !payment)) {
        throw new Error(PAYMENT_CHECK_FAILED);
      }
    }
    if (signal?.aborted || target().identity !== original.identity || target().url !== original.url)
      throw new Error('approval target changed before dispatch');
    if (receiver && (!receiver.key.trim() || (await uploadReceiver?.())?.key !== receiver.key)) {
      throw new Error(TARGET_CHANGED);
    }
    const approvedSequenceSteps = isSequence
      ? seqSteps.map((step, idx): ApprovedSequenceStepBinding | null => {
          if (idx > coverEnd) return null;
          const stepPayment = stepPaymentAt(idx);
          const covered =
            stepKind(step) !== null ||
            (stepPayment && stepProbesPayment(step)) ||
            confirmation.has('*') ||
            confirmation.has(normalizedAction(step.action));
          return covered
            ? {
                key: step.dom?.resolved ? step.dom.elementKey || '' : '',
                ...(sequenceFocusSteps.has(idx) ? { focusBound: true } : {}),
                payment: stepPayment,
              }
            : null;
        })
      : undefined;
    const elementKey = view.dom?.resolved && view.dom.elementKey ? view.dom.elementKey : undefined;
    return {
      receiver: receiver?.key,
      ...(elementKey ? { elementKey } : {}),
      payment,
      ...(approvedSequenceSteps ? { approvedSequenceSteps } : {}),
    };
  }
  return { approve };
}
