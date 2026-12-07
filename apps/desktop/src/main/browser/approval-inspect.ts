/** Inspection of browser approval targets (on the element a ref names, or the focused one): human-readable
 *  labels, positive non-secret field identification, button-like / submit /
 *  navigating-link semantics, receiver URL (including default submitter
 *  `formaction`), and node identity binding. */
import { loadBrowserPageAsset } from './page-asset-loader';

interface ApprovalRulesAsset {
  postControlName: string;
  commitControlLabel: string;
  cardPagePayLabel: string;
  checkoutEntryLabel: string;
  sensitiveFieldName: string;
  cardNumberValue: string;
  selectorValueAttr: string;
  lowRiskStepActions: readonly string[];
  paymentProcessorFrameHosts: readonly string[];
}

export const APPROVAL_RULES: ApprovalRulesAsset = JSON.parse(loadBrowserPageAsset('approval-rules.json'));

export interface ApprovalInspectTarget {
  nodeId?: string;
  ref?: string;
  selector?: string;
  nth?: number;
  name?: string;
  role?: string;
  exact?: boolean;
  useActive?: boolean;
  point?: { x: number; y: number };
}

export interface InspectedFormField {
  label: string;
  value: string;
  masked: boolean;
  sensitive: boolean;
  nonSecret: boolean;
}

export interface StepDomFacts {
  resolved?: boolean;
  unresolved?: boolean;
  inIframe?: boolean;
  label?: string;
  text?: string;
  role?: string;
  sensitive?: boolean;
  nonSecret?: boolean;
  isSubmitControl?: boolean;
  isButtonLike?: boolean;
  isNavigatingLink?: boolean;
  hasCredentialField?: boolean;
  isDeleteForm?: boolean;
  receiverUrl?: string;
  elementKey?: string;
  rect?: { x: number; y: number; width: number; height: number };
  viewport?: { width: number; height: number };
  formFields?: InspectedFormField[];
}

const ACCESSIBLE_NAME_SOURCE = loadBrowserPageAsset('accessible-name.js');
const APPROVAL_INSPECT_SOURCE = loadBrowserPageAsset('approval-inspect.js')
  .replace('__MIXDOG_ACCNAME__', () => ACCESSIBLE_NAME_SOURCE)
  .replace('__MIXDOG_SECRET_FIELD__', JSON.stringify(APPROVAL_RULES.sensitiveFieldName))
  .replace('__MIXDOG_CARD_NUMBER__', JSON.stringify(APPROVAL_RULES.cardNumberValue));

export function approvalInspectExpression(targets: ApprovalInspectTarget[]): string {
  return APPROVAL_INSPECT_SOURCE.replace('__MIXDOG_STEPS__', JSON.stringify(targets));
}

/** Isolated-world expression that scans one frame (and its shadow DOM / same-origin
 *  child frames) for any visible populated sensitive field using the exact
 *  sensitivity rules of `approval-inspect.js`. */
function approvalSensitiveScanExpression(): string {
  return APPROVAL_INSPECT_SOURCE.replace('__MIXDOG_STEPS__', '"__scan_sensitive__"');
}

interface SensitiveFrameScan {
  hasPopulatedSensitive: boolean;
  unreadableFrames: number;
}

function parseSensitiveScanResult(raw: unknown): SensitiveFrameScan | null {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return null;
  const rec = raw as Record<string, unknown>;
  if (typeof rec.hasPopulatedSensitive !== 'boolean') return null;
  const unreadableFrames =
    typeof rec.unreadableFrames === 'number' && Number.isFinite(rec.unreadableFrames) && rec.unreadableFrames > 0
      ? Math.floor(rec.unreadableFrames)
      : 0;
  return { hasPopulatedSensitive: rec.hasPopulatedSensitive, unreadableFrames };
}

/** Returns true when a snapshot must be withheld: any frame holds a visible
 *  populated sensitive field or any frame cannot be read. Fails closed on
 *  evaluation errors. */
export async function hasSensitiveSnapshotRisk(
  evaluateFrames: (expression: string, signal?: AbortSignal) => Promise<unknown[]>,
  options: { payment?: boolean; signal?: AbortSignal } = {}
): Promise<boolean> {
  let rawResults: unknown[];
  try {
    rawResults = await evaluateFrames(approvalSensitiveScanExpression(), options.signal);
  } catch {
    return true;
  }
  if (!Array.isArray(rawResults) || rawResults.length === 0) return true;
  let totalUnreadable = 0;
  for (const raw of rawResults) {
    const parsed = parseSensitiveScanResult(raw);
    if (!parsed || parsed.hasPopulatedSensitive) return true;
    totalUnreadable += parsed.unreadableFrames;
  }
  const readChildFrames = Math.max(0, rawResults.length - 1);
  if (totalUnreadable > readChildFrames) return true;
  return false;
}

/** Isolated-world function declaration that inspects `this` directly via `callRef`
 *  in the exact frame/realm dispatch acts in. */
export function approvalInspectRefFunction(): string {
  const body = APPROVAL_INSPECT_SOURCE.replace('__MIXDOG_STEPS__', 'null');
  return `function() { return ${body}; }`;
}

export const READ_REF_NODE_IDENTITY_FN =
  "function() { const reg = typeof globalThis !== 'undefined' && globalThis[Symbol.for('mixdog.approval.nodes')]; return (this && this.isConnected && reg && reg.ids && reg.ids.get(this)) || ''; }";

function parseRect(raw: unknown): StepDomFacts['rect'] {
  if (!raw || typeof raw !== 'object') return undefined;
  const r = raw as Record<string, unknown>;
  const x = Number(r.x);
  const y = Number(r.y);
  const width = Number(r.width);
  const height = Number(r.height);
  if (![x, y, width, height].every(Number.isFinite) || width <= 0 || height <= 0) return undefined;
  return { x, y, width, height };
}

function parseViewport(raw: unknown): StepDomFacts['viewport'] {
  if (!raw || typeof raw !== 'object') return undefined;
  const v = raw as Record<string, unknown>;
  const width = Number(v.width);
  const height = Number(v.height);
  if (!Number.isFinite(width) || !Number.isFinite(height) || width <= 0 || height <= 0) return undefined;
  return { width, height };
}

function parseFormFields(raw: unknown): InspectedFormField[] | undefined {
  if (!Array.isArray(raw) || !raw.length) return undefined;
  const out: InspectedFormField[] = [];
  for (const entry of raw) {
    if (!entry || typeof entry !== 'object') continue;
    const rec = entry as Record<string, unknown>;
    const value = typeof rec.value === 'string' ? rec.value : '';
    if (!value) continue;
    out.push({
      label: typeof rec.label === 'string' ? rec.label : '',
      value,
      masked: rec.masked === true,
      sensitive: rec.sensitive === true,
      nonSecret: rec.nonSecret === true,
    });
  }
  return out.length ? out : undefined;
}

export function parseInspectedDomFacts(item: unknown): StepDomFacts | null {
  if (!item || typeof item !== 'object') return null;
  const rec = item as Record<string, unknown>;
  const elementKey = typeof rec.elementKey === 'string' ? rec.elementKey : '';
  if (rec.resolved !== true || !elementKey) {
    return { resolved: false, unresolved: true, inIframe: rec.inIframe === true };
  }
  const rect = parseRect(rec.rect);
  const viewport = rect ? parseViewport(rec.viewport) : undefined;
  const formFields = parseFormFields(rec.formFields);
  return {
    resolved: true,
    unresolved: false,
    inIframe: false,
    label: typeof rec.label === 'string' ? rec.label : '',
    text: typeof rec.text === 'string' ? rec.text : '',
    role: typeof rec.role === 'string' ? rec.role : '',
    sensitive: rec.sensitive === true,
    nonSecret: rec.nonSecret === true,
    isSubmitControl: rec.isSubmitControl === true,
    isButtonLike: rec.isButtonLike === true,
    isNavigatingLink: rec.isNavigatingLink === true,
    hasCredentialField: rec.hasCredentialField === true,
    isDeleteForm: rec.isDeleteForm === true,
    receiverUrl: typeof rec.receiverUrl === 'string' ? rec.receiverUrl : '',
    elementKey,
    ...(rect ? { rect } : {}),
    ...(viewport ? { viewport } : {}),
    ...(formFields ? { formFields } : {}),
  };
}

export async function inspectApprovalTargets(
  evaluate: (expression: string) => Promise<unknown>,
  targets: ApprovalInspectTarget[],
  childEvaluators: Array<(expression: string) => Promise<unknown>> = [],
  resolvePointFrame?: (point: {
    x: number;
    y: number;
  }) => Promise<{ evaluate: (expression: string) => Promise<unknown>; point: { x: number; y: number } } | null>
): Promise<Array<StepDomFacts | null>> {
  if (!targets.length) return [];
  const expr = approvalInspectExpression(targets);
  let results: Array<StepDomFacts | null>;
  try {
    const raw = await evaluate(expr);
    results = Array.isArray(raw) ? targets.map((_, idx) => parseInspectedDomFacts(raw[idx])) : targets.map(() => null);
  } catch {
    results = targets.map(() => null);
  }
  const needsChild = (idx: number): boolean => {
    if (targets[idx]?.point || results[idx]?.resolved === true) return false;
    return !targets[idx]?.useActive || results[idx]?.inIframe === true;
  };
  if (childEvaluators.length && targets.some((_, idx) => needsChild(idx))) {
    for (const evalChild of childEvaluators) {
      if (!targets.some((_, idx) => needsChild(idx))) break;
      try {
        const raw = await evalChild(expr);
        if (!Array.isArray(raw)) continue;
        for (let idx = 0; idx < targets.length; idx++) {
          if (!needsChild(idx)) continue;
          const parsed = parseInspectedDomFacts(raw[idx]);
          if (parsed?.resolved === true) results[idx] = parsed;
          else if (parsed?.inIframe && !results[idx]) results[idx] = parsed;
        }
      } catch {
        // Child frame unreachable -> leaves unresolved slots null so classifier asks conservatively.
      }
    }
  }
  // Resolve coordinate clicks that landed on a cross-origin iframe into that child frame's inner element.
  if (resolvePointFrame) {
    for (let idx = 0; idx < targets.length; idx++) {
      const pt = targets[idx]?.point;
      if (!pt || results[idx]?.resolved === true || results[idx]?.inIframe !== true) continue;
      try {
        const inner = await resolvePointFrame(pt);
        if (!inner) continue;
        const innerRaw = await inner.evaluate(approvalInspectExpression([{ point: inner.point }]));
        const innerParsed = Array.isArray(innerRaw) ? parseInspectedDomFacts(innerRaw[0]) : null;
        if (innerParsed?.resolved === true) results[idx] = innerParsed;
      } catch {
        // Unreadable child frame leaves the slot unresolved/inIframe.
      }
    }
  }
  return results;
}
