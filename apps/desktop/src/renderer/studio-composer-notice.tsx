// The one line on the composer's top edge: why Generate cannot run (a missing input, the models still
// loading, no provider, a Dreamina price over its limit) or what went wrong in the Studio pane.
import { AlertCircle, X } from 'lucide-react';
import { codedErrorCode } from '../shared/coded-error';
import { errorMessageText, errorSummary, errorWording, type ScreenNotice } from './ErrorNotice';
import { t } from './i18n';
import {
  type MediaControls,
  type MediaKind,
  type StudioClip,
  studioFrameSlots,
  studioWayMissing,
  studioWayReworks,
  studioWayRoom,
} from './studio-support';

export interface StudioNotice {
  /** `info`: a wait; `warning`: what stops Generate or a lane's warning; `danger`: a failure. */
  tone: 'info' | 'warning' | 'danger';
  text: string;
  /** The failure as written, where the line shows a shorter headline. */
  details?: string;
  action?: { label: string; disabled?: boolean; onPress(): void };
  onDismiss?: () => void;
  /** Shown only when a press asks why: the screen already says it elsewhere. */
  onAsk?: boolean;
}

export function StudioNoticeLine({ notice }: { notice: StudioNotice }) {
  const dismissLabel = notice.tone === 'danger' ? t('Dismiss error') : t('Dismiss');
  return (
    <div className="studio-notice" role={notice.tone === 'danger' ? 'alert' : 'status'} data-tone={notice.tone}>
      <AlertCircle size={14} aria-hidden="true" />
      <span className="studio-notice-text" title={notice.details}>
        {notice.text}
      </span>
      {notice.action && (
        <button
          type="button"
          className="studio-notice-action"
          disabled={notice.action.disabled}
          onClick={notice.action.onPress}
        >
          {notice.action.label}
        </button>
      )}
      {notice.onDismiss && (
        <button
          type="button"
          className="studio-notice-close"
          aria-label={dismissLabel}
          data-tooltip={dismissLabel}
          onClick={notice.onDismiss}
        >
          <X size={14} aria-hidden="true" />
        </button>
      )}
    </div>
  );
}

/** A screen notice as one line: its sentence, a coded refusal as written, else the failure's headline. */
export function studioNoticeText(notice: ScreenNotice): { text: string; details?: string } {
  if (typeof notice === 'string') return { text: notice };
  const raw = errorMessageText(notice.error);
  const text =
    notice.summary ||
    (codedErrorCode(notice.error) ? raw : '') ||
    errorWording(notice.error) ||
    notice.failed ||
    errorSummary(notice.error);
  return raw && raw !== text ? { text, details: raw } : { text };
}

export function studioNoProviderText(kind: MediaKind): string {
  if (kind === 'video') return t('No signed-in provider makes videos.');
  if (kind === 'audio') return t('No signed-in provider makes audio.');
  return t('No signed-in provider makes images.');
}

/** What the way in use still lacks before Generate can run; '' when it lacks nothing. */
export function studioMissingText(
  controls: MediaControls,
  way: string,
  inputs: { references: readonly (unknown | null)[]; clips: readonly StudioClip[] }
): string {
  if (!studioWayMissing(controls, way, inputs)) return '';
  if (studioWayReworks(controls, way)) return t('Add the source video to generate.');
  if (way === 'first_last_frame') {
    const frames = studioFrameSlots(inputs.references, controls, studioWayRoom(controls, 'video', way));
    if (frames.firstRequired) return t('Add the first frame to generate.');
    if (frames.lastRequired) return t('Add the last frame to generate.');
    if (frames.requiredKeyframes.length) return t('Fill the empty keyframe to generate.');
  }
  const least = controls.minReferences ?? 0;
  return least > 1
    ? t('Add at least {{count}} pictures to generate.', { count: least })
    : t('Add a picture to generate.');
}

/** A Dreamina price one run may not spend: over the per-run limit, or over the credits left (the account reports
 *  them as a number or as its text). */
export function studioSpendNotice(
  credits: number | null,
  limit: number | null,
  left: number | string | null,
  onChangeLimit: () => void
): StudioNotice | null {
  if (credits === null) return null;
  const counted = typeof left === 'string' && left.trim() ? Number(left) : left;
  const balance = typeof counted === 'number' && Number.isFinite(counted) ? counted : null;
  if (limit !== null && credits > limit) {
    return {
      tone: 'warning',
      text: t('Costs more than the {{credits}} credits one run may spend.', { credits: limit.toLocaleString() }),
      action: { label: t('Change limit'), onPress: onChangeLimit },
    };
  }
  if (balance !== null && credits > balance) {
    return {
      tone: 'warning',
      text: t('Costs more than the {{credits}} credits left.', { credits: balance.toLocaleString() }),
    };
  }
  return null;
}
