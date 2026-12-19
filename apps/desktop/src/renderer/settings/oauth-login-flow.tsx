// Shared OAuth login flow: the begin/follow/cancel state machine and the
// `.settings-oauth-dialog` wait window used by the provider login and the MCP
// server login.
import { Copy, ExternalLink } from 'lucide-react';
import { useEffect, useRef, useState, type ReactNode } from 'react';
import { createPortal } from 'react-dom';

import '../desktop/github-device-code.css';
import {
  caughtNotice,
  ErrorNotice,
  errorSummary,
  errorWording,
  safeErrorDetails,
  type ScreenNotice,
  screenNoticeProps,
  screenNoticeText,
  WordedError,
} from '../ErrorNotice';
import { errorMessage } from '../editor-pane-session-errors';
import { t } from '../i18n';
import { localizeCodedError } from '../localized-error';
import { localizeOAuthFailure } from '../oauth-failure-copy';
import { scrimDismiss } from '../scrim-dismiss';
import { registerMobileBack } from '../mobile-back';
import { record } from '../record-utils';
import { isRemoteHostRenderer } from '../remote-ui-projection';
import { settingsStatus } from './capability-controls';
import { DialogCloseGlyphs } from '../ui/primitives';
import type { PanelContext, RecordValue } from './capability-data';
import { openExternalUrl } from './desktop-bridge';

function openSignInPage(url: unknown) {
  if (typeof url === 'string' && url) openExternalUrl(url);
}

type OAuthLoginFlowOptions = {
  run: PanelContext['run'];
  /** Names the cancel run key. */
  keyId: string;
  cancelCapability: Parameters<PanelContext['run']>[0];
  /** Read authoritative progress if the feed is lost or unavailable. */
  statusCapability: Parameters<PanelContext['run']>[0];
  statusError: string;
  /** Runs once when the flow reports `complete`; resolves to an error message
   *  when the refreshed data could not be read, otherwise undefined. */
  refresh(): Promise<string | undefined>;
  /** Runs after a completed flow's dialog closed. */
  onDone?(): void;
  /** Overrides "signs in on another machine" (default: a remote client). */
  remote?: boolean;
  /** The client owns the page, which may arrive after the start reply. */
  deferredPage?: boolean;
  /** The caller's dialog when it spans several flows (a sign-in of steps): Back closes it with the caller's close
   *  while it is open, between two flows too. */
  dialog?: { open: boolean; close(): void };
};

const STICKY_FLOW_FIELDS = ['url', 'manualUrl', 'userCode'] as const;

const terminal = (state: unknown) =>
  state === 'complete' || state === 'failed' || state === 'cancelled' || state === 'expired';

/** A status reply replaces the flow, but keeps the sign-in fields it omits. */
function mergeFlowStatus(current: RecordValue | null, next: RecordValue): RecordValue {
  const merged = { ...next };
  for (const field of STICKY_FLOW_FIELDS) {
    if (terminal(next.state)) delete merged[field];
    else if (current && current.flowId === next.flowId && !merged[field]) {
      if (current[field] !== undefined) merged[field] = current[field];
    }
  }
  return merged;
}

type OAuthWaitLabels = {
  /** What the wait says while the sign-in starts and before its sign-in page has arrived. */
  startingLabel?: string;
  /** What the wait says once the sign-in page is shown and the user finishes in the browser. */
  waitingLabel?: string;
  /** What the wait says once the sign-in itself is done and the core settles it (`settling`). */
  settlingLabel?: string;
};

/** The sign-in page still to open or paste from; none once the core settles a finished sign-in. */
function signInPageUrl(flow: RecordValue | null | undefined): string {
  return flow?.settling === true ? '' : String(flow?.manualUrl || flow?.url || '');
}

function oauthPasteKey(flow: RecordValue | null | undefined): string {
  return `${String(flow?.flowId || '')}\0${signInPageUrl(flow)}`;
}

/** Single source for a pending sign-in flow's phase text across both the dialog and any calling row. */
export function oauthWaitText(
  flow: RecordValue | null | undefined,
  labels: OAuthWaitLabels = {},
  pasted = false
): string {
  if (flow?.settling === true && labels.settlingLabel) return labels.settlingLabel;
  if (pasted) return t('Waiting…');
  const url = signInPageUrl(flow);
  if (!url && labels.startingLabel) return labels.startingLabel;
  if (url && labels.waitingLabel) return labels.waitingLabel;
  return t('Waiting…');
}

export function useOAuthLoginFlow(options: OAuthLoginFlowOptions) {
  const [flow, setFlow] = useState<RecordValue | null>(null);
  const [errorCause, setErrorCause] = useState<unknown>('');
  const error = caughtNotice(errorCause);
  // The paste form's own error: a status poll failure must not replace or clear it.
  const [pasteError, setPasteErrorState] = useState<ScreenNotice>('');
  const [pastedKey, setPastedKey] = useState<string | null>(null);
  const completedFlowRef = useRef('');
  const latest = useRef(options);
  latest.current = options;
  const { keyId } = options;
  const flowId = String(flow?.flowId || '');
  // biome-ignore lint/correctness/useExhaustiveDependencies: a new flow starts without the previous paste state.
  useEffect(() => {
    setPasteErrorState('');
    setPastedKey(null);
  }, [flowId]);
  const flowOpen = Boolean(flow);
  const flowState = String(flow?.state || '');
  // A remote client signs in on its own machine.
  const remote = options.remote ?? isRemoteHostRenderer();
  const attempt = useRef(0);
  const opened = useRef('');
  const page = options.deferredPage ? signInPageUrl(flow) : '';
  useEffect(() => {
    if (!flowId || flowState !== 'pending' || !page || opened.current === flowId) return;
    opened.current = flowId;
    openSignInPage(page);
  }, [flowId, flowState, page]);
  useEffect(
    () => () => {
      attempt.current++;
    },
    []
  );
  useEffect(() => {
    if (!flowId || flowState !== 'pending') return undefined;
    const sections = window.mixdogDesktop?.sections;
    let cancelled = false;
    let settled = false;
    let recovering = false;
    let receivedUpdate = false;
    let timer = 0;
    const fail = () => {
      if (!cancelled && !settled) setErrorCause(new WordedError(latest.current.statusError));
    };
    const adopt = (next: RecordValue) => {
      if (cancelled || settled || (!terminal(next.state) && next.state !== 'pending')) return;
      if (next.flowId && next.flowId !== flowId) return;
      if (terminal(next.state)) {
        settled = true;
        window.clearTimeout(timer);
      }
      setErrorCause('');
      setFlow((current) =>
        current?.flowId === flowId && current.state === 'pending'
          ? mergeFlowStatus(current, { ...next, flowId })
          : current
      );
    };
    const recover = () => {
      if (cancelled || settled || recovering) return;
      const { statusCapability } = latest.current;
      recovering = true;
      const readStatus = async () => {
        if (cancelled || settled) return;
        const { run, keyId } = latest.current;
        const status = await run<RecordValue>(statusCapability, [flowId], `oauth-status-${keyId}`, false, true).catch(
          () => undefined
        );
        if (cancelled || settled) return;
        if (status && status.flowId === flowId && (status.state === 'pending' || terminal(status.state))) {
          adopt(status);
          if (settled) return;
        } else {
          fail();
        }
        // The link may still be down, or the host flow may still be pending.
        timer = window.setTimeout(() => void readStatus(), 500);
      };
      void readStatus();
    };
    // Progress is pushed on the flow's scoped feed (`login:<flowId>`, `login/updated`; desktop-services.md §15 P8). A
    // broken feed can outlive the window's connection to it, so follow the host's status directly after a loss.
    const stopUpdates = sections?.subscribeLoginUpdated((update) => {
      if (update.flowId !== flowId) return;
      const next = record(update.state);
      receivedUpdate = true;
      if (terminal(next.state) || !recovering) adopt(next);
    });
    const stopLost = sections?.subscribeLoginFeedLost((lost) => {
      if (lost.flowId === flowId) recover();
    });
    if (sections) {
      // What the feed delivered, or lost, before the listeners above existed.
      sections.loginFeed(flowId).then((held) => {
        const next = record(held.state);
        if (terminal(next.state) || (!held.lost && !receivedUpdate && !recovering)) adopt(next);
        if (held.lost) recover();
      }, recover);
    } else {
      recover();
    }
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
      stopUpdates?.();
      stopLost?.();
    };
  }, [flowId, flowState]);
  useEffect(() => {
    if (!flowId || flowState !== 'complete' || completedFlowRef.current === flowId) return;
    completedFlowRef.current = flowId;
    const finish = (failure: string | undefined) => {
      if (completedFlowRef.current !== flowId) return;
      if (failure) {
        setErrorCause(new WordedError(failure));
        return;
      }
      setFlow((current) => (String(current?.flowId || '') === flowId ? null : current));
      latest.current.onDone?.();
    };
    void latest.current.refresh().then(finish, () => finish(latest.current.statusError));
  }, [flowId, flowState]);
  const cancel = (id: string) => {
    void options.run(options.cancelCapability, [id], `oauth-cancel-${keyId}`, false);
  };
  const start = async (begin: (remote: boolean) => Promise<unknown>) => {
    const current = ++attempt.current;
    setErrorCause('');
    setPasteErrorState('');
    setPastedKey(null);
    completedFlowRef.current = '';
    if (options.deferredPage) setFlow({ state: 'pending' });
    try {
      const next = await begin(remote);
      const started = record(next);
      if (options.deferredPage) {
        if (attempt.current !== current) {
          if (started.flowId && started.state === 'pending') cancel(String(started.flowId));
          return;
        }
        if (!started.flowId) throw new WordedError(t("Sign-in didn't finish."));
      }
      if (next) {
        setFlow(mergeFlowStatus(null, started));
        if (remote && !options.deferredPage && started.state === 'pending')
          openSignInPage(started.manualUrl || started.url);
      }
    } catch (reason) {
      if (options.deferredPage) {
        if (attempt.current !== current) return;
        setFlow({ state: 'failed' });
      }
      setErrorCause(reason);
    }
  };
  const close = () => {
    attempt.current++;
    completedFlowRef.current = '';
    setFlow(null);
    setErrorCause('');
    setPasteErrorState('');
    setPastedKey(null);
    if (flowId && flowState === 'pending') cancel(flowId);
  };
  const closeRef = useRef(close);
  closeRef.current = options.dialog?.close ?? close;
  const backCloses = options.dialog ? options.dialog.open : flowOpen;
  useEffect(() => {
    if (!backCloses) return undefined;
    return registerMobileBack(() => closeRef.current());
  }, [backCloses]);
  const mergeFlow = (next: RecordValue) =>
    setFlow((current) =>
      current && current.state === 'pending' && current.flowId === next.flowId
        ? mergeFlowStatus(current, next)
        : current
    );
  const setPasteError = (next: ScreenNotice) => {
    setPasteErrorState(next);
    if (next) setPastedKey(null);
  };
  const pasteKey = oauthPasteKey(flow);
  const pasted = Boolean(flow) && !pasteError && pastedKey === pasteKey;
  const markPasted = () => {
    if (flow) setPastedKey(pasteKey);
  };
  return { flow, mergeFlow, error, errorCause, pasteError, setPasteError, pasted, markPasted, remote, start, close };
}

function pasteErrorWording(reason: unknown): string {
  const coded = localizeCodedError(reason);
  if (coded) return coded;
  const message = errorMessage(reason);
  const failure = localizeOAuthFailure(message);
  if (failure) return `${failure.summary} ${failure.recovery}`;
  return errorWording(reason);
}

/** The text shown under the paste field for a failed completion. */
export function pasteErrorText(reason: unknown): string {
  return pasteErrorWording(reason) || errorSummary(reason);
}

/** Paste completion failure preserving the raw diagnostic behind details. */
export function pasteErrorNotice(reason: unknown): ScreenNotice {
  if (reason instanceof WordedError) return reason.message;
  const worded = pasteErrorWording(reason);
  return worded ? { summary: worded, error: reason } : { failed: t("Sign-in didn't finish."), error: reason };
}

function loginHost(url: string): string {
  try {
    return new URL(url).host || url;
  } catch {
    return url;
  }
}

const FAILURE_SUMMARY_LIMIT = 180;
const AGENT_PROCESS_ENDED = /^(.*?\bthe agent process ended):\s[\s\S]+$/i;

/** One short line for a direct failure summary; full agent output stays behind "Show details". */
export function failureReasonSummary(raw: string): string {
  const safe = String(safeErrorDetails(raw));
  const ended = AGENT_PROCESS_ENDED.exec(safe);
  if (ended) return ended[1].trim();
  const firstLine =
    safe
      .split('\n')
      .map((line) => line.trim())
      .find(Boolean) ?? safe;
  if (firstLine.length <= FAILURE_SUMMARY_LIMIT) return firstLine;
  return `${firstLine.slice(0, FAILURE_SUMMARY_LIMIT - 1).trimEnd()}…`;
}

type OAuthPaste = {
  title: string;
  placeholder: string;
  ariaLabel: string;
  error: ScreenNotice;
  onSubmit(value: string, form: HTMLFormElement): void;
};

export function OAuthLoginDialog({
  id,
  closeLabel,
  flow,
  error,
  paste,
  pasted: pastedProp,
  disabled,
  onClose,
  portal = false,
  step,
  startingLabel,
  waitingLabel,
  settlingLabel,
  showFailureReason = false,
  children,
}: {
  id: string;
  closeLabel: string;
  flow: RecordValue;
  error: ScreenNotice;
  /** What the wait says while the sign-in starts and before its sign-in page has arrived. */
  startingLabel?: string;
  /** What the wait says once the sign-in page is shown and the user finishes in the browser. */
  waitingLabel?: string;
  /** What the wait says once the sign-in itself is done and the core settles it (`settling`). */
  settlingLabel?: string;
  /** Show the core's failure reason directly instead of collapsing it behind "Show details". */
  showFailureReason?: boolean;
  /** The step this flow is of a sign-in that walks several: what it signs in to, and where it stands among them. */
  step?: { title: string; position?: string };
  /** Away from the host (or a manual-code provider): the final address or code is pasted back. */
  paste?: OAuthPaste;
  /** Controlled paste-submitted state when the caller shares wait text with another surface. */
  pasted?: boolean;
  disabled: boolean;
  onClose(): void;
  /** Render into document.body above the Extensions cards (a sidebar host
   *  clips fixed layers, and its cards paint over the settings scrim). Then
   *  Escape closes it here, as no settings dialog owns the key. */
  portal?: boolean;
  /** Provider-only steps (verification) after the waiting line. */
  children?: ReactNode;
}) {
  const [copied, setCopied] = useState(false);
  const [localPastedKey, setLocalPastedKey] = useState<string | null>(null);
  const copyTimer = useRef(0);
  useEffect(() => () => window.clearTimeout(copyTimer.current), []);
  useEffect(() => {
    if (paste?.error) setLocalPastedKey(null);
  }, [paste?.error]);
  const status = settingsStatus(String(flow.state || '') || 'pending');
  // Signed in, the core settles the sign-in: no page is left to open or paste from, and closing cancels nothing.
  const settling = flow.settling === true;
  const url = signInPageUrl(flow);
  const pending = !flow.state || flow.state === 'pending';
  const pasteKey = oauthPasteKey(flow);
  const pasted = pastedProp ?? (!paste?.error && localPastedKey === pasteKey);
  const waitText = oauthWaitText(flow, { startingLabel, waitingLabel, settlingLabel }, pasted);
  const flowFailure = typeof flow.error === 'string' ? flow.error.trim() : '';
  const flowFailureSummary = flowFailure ? failureReasonSummary(flowFailure) : '';
  const flowError =
    flow.error || flow.errorCode
      ? typeof flow.errorCode === 'string' && flow.errorCode
        ? {
            message: typeof flow.error === 'string' ? flow.error : errorMessage(flow.error),
            code: flow.errorCode,
          }
        : flow.error
      : undefined;
  const copyLink = () => {
    void navigator.clipboard?.writeText(url).then(
      () => {
        setCopied(true);
        window.clearTimeout(copyTimer.current);
        copyTimer.current = window.setTimeout(() => setCopied(false), 1500);
      },
      () => undefined
    );
  };
  const layer = (
    // biome-ignore lint/a11y/noStaticElementInteractions: scrim click-to-dismiss; keyboard dismissal is the dialog's close button and Escape.
    <div
      className="settings-oauth-layer"
      data-over-dialog={portal ? '' : undefined}
      {...scrimDismiss(onClose)}
      onKeyDown={
        portal
          ? (event) => {
              if (event.key !== 'Escape') return;
              event.preventDefault();
              event.stopPropagation();
              onClose();
            }
          : undefined
      }
    >
      <section
        className="settings-oauth-dialog"
        role="dialog"
        aria-modal="true"
        data-settings-nested-dialog
        aria-labelledby={`settings-oauth-title-${id}`}
      >
        <header>
          <div>
            <h3 id={`settings-oauth-title-${id}`}>{t('Sign in')}</h3>
          </div>
          <button
            type="button"
            aria-label={closeLabel}
            data-settings-nested-close
            // biome-ignore lint/a11y/noAutofocus: the dialog's close button takes focus on open.
            autoFocus
            onClick={onClose}
          >
            <DialogCloseGlyphs />
          </button>
        </header>
        <div className="settings-oauth-body">
          {step && (
            <div className="settings-oauth-step" data-oauth-step>
              {step.position && <small>{step.position}</small>}
              <b>{step.title}</b>
            </div>
          )}
          {Boolean(url) && (
            <div className="settings-oauth-domain">
              <div>
                <span className="settings-oauth-host">{loginHost(url)}</span>
                <span className="settings-oauth-hint">{t('Sign in in the browser')}</span>
              </div>
              <div className="settings-oauth-domain-actions">
                <button
                  type="button"
                  aria-label={t('Open again')}
                  data-tooltip={t('Open again')}
                  title={t('Open again')}
                  onClick={() => openSignInPage(url)}
                >
                  <ExternalLink size={14} aria-hidden="true" />
                </button>
                <button
                  type="button"
                  aria-label={copied ? t('Copied') : t('Copy link')}
                  data-tooltip={copied ? t('Copied') : t('Copy link')}
                  title={copied ? t('Copied') : t('Copy link')}
                  onClick={copyLink}
                >
                  <Copy size={14} aria-hidden="true" />
                </button>
              </div>
            </div>
          )}
          {Boolean(flow.userCode) && flow.state !== 'complete' && (
            <label className="settings-oauth-url">
              {t('Enter this code on the sign-in page')}
              <input readOnly value={String(flow.userCode)} />
            </label>
          )}
          {paste && pending && !settling && (
            <form
              className="settings-oauth-code"
              onSubmit={(event) => {
                event.preventDefault();
                const form = event.currentTarget;
                const code = String(new FormData(form).get('code') ?? '');
                if (pastedProp === undefined && code.trim()) setLocalPastedKey(pasteKey);
                paste.onSubmit(code, form);
              }}
            >
              <b>{paste.title}</b>
              <div className="settings-oauth-code-row">
                <input
                  name="code"
                  placeholder={paste.placeholder}
                  aria-label={paste.ariaLabel}
                  aria-invalid={paste.error ? true : undefined}
                  required
                />
                <button type="submit" className="primary" disabled={disabled}>
                  {t('Complete')}
                </button>
              </div>
              {Boolean(paste.error) &&
                (typeof paste.error === 'string' ? (
                  <p className="settings-oauth-paste-error" role="alert">
                    {paste.error}
                  </p>
                ) : (
                  <ErrorNotice className="settings-oauth-paste-error" {...screenNoticeProps(paste.error)} />
                ))}
            </form>
          )}
          <div className="settings-oauth-wait" role="status">
            {pending ? (
              <>
                <span className="github-device-code-spinner" aria-hidden="true" />
                {waitText}
              </>
            ) : (
              <span className={`tone-${status.tone}`}>{t(status.label)}</span>
            )}
          </div>
          {children}
          {flow.state === 'expired' ? (
            <ErrorNotice
              summary={t('This sign-in expired before it was finished.')}
              recovery={t('Close this dialog and sign in again.')}
              errors={flowError ? [flowError] : undefined}
            />
          ) : showFailureReason && flowFailureSummary ? (
            <ErrorNotice summary={flowFailureSummary} errors={flowError ? [flowError] : undefined} />
          ) : (
            <ErrorNotice failed={t("Sign-in didn't finish.")} errors={flowError ? [flowError] : undefined} />
          )}
          {/* While a flow is open the hook's error is its own status or refresh sentence, or a failure. */}
          {Boolean(error) &&
            (showFailureReason ? (
              <ErrorNotice
                summary={failureReasonSummary(screenNoticeText(error))}
                errors={[typeof error === 'string' ? error : error.error]}
              />
            ) : (
              <ErrorNotice {...screenNoticeProps(error)} />
            ))}
        </div>
        <footer>
          {/* Dismissal writes nothing, so a settings mutation or provider refresh in flight (`disabled`) must never lock it. */}
          <button type="button" onClick={onClose}>
            {flow.state === 'pending' && !settling ? t('Cancel') : t('Close')}
          </button>
        </footer>
      </section>
    </div>
  );
  return portal ? createPortal(layer, document.body) : layer;
}
