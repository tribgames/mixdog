import type React from 'react';
import { useCallback, useRef, useSyncExternalStore } from 'react';
import type { QuietProgressParts } from '../../../../packages/protocol-client/src/rows/quiet-progress.mjs';
import { t } from './i18n';
import { showLocalizedErrorToast } from './notifications';
import { defaultSessionLaneStore } from './session-lane-store';
import { asRecord, formatElapsed } from './text-format';

/** The published quiet state of a session's live turn, read straight from its
 *  lane. A silence changes nothing but `spinner.quiet`, and the transcript
 *  shell that hands the status line its snapshot does not re-render on spinner
 *  fields, so the status line subscribes to this one value itself. `fallback`
 *  covers a status line without a lane (no session id, or not cached). */
export function useLaneSpinnerQuiet(sessionId: string, fallback: unknown): unknown {
  const cached = useRef<{ key: string; value: unknown }>({ key: '', value: undefined });
  const subscribe = useCallback(
    (listener: () => void) => (sessionId ? defaultSessionLaneStore.subscribe(sessionId, listener) : () => {}),
    [sessionId]
  );
  // Every frame carries a fresh copy of the same quiet state; keyed by its
  // fields, a streaming token never re-renders the status line.
  const quiet = useSyncExternalStore(subscribe, () => {
    const lane = sessionId ? defaultSessionLaneStore.get(sessionId) : null;
    const value = lane ? (asRecord(lane.spinner)?.quiet ?? null) : undefined;
    const record = asRecord(value);
    const key = !lane ? 'none' : record ? `${record.since}|${record.wait}|${record.tool}|${record.warnMs}` : 'null';
    if (cached.current.key !== key) cached.current = { key, value };
    return cached.current.value;
  });
  return quiet === undefined ? (fallback ?? null) : quiet;
}

export type SpinnerResponsePhase = 'waiting' | 'quiet';

export interface SpinnerResponseState {
  phase: SpinnerResponsePhase;
  since: number;
}

function parseSpinnerResponse(value: unknown): SpinnerResponseState | null {
  const record = asRecord(value);
  if (!record) return null;
  const { phase } = record;
  const since = Number(record.since);
  if ((phase !== 'waiting' && phase !== 'quiet') || !Number.isFinite(since) || since <= 0) {
    return null;
  }
  return { phase, since };
}

/** Active waiting/quiet response phase read straight from the session's lane so
 *  updates and clears land even when the outer snapshot prop does not re-render. */
export function useLaneSpinnerResponse(sessionId: string, fallback: unknown): SpinnerResponseState | null {
  const cached = useRef<{ key: string; value: SpinnerResponseState | null | undefined }>({
    key: '',
    value: undefined,
  });
  const subscribe = useCallback(
    (listener: () => void) => (sessionId ? defaultSessionLaneStore.subscribe(sessionId, listener) : () => {}),
    [sessionId]
  );
  const response = useSyncExternalStore(subscribe, () => {
    const lane = sessionId ? defaultSessionLaneStore.get(sessionId) : null;
    let value: SpinnerResponseState | null | undefined;
    let key = 'none';
    if (lane) {
      const spinner = asRecord(lane.spinner);
      value = spinner && spinner.active !== false ? parseSpinnerResponse(spinner.response) : null;
      key = value ? `${value.phase}|${value.since}` : 'null';
    }
    if (cached.current.key !== key) cached.current = { key, value };
    return cached.current.value;
  });
  return response === undefined ? parseSpinnerResponse(fallback) : response;
}

function quietWaitText(parts: QuietProgressParts): string {
  if (parts.wait === 'provider') return t('waiting on provider');
  if (parts.wait === 'thinking') return t('model thinking');
  if (parts.wait === 'model') return t('waiting on model');
  if (parts.wait === 'slot') return t('waiting for a slot');
  if (parts.wait === 'cancel') return t('stopping');
  if (parts.wait === 'tool') {
    return parts.tool ? t('running {{tool}}', { tool: parts.tool }) : t('running a tool');
  }
  return '';
}

/** One short phrase, so the live status line keeps to one row (#326):
 *  "waiting on provider for 2 min", or "No updates for 2 min" without a wait. */
export function quietCueText(parts: QuietProgressParts): string {
  const duration = formatElapsed(parts.minutes * 60_000);
  const wait = quietWaitText(parts);
  return wait ? t('{{wait}} for {{duration}}', { wait, duration }) : t('No updates for {{duration}}', { duration });
}

function stopSession(sessionId: string): void {
  void window.mixdogDesktop.abortSession(sessionId).catch((reason: unknown) => {
    showLocalizedErrorToast(reason);
  });
}

/** The cue itself; escalated, it carries the Stop control. Stop is a span
 *  with the button role because agent rows are buttons themselves.
 *  `className` names the surface (live status line, agent row). */
export function QuietCue({
  parts,
  sessionId,
  className,
  showText = true,
}: {
  parts: QuietProgressParts;
  sessionId: string;
  className: string;
  showText?: boolean;
}): React.ReactElement | null {
  const showStop = Boolean(parts.escalated && sessionId);
  if (!showText && !showStop) return null;
  const stop = (event: React.SyntheticEvent): void => {
    event.preventDefault();
    event.stopPropagation();
    if (sessionId) stopSession(sessionId);
  };
  return (
    <span className={`quiet-cue ${className}`} data-escalated={parts.escalated ? 'true' : undefined}>
      {showText ? <span>{quietCueText(parts)}</span> : null}
      {showStop ? (
        // biome-ignore lint/a11y/useSemanticElements: agent rows are <button>s, so a nested <button> is invalid; the span carries the button role and keyboard activation
        <span
          role="button"
          tabIndex={0}
          className="quiet-cue-stop"
          onClick={stop}
          onKeyDown={(event) => {
            if (event.key === 'Enter' || event.key === ' ') stop(event);
          }}
        >
          {t('Stop')}
        </span>
      ) : null}
    </span>
  );
}
