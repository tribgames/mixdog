import { AlertCircle, ChevronDown, ExternalLink, RotateCcw, X } from 'lucide-react';
import { type ReactNode, useRef } from 'react';
// @ts-expect-error Shared runtime module is plain ESM.
import { describeError, safeErrorDetails } from '../../../../packages/protocol-client/src/rows/error-presentation.mjs';
import { displayErrorMessage, withoutErrorTrailer } from '../shared/coded-error';
import { emptyStateHost } from './empty-state-host';
import { t } from './i18n';
import {
  localizeDiskCriticalError,
  localizeDreaminaCreditLimitError,
  localizeErrorCopy,
  localizeErrorRecovery,
  localizeToolSurfaceError,
} from './error-notice-copy';
import { classifyGeneralError, localizeCodedError } from './localized-error';
import { localizeOAuthFailure } from './oauth-failure-copy';
import { useAnnouncedDisclosure } from './transcript-disclosure-toggle';
import { turnFailureParts } from './transcript-failure-text';
import { WordedError } from './worded-error';

export { describeError, safeErrorDetails };

/** The failure as ErrorNotice reads it: the persisted provider-kind descriptor
 *  rides along with the text so only legacy items are classified from wording. */
export function errorWithKind(text: string, errorKind: unknown): unknown {
  return errorKind && typeof errorKind === 'object' ? { message: text, errorKind } : text;
}

/** The message a failure carried, without Electron's IPC envelope
 *  (`Error invoking remote method '…': Error: …`). */
export function errorMessageText(reason: unknown): string {
  return safeErrorDetails(displayErrorMessage(reason))
    .replace(/^(?:Error invoking remote method ['"][^'"]+['"]:\s*)?(?:Error:\s*)?/i, '')
    .trim();
}

/** What a screen's notice holds: its own translated sentence, or that
 *  sentence with the raw cause behind details, or (no sentence) a raw failure
 *  that heads with the copy for its type, or with `failed` (the action that
 *  failed) when its type is unknown. */
export type ScreenNotice = string | { summary?: string; recovery?: string; failed?: string; error: unknown };

export function screenNoticeProps(notice: ScreenNotice): {
  summary?: string;
  recovery?: string;
  failed?: string;
  error?: unknown;
} {
  return typeof notice === 'string' ? { summary: notice } : notice;
}

/** The notice's text as one string: its sentence, or the raw failure's message. */
export function screenNoticeText(notice: ScreenNotice): string {
  return typeof notice === 'string' ? notice : errorMessageText(notice.error);
}

/** A raw failure nobody worded, or '' for none. */
export function rawNotice(error: unknown): ScreenNotice {
  return error ? { error } : '';
}

export { WordedError };

/** A caught failure as a notice: a WordedError's sentence, else the raw
 *  failure, headed by `failed` when its type is unknown; an unknown type with
 *  no `failed` reads its own text as it is. */
export function caughtNotice(reason: unknown, failed?: string): ScreenNotice {
  if (reason instanceof WordedError) return reason.message;
  if (!reason) return '';
  if (!failed && !errorWording(reason)) return errorMessageText(reason) || { error: reason };
  return { error: reason, ...(failed ? { failed } : {}) };
}

/** A failure as one line, for a surface with no details to expand. */
export function errorSummary(reason: unknown): string {
  // With nowhere to hold it, an unclassified failure keeps its own text.
  return (
    errorWording(reason) ||
    errorMessageText(reason) ||
    localizeErrorCopy(describeError(withoutErrorTrailer(reason)).summary)
  );
}

/** A classified failure's line in the UI language; '' for an unclassified one. */
export function errorWording(reason: unknown): string {
  if (reason instanceof WordedError) return reason.message;
  const coded = localizeCodedError(reason);
  if (coded) return coded;
  const { kind, summary, details } = describeError(withoutErrorTrailer(reason));
  const creditLimit = localizeDreaminaCreditLimitError(details);
  const localized =
    localizeDiskCriticalError(details) ??
    localizeToolSurfaceError(details)?.summary ??
    localizeOAuthFailure(details)?.summary ??
    (creditLimit ? `${creditLimit.summary} ${creditLimit.recovery}` : undefined);
  if (localized) return localized;
  if (kind !== 'unknown') return localizeErrorCopy(summary);
  return classifyGeneralError(reason);
}

// Google answers an account check with a one-time verification link buried in
// the error body. The link is the only way forward, so it gets its own action
// instead of hiding behind "Show details".
const VERIFICATION_URL = /https:\/\/accounts\.google\.com\/[^\s'"<>)]+/;

export function verificationUrlOf(reason: unknown): string {
  return VERIFICATION_URL.exec(describeError(withoutErrorTrailer(reason)).details)?.[0] ?? '';
}

export function ErrorNotice({
  error,
  errors,
  count,
  title,
  summary: summaryOverride,
  reason,
  collapsed = false,
  failed,
  provider,
  recovery: recoveryOverride,
  footnote,
  footnoteTitle,
  className = '',
  onRetry,
  retryDisabled = false,
  onDismiss,
  action,
  role = 'alert',
  alone = false,
}: {
  error?: unknown;
  errors?: readonly unknown[];
  count?: number;
  title?: string;
  /** Caller-classified headline (e.g. Git failures); replaces the generic
   *  summary and recovery while the raw error still backs "Show details". */
  summary?: string;
  /** The runtime's presented reason for the latest failure (a failed turn's `detail`). */
  reason?: string;
  /** Only the headline shows; its values, next step and raw errors wait behind "Show details" (a turn's failure). */
  collapsed?: boolean;
  /** The action that failed ("Couldn't add the MCP server."): heads a failure
   *  whose type is unknown, in place of the generic line. */
  failed?: string;
  /** The provider's display name: a provider failure's headline names it. */
  provider?: string;
  /** Caller-worded hint shown under a `summary` override. */
  recovery?: string;
  /** One muted line under the next step (e.g. the fallbacks a failed turn skipped); `footnoteTitle` explains it. */
  footnote?: string;
  footnoteTitle?: string;
  className?: string;
  onRetry?: () => void;
  retryDisabled?: boolean;
  onDismiss?: () => void;
  action?: ReactNode;
  /** `none` where the caller announces the notice through a live region of its own. */
  role?: 'alert' | 'status' | 'none';
  /** The notice is all its pane shows: it stands in the middle, on the shared empty state. */
  alone?: boolean;
}) {
  const reasons = noticeReasons(error, errors);
  const sectionRef = useRef<HTMLElement>(null);
  const [open, toggleOpen] = useAnnouncedDisclosure(sectionRef);
  if (!reasons.length && !summaryOverride) return null;
  const total = count ?? reasons.length;
  const { summary, context, lines, recovery, details, severity } = presentReasons(reasons, {
    summaryOverride,
    recoveryOverride,
    failed,
    provider,
    reason,
    collapsed,
  });
  const inline = collapsed ? [] : [...lines, recovery].filter(Boolean);
  const hidden = collapsed ? [...lines, recovery].filter(Boolean) : [];
  const hasDetails = hidden.length > 0 || details.length > 0;
  const verificationUrl = verificationUrlOf(reasons.at(-1));
  const notice = (
    <section
      ref={sectionRef}
      className={`error-notice ${className}`}
      role={role}
      data-count={total}
      data-severity={severity}
    >
      <div className="error-notice-summary">
        <AlertCircle size={16} aria-hidden="true" />
        <div className="error-notice-copy">
          {title && <strong>{title}</strong>}
          {context ? (
            <span className="error-notice-headline">
              <span>{summary}</span>
              <span className="error-notice-context" title={context}>
                {context}
              </span>
            </span>
          ) : (
            <span>{summary}</span>
          )}
        </div>
        {total > 1 && (
          // biome-ignore lint/a11y/useAriaPropsSupportedByRole: the count badge keeps its label; the span tag and role stay unchanged.
          <span className="error-notice-count" aria-label={t('Errors')}>
            ×{total}
          </span>
        )}
        {onDismiss && (
          <button type="button" className="error-notice-dismiss" onClick={onDismiss} aria-label={t('Dismiss error')}>
            <X size={14} />
          </button>
        )}
      </div>
      {inline.map((line, index) => (
        // biome-ignore lint/suspicious/noArrayIndexKey: lines are plain strings that may repeat; the list never reorders.
        <p key={index} className="error-notice-recovery">
          {line}
        </p>
      ))}
      {footnote && (
        <p className="error-notice-recovery error-notice-footnote" title={footnoteTitle}>
          {footnote}
        </p>
      )}
      {(hasDetails || onRetry || action || verificationUrl) && (
        <div className="error-notice-actions">
          {hasDetails && (
            <button type="button" aria-expanded={open} onClick={toggleOpen}>
              <ChevronDown size={12} aria-hidden="true" data-open={open} />
              {t('Show details')}
            </button>
          )}
          {verificationUrl && (
            <button
              type="button"
              className="error-notice-verify"
              onClick={() => void window.mixdogDesktop?.openExternal?.(verificationUrl).catch(() => undefined)}
            >
              <ExternalLink size={12} aria-hidden="true" />
              {t('Open verification page')}
            </button>
          )}
          {action}
          {onRetry && (
            <button type="button" disabled={retryDisabled} onClick={onRetry}>
              <RotateCcw size={12} aria-hidden="true" />
              {t('Retry')}
            </button>
          )}
        </div>
      )}
      {open && hasDetails && <NoticeDetails lines={hidden} details={details} total={total} />}
    </section>
  );
  if (!alone) return notice;
  return (
    <div className="mx-empty-state error-notice-alone" ref={emptyStateHost}>
      {notice}
    </div>
  );
}

function noticeReasons(error: unknown, errors?: readonly unknown[]): unknown[] {
  return (errors || [error])
    .filter((value) => value !== undefined && value !== null && value !== '')
    .map(withoutErrorTrailer);
}

/** Per presented kind whose copy says "the provider": the headline naming it. */
const PROVIDER_NAMED_SUMMARY: Partial<Record<string, (provider: string) => string>> = {
  overloaded: (provider) => t('{{provider}} is busy right now.', { provider }),
  'rate-limit': (provider) => t('{{provider}} is temporarily limiting requests.', { provider }),
  quota: (provider) => t('You reached the {{provider}} usage limit.', { provider }),
  billing: (provider) => t('This {{provider}} account is out of credits or at its spend limit.', { provider }),
  policy: (provider) => t('{{provider}} refused this request under its safety policy.', { provider }),
  reauth: (provider) => t('{{provider}} sign-in expired.', { provider }),
  authentication: (provider) => t('{{provider}} authentication failed.', { provider }),
  request: (provider) => t('{{provider}} rejected this request.', { provider }),
  'image-size': (provider) => t('An attached image exceeds the {{provider}} limit.', { provider }),
  'not-found': (provider) => t("{{provider}} couldn't find the requested model or endpoint.", { provider }),
  'tool-schema': (provider) => t('{{provider}} rejected a tool definition.', { provider }),
};

/** What a notice says about its failures: the latest one's headline (its fixed reason alone, with what it concerns),
 *  the lines that headline leaves out (values, cause, provider words, code), its next step, the raw bodies behind
 *  "Show details", and its severity mark. */
function presentReasons(
  reasons: readonly unknown[],
  {
    summaryOverride,
    recoveryOverride,
    failed,
    provider,
    reason,
    collapsed = false,
  }: {
    summaryOverride?: string;
    recoveryOverride?: string;
    failed?: string;
    provider?: string;
    reason?: string;
    collapsed?: boolean;
  } = {}
): { summary: string; context: string; lines: string[]; recovery: string; details: string[]; severity?: string } {
  const latestReason = reasons.at(-1);
  if (latestReason instanceof WordedError) {
    const summary = summaryOverride || latestReason.message;
    const recovery = recoveryOverride ?? '';
    return { summary, context: '', lines: [], recovery, details: [], severity: undefined };
  }
  const latest = describeError(latestReason);
  // The fixed tool-surface overflow carries its own sizes and remedy: shown as
  // written, in the UI language, never as a generic "too large".
  const toolSurface = localizeToolSurfaceError(latest.details);
  // A coded provider sign-in failure states its cause and remedy in the UI language.
  const oauthFailure = localizeOAuthFailure(latest.details);
  // A Dreamina per-run credit limit refusal states its limit and remedy in the UI language.
  const dreaminaCreditLimit = localizeDreaminaCreditLimitError(latest.details);
  // A coded refusal from the app's own host (room, schedule, file, MCP…) is localized by its code.
  const refusal = localizeCodedError(latestReason) || localizeDiskCriticalError(latest.details);
  const headline = summaryOverride || refusal || undefined;
  // The runtime's presented reason heads a compaction (its raw wrapper reads as its cause's kind) and a failure whose
  // raw error is unclassified.
  const parts = !headline && reason ? turnFailureParts(reason) : null;
  const presented = parts && (parts.route || (latest.kind === 'unknown' && parts.known)) ? parts : null;
  const general = !headline && !presented && latest.kind === 'unknown' ? classifyGeneralError(latestReason) : '';
  const failedAction = latest.kind === 'unknown' && !general && !presented ? failed : '';
  const named = provider && !presented ? PROVIDER_NAMED_SUMMARY[latest.kind]?.(provider) : '';
  const chosen =
    headline ||
    (presented ? '' : toolSurface?.summary || oauthFailure?.summary || dreaminaCreditLimit?.summary) ||
    general ||
    failedAction ||
    named;
  // A presented reason, or the presentation's own sentence, heads with its fixed reason; its values become lines.
  const own = presented ?? (chosen ? null : turnFailureParts(latest.summary));
  const summary = chosen || own?.headline || '';
  const recovery =
    recoveryOverride !== undefined
      ? recoveryOverride
      : headline || general
        ? ''
        : toolSurface?.recovery ||
          oauthFailure?.recovery ||
          dreaminaCreditLimit?.recovery ||
          localizeErrorRecovery(latest);
  const raw = reasons
    .slice(-50)
    .map((reason) => {
      const detail = describeError(reason).details;
      return localizeToolSurfaceError(detail)?.body ?? detail;
    })
    .filter(Boolean);
  // A collapsed notice keeps every body behind its expander (a busy or rate-limited provider's own sentence too);
  // otherwise a caller's own headline, a presented reason, or a type whose body explains more than its headline. A
  // body that only repeats the presentation's sentence, or the line under it, is not shown twice.
  const explains = Boolean(
    collapsed ||
      headline ||
      presented ||
      general ||
      toolSurface ||
      oauthFailure ||
      failedAction ||
      (!dreaminaCreditLimit && latest.showDetails)
  );
  const sentence = chosen || localizeErrorCopy(latest.summary);
  const details =
    explains && (raw.length > 1 || Boolean(raw[0] && raw[0] !== sentence && raw[0] !== recovery)) ? raw : [];
  // Only a classified failure knows whether retrying helps; others keep their role's mark.
  const severity =
    headline || presented
      ? undefined
      : dreaminaCreditLimit
        ? 'action'
        : latest.kind === 'unknown'
          ? undefined
          : String(latest.severity);
  return { summary, context: presented?.route ?? '', lines: own?.detail ?? [], recovery, details, severity };
}

function NoticeDetails({
  lines = [],
  details,
  total,
}: {
  lines?: readonly string[];
  details: readonly string[];
  total: number;
}) {
  return (
    <div className="error-notice-details" data-scrollable>
      {lines.map((line, index) => (
        // biome-ignore lint/suspicious/noArrayIndexKey: lines are plain strings that may repeat; the list never reorders.
        <p key={index} className="error-notice-line">
          {line}
        </p>
      ))}
      {total > details.length && details.length > 0 && <span>{t('Recent errors')}</span>}
      {details.map((detail, index) => (
        // biome-ignore lint/suspicious/noArrayIndexKey: details are plain strings that may repeat; the list is positional and never reorders.
        <pre key={index}>
          {details.length > 1 ? `${total - details.length + index + 1}. ` : ''}
          {detail}
        </pre>
      ))}
    </div>
  );
}

/** A failure reduced to one line: an older failure a later turn moved past
 *  (muted, its notice behind "Show details"), or a stop whose remedy another
 *  surface owns. */
export function ErrorMarker({
  label,
  errors,
  summary: summaryOverride,
  reason,
  severity,
  expandable = true,
  className = '',
}: {
  /** Past-tense line naming the failure, with any value it carries. */
  label: string;
  errors: readonly unknown[];
  /** Coded summary override so superseded failures match their active notice copy. */
  summary?: string;
  /** As ErrorNotice's: the runtime's presented reason for the latest failure. */
  reason?: string;
  /** Set for a stop still in force; an older failure stays muted. */
  severity?: 'action' | 'transient';
  expandable?: boolean;
  className?: string;
}) {
  const reasons = noticeReasons(undefined, errors);
  const sectionRef = useRef<HTMLElement>(null);
  const [open, toggleOpen] = useAnnouncedDisclosure(sectionRef);
  if (!reasons.length) return null;
  const { summary, context, lines, recovery, details } = presentReasons(reasons, {
    summaryOverride,
    reason,
    collapsed: true,
  });
  const hidden = [...lines, recovery].filter(Boolean);
  return (
    <section
      ref={sectionRef}
      className={`error-notice error-marker ${className}`}
      role="status"
      data-count={reasons.length}
      data-marker="true"
      data-severity={severity}
    >
      <div className="error-notice-summary">
        <AlertCircle size={16} aria-hidden="true" />
        <span className="error-marker-label">{label}</span>
        {reasons.length > 1 && (
          // biome-ignore lint/a11y/useAriaPropsSupportedByRole: the count badge keeps its label; the span tag and role stay unchanged.
          <span className="error-notice-count" aria-label={t('Errors')}>
            ×{reasons.length}
          </span>
        )}
        {expandable && (
          <button type="button" aria-expanded={open} onClick={toggleOpen}>
            <ChevronDown size={12} aria-hidden="true" data-open={open} />
            {t('Show details')}
          </button>
        )}
      </div>
      {open && (
        <>
          <p className="error-notice-recovery">{context ? `${summary} · ${context}` : summary}</p>
          {(hidden.length > 0 || details.length > 0) && (
            <NoticeDetails lines={hidden} details={details} total={reasons.length} />
          )}
        </>
      )}
    </section>
  );
}

export function NoticeDetailDisclosure({ details, total }: { details: readonly string[]; total?: number }) {
  const disclosureRef = useRef<HTMLDivElement>(null);
  const [open, toggleOpen] = useAnnouncedDisclosure(disclosureRef);
  const items = details.filter(Boolean);
  if (!items.length) return null;
  return (
    <div ref={disclosureRef} className="notice-detail-disclosure">
      <div className="error-notice-actions">
        <button type="button" aria-expanded={open} onClick={toggleOpen}>
          <ChevronDown size={12} aria-hidden="true" data-open={open} />
          {t('Show details')}
        </button>
      </div>
      {open && <NoticeDetails details={items} total={total ?? items.length} />}
    </div>
  );
}

export function InlineErrors({ messages }: { messages: readonly unknown[] }) {
  return <ErrorNotice errors={messages} />;
}
