/** Payment detection for Browser Use approval steps:
 *  returns `true` only when a probed control activates a narrow order-confirming
 *  control with or without card evidence (`commitLabel`), or a card-page pay
 *  control (`payLabel`) alongside visible card/processor evidence on the page
 *  (`pageCardEvidence`, own form or elsewhere). Card fields in the control's
 *  own form alone do not make a non-pay submitter a payment. Entering a
 *  checkout flow ("Check out", "Proceed to checkout", "Buy now", "장바구니",
 *  "주문서 작성", etc.) is not a payment.
 *
 *  Certain payments ask every time, are never rememberable, and are refused
 *  unattended. A failed payment check is reported via `failed: true` so
 *  callers fail closed on probed steps by refusing dispatch and reporting the
 *  page-read failure. */
import { APPROVAL_RULES } from './approval-inspect';
import { loadBrowserPageAsset } from './page-asset-loader';
import { RefRecoveryStopError } from './reply-ref-recovery';

export const PAYMENT_PROCESSOR_FRAME_HOSTS: readonly string[] = APPROVAL_RULES.paymentProcessorFrameHosts;

/** The control of a step the payment probe reads: the element the ref the step
 *  is dispatched on names; a CSS selector when pre-resolution was skipped;
 *  `focused` for a key press (Enter submits forms, Space activates buttons);
 *  `point` for a click by viewport coordinates (resolves through same-origin
 *  and cross-origin frames to the clicked element); or `unresolved` when no
 *  probeable locator exists for a step that must be checked. */
export type PaymentEvidenceTarget =
  | { ref: string; implicitSubmit?: boolean }
  | { selector: string; nth?: number; implicitSubmit?: boolean }
  | { focused: true; implicitSubmit?: boolean }
  | { point: { x: number; y: number } }
  | { unresolved: true };

export interface PaymentProbeOutcome {
  payment: boolean;
  failed: boolean;
}

/** Resolves a main-frame viewport point inside a cross-origin child frame to
 *  that child frame's evaluator and frame-local coordinates. */
export type PointFrameResolver = (point: {
  x: number;
  y: number;
}) => Promise<{ evaluate: (expression: string) => Promise<unknown>; point: { x: number; y: number } } | null>;

interface Probe {
  pageCardEvidence: boolean;
  resolved: Array<{ commitLabel: boolean; payLabel: boolean }>;
  inIframe: boolean;
}

const ACCESSIBLE_NAME_SOURCE = loadBrowserPageAsset('accessible-name.js');
const PAYMENT_EVIDENCE_SOURCE = loadBrowserPageAsset('payment-evidence.js')
  .replace('__MIXDOG_ACCNAME__', () => ACCESSIBLE_NAME_SOURCE)
  .replace('__MIXDOG_HOSTS__', () => JSON.stringify(PAYMENT_PROCESSOR_FRAME_HOSTS))
  .replace('__MIXDOG_COMMIT_LABEL__', () => JSON.stringify(APPROVAL_RULES.commitControlLabel))
  .replace('__MIXDOG_CARD_PAGE_PAY_LABEL__', () => JSON.stringify(APPROVAL_RULES.cardPagePayLabel))
  .replace('__MIXDOG_CHECKOUT_ENTRY_LABEL__', () => JSON.stringify(APPROVAL_RULES.checkoutEntryLabel));

function paymentEvidenceSource(mode: string): string {
  return PAYMENT_EVIDENCE_SOURCE.replace('__MIXDOG_TARGET__', () => mode);
}

/** The expression read in every frame: the control that holds focus when the
 *  step names none (`focused`, with `implicitSubmit` distinguishing Enter from
 *  Space), else only the frame's own card evidence. */
export function paymentEvidenceExpression(focused: boolean, implicitSubmit = true): string {
  const mode = focused ? (implicitSubmit ? 'null' : "'__focused_activate__'") : "'__page_card__'";
  return paymentEvidenceSource(mode);
}

/** The function called on the element a ref names. */
export function paymentEvidenceRefFunction(implicitSubmit = false): string {
  return `function() { return ${paymentEvidenceSource(implicitSubmit ? "'__this_submit__'" : "'__this__'")}; }`;
}

/** The expression evaluated in a frame to inspect the control at frame-local viewport coordinates `(x, y)`. */
export function paymentEvidencePointExpression(x: number, y: number): string {
  return paymentEvidenceSource(JSON.stringify({ x, y }));
}

/** The expression evaluated in a frame to inspect the control addressed by a CSS selector. */
export function paymentEvidenceSelectorExpression(selector: string, nth?: number, implicitSubmit = false): string {
  return paymentEvidenceSource(
    JSON.stringify({
      selector,
      ...(nth && Number.isInteger(nth) && nth > 0 ? { nth } : {}),
      ...(implicitSubmit ? { implicitSubmit: true } : {}),
    })
  );
}

/** What a frame or a ref answered; null for anything but the probe's own record. */
function parseProbe(raw: unknown): Probe | null {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return null;
  const rec = raw as Record<string, unknown>;
  if (typeof rec.pageCardEvidence !== 'boolean' || !Array.isArray(rec.resolved)) return null;
  const resolved: Probe['resolved'] = [];
  for (const item of rec.resolved) {
    if (!item || typeof item !== 'object') return null;
    const r = item as Record<string, unknown>;
    resolved.push({ commitLabel: r.commitLabel === true, payLabel: r.payLabel === true });
  }
  return { pageCardEvidence: rec.pageCardEvidence, resolved, inIframe: rec.inIframe === true };
}

/** Payment probe across frames and targets. Returns `{ payment, failed }` where
 *  `payment` is true on certain payment (`commitLabel || (payLabel && anyPageCard)`)
 *  and `failed` is true only when a failed read could change the answer (a
 *  target's own read failed, or a frame page-card read failed while a resolved
 *  control has `payLabel` and no card evidence was observed elsewhere). */
export async function probePagePayment(
  evaluate: (expression: string) => Promise<unknown>,
  targets: PaymentEvidenceTarget[],
  childEvaluators: Array<(expression: string) => Promise<unknown>> = [],
  callRef?: (ref: string, declaration: string) => Promise<unknown>,
  resolvePointFrame?: PointFrameResolver
): Promise<PaymentProbeOutcome> {
  if (!targets.length) return { payment: false, failed: false };
  const focusedTargets = targets.filter(
    (target): target is { focused: true; implicitSubmit?: boolean } => 'focused' in target
  );
  const hasFocusedSubmit = focusedTargets.some((target) => target.implicitSubmit !== false);
  const hasFocusedActivate = focusedTargets.some((target) => target.implicitSubmit === false);
  const focusedExpressions: string[] = [];
  if (hasFocusedSubmit) focusedExpressions.push(paymentEvidenceExpression(true, true));
  if (hasFocusedActivate) focusedExpressions.push(paymentEvidenceExpression(true, false));
  const needsPageCardPass = !focusedExpressions.length && targets.some((t) => 'ref' in t || 'point' in t);

  let anyPageCard = false;
  let targetFailed = false;
  let pageCardFailed = false;
  const items: Probe['resolved'] = [];
  const allFrames = [evaluate, ...childEvaluators];

  for (const expression of focusedExpressions) {
    let exprResolved = false;
    let exprAnyFailed = false;
    for (const run of allFrames) {
      const probe = parseProbe(await run(expression).catch(() => null));
      if (!probe) {
        exprAnyFailed = true;
        pageCardFailed = true;
        continue;
      }
      // Focus sits in a frame this document cannot read: unless that frame answers itself, the control is unknown.
      exprAnyFailed ||= probe.inIframe;
      anyPageCard ||= probe.pageCardEvidence;
      if (probe.resolved.length > 0) {
        exprResolved = true;
        items.push(...probe.resolved);
      }
    }
    if (!exprResolved && exprAnyFailed) {
      targetFailed = true;
    }
  }
  if (needsPageCardPass) {
    const pageCardExpr = paymentEvidenceExpression(false);
    for (const run of allFrames) {
      const probe = parseProbe(await run(pageCardExpr).catch(() => null));
      if (!probe) {
        pageCardFailed = true;
        continue;
      }
      anyPageCard ||= probe.pageCardEvidence;
      items.push(...probe.resolved);
    }
  }
  const clickRefDecl = paymentEvidenceRefFunction(false);
  const submitRefDecl = paymentEvidenceRefFunction(true);
  for (const target of targets) {
    if ('unresolved' in target) {
      targetFailed = true;
    } else if ('ref' in target) {
      if (!callRef) {
        targetFailed = true;
        continue;
      }
      const decl = target.implicitSubmit === true ? submitRefDecl : clickRefDecl;
      let raw: unknown = null;
      try {
        raw = await callRef(target.ref, decl);
      } catch (error) {
        if (error instanceof RefRecoveryStopError) throw error;
        raw = null;
      }
      const probe = parseProbe(raw);
      if (!probe || probe.resolved.length === 0) {
        targetFailed = true;
        continue;
      }
      anyPageCard ||= probe.pageCardEvidence;
      items.push(...probe.resolved);
    } else if ('selector' in target) {
      const expr = paymentEvidenceSelectorExpression(target.selector, target.nth, target.implicitSubmit === true);
      let matched = false;
      for (const run of allFrames) {
        const probe = parseProbe(await run(expr).catch(() => null));
        if (!probe) {
          pageCardFailed = true;
          continue;
        }
        anyPageCard ||= probe.pageCardEvidence;
        if (probe.resolved.length > 0) {
          matched = true;
          items.push(...probe.resolved);
        }
      }
      if (!matched) {
        targetFailed = true;
      }
    } else if ('point' in target) {
      const { x, y } = target.point;
      if (!Number.isFinite(x) || !Number.isFinite(y)) {
        targetFailed = true;
        continue;
      }
      const topProbe = parseProbe(await evaluate(paymentEvidencePointExpression(x, y)).catch(() => null));
      if (!topProbe) {
        targetFailed = true;
        continue;
      }
      anyPageCard ||= topProbe.pageCardEvidence;
      items.push(...topProbe.resolved);
      if (topProbe.inIframe) {
        if (!resolvePointFrame) {
          targetFailed = true;
          continue;
        }
        const inner = await resolvePointFrame({ x, y }).catch(() => null);
        if (!inner) {
          targetFailed = true;
          continue;
        }
        const childProbe = parseProbe(
          await inner.evaluate(paymentEvidencePointExpression(inner.point.x, inner.point.y)).catch(() => null)
        );
        if (!childProbe || childProbe.inIframe || childProbe.resolved.length === 0) {
          targetFailed = true;
          continue;
        }
        anyPageCard ||= childProbe.pageCardEvidence;
        items.push(...childProbe.resolved);
      } else if (topProbe.resolved.length === 0) {
        targetFailed = true;
      }
    }
  }
  const payment = items.some((item) => item.commitLabel || (item.payLabel && anyPageCard));
  const needsPageCard = !payment && !anyPageCard && items.some((item) => item.payLabel && !item.commitLabel);
  return {
    payment,
    failed: !payment && (targetFailed || (pageCardFailed && needsPageCard)),
  };
}

/** Boolean convenience wrapper returning `probePagePayment(...).payment`. */
export async function pageHasPayment(
  evaluate: (expression: string) => Promise<unknown>,
  targets: PaymentEvidenceTarget[],
  childEvaluators: Array<(expression: string) => Promise<unknown>> = [],
  callRef?: (ref: string, declaration: string) => Promise<unknown>,
  resolvePointFrame?: PointFrameResolver
): Promise<boolean> {
  return (await probePagePayment(evaluate, targets, childEvaluators, callRef, resolvePointFrame)).payment;
}
