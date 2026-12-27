import type React from 'react';
import type { QuietProgressParts } from '../../../../packages/protocol-client/src/rows/quiet-progress.mjs';
import type { Snapshot } from './desktop-types';
import { t } from './i18n';
import { showLocalizedErrorToast } from './notifications';
import { defaultSessionLaneStore, useSessionLaneSelector } from './session-lane-store';
import { asRecord, formatElapsed } from './text-format';

// Each selector gives undefined without a lane, where the caller's `fallback` stands in: the rows of a transcript are not
// drawn again as the spinner moves, so the status line hears what it shows of it from the lane itself.

const laneQuiet = (lane: Snapshot | null): unknown => (lane ? (asRecord(lane.spinner)?.quiet ?? null) : undefined);

/** Every frame carries a fresh copy of the same quiet state: compared by its fields, a streaming token never re-renders
 *  the status line. */
function sameQuiet(left: unknown, right: unknown): boolean {
  const a = asRecord(left);
  const b = asRecord(right);
  if (!a || !b) return left === right;
  return a.since === b.since && a.wait === b.wait && a.tool === b.tool && a.warnMs === b.warnMs;
}

/** The published quiet state of a session's live turn. */
export function useLaneSpinnerQuiet(sessionId: string, fallback: unknown): unknown {
  const quiet = useSessionLaneSelector(sessionId, laneQuiet, defaultSessionLaneStore, sameQuiet);
  return quiet === undefined ? (fallback ?? null) : quiet;
}

type ResponsePhase = 'waiting' | 'quiet';

function responsePhase(value: unknown): ResponsePhase | null {
  const record = asRecord(value);
  const since = Number(record?.since);
  if (!record || !Number.isFinite(since) || since <= 0) return null;
  return record.phase === 'waiting' || record.phase === 'quiet' ? record.phase : null;
}

function laneResponsePhase(lane: Snapshot | null): ResponsePhase | null | undefined {
  if (!lane) return undefined;
  const spinner = asRecord(lane.spinner);
  return spinner && spinner.active !== false ? responsePhase(spinner.response) : null;
}

/** The live turn's response phase, waiting or quiet. */
export function useLaneSpinnerResponse(sessionId: string, fallback: unknown): ResponsePhase | null {
  const phase = useSessionLaneSelector(sessionId, laneResponsePhase);
  return phase === undefined ? responsePhase(fallback) : phase;
}

function laneStopping(lane: Snapshot | null): boolean | undefined {
  if (!lane) return undefined;
  const spinner = asRecord(lane.spinner);
  return spinner?.active !== false && spinner?.stopping === true;
}

/** Whether the core reports the session's running turn as stopping (`spinner.stopping`): every window and the phone show
 *  the stop, not the pressing one alone. */
export function useLaneSpinnerStopping(sessionId: string, fallback: boolean): boolean {
  return useSessionLaneSelector(sessionId, laneStopping) ?? fallback;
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
