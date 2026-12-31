import { useCallback, useEffect, useId, useRef, useSyncExternalStore } from 'react';
import type { DesktopThreadDamage } from '../shared/contract';
import { confirmAction } from './app-confirm';
import { ComposerNotice, ComposerNoticeButton } from './ComposerNotice';
import { t, uiFormatLocale } from './i18n';
import { usePhoneSurfaceMarked } from './mobile-surface';
import { reportRendererNotice } from './RendererRecovery';
import { defaultSessionLaneStore } from './session-lane-store';
import { momentText } from './time-format-preference';

/** `done`: the core has repaired it, and the state without the damage is still on its way. */
type Repair = 'running' | 'done' | 'failed';

// Per session, not per notice: a pane closed and opened again while a repair runs still shows it running.
const repairs = new Map<string, Repair>();
const listeners = new Set<() => void>();

function setRepair(sessionId: string, repair: Repair | undefined): void {
  if (repairs.get(sessionId) === repair) return;
  if (repair) repairs.set(sessionId, repair);
  else repairs.delete(sessionId);
  for (const listener of [...listeners]) listener();
}

function subscribeRepairs(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

const underWay = (repair: Repair | undefined): boolean => repair === 'running' || repair === 'done';

async function repairSession(sessionId: string): Promise<void> {
  if (underWay(repairs.get(sessionId))) return;
  setRepair(sessionId, 'running');
  let ended: Repair = 'failed';
  try {
    if ((await window.mixdogDesktop.repairSession?.(sessionId))?.repaired) ended = 'done';
  } catch (error) {
    reportRendererNotice(error);
  }
  // Another device may have repaired it meanwhile: nothing is left to tell.
  const lane = defaultSessionLaneStore.get(sessionId);
  setRepair(sessionId, lane && !lane.damage ? undefined : ended);
}

function confirmText({ keptUntil }: DesktopThreadDamage): string {
  if (keptUntil === null) {
    return t(
      'The conversation before the damaged part stays as it is. The rest is taken out of it and kept separately.'
    );
  }
  return t(
    'The conversation up to {{time}} stays as it is. Everything after that is taken out of it and kept separately.',
    { time: momentText(keptUntil, uiFormatLocale()) }
  );
}

/** What the locked prompt input says. */
export function damagePlaceholder({ repairable }: DesktopThreadDamage, canFork: boolean): string {
  if (repairable) return t('You can type here once it is repaired');
  return canFork ? t('You can continue in a new session') : t('This conversation takes no more messages');
}

/** Forgets how the last repair of a session went once the session shows no damage. */
export function useRepairSettled(sessionId: string, damaged: boolean): void {
  useEffect(() => {
    if (sessionId && !damaged && repairs.get(sessionId) !== 'running') setRepair(sessionId, undefined);
  }, [sessionId, damaged]);
}

/** The notice of a conversation whose stored record is damaged. It has no close: the locked input below it would be left
 *  unexplained. */
export function ConversationDamageNotice({
  sessionId,
  damage,
  onFork,
}: {
  sessionId: string;
  damage: DesktopThreadDamage;
  /** Opens the fork of this conversation; absent where the surface has none. */
  onFork?(): void;
}) {
  const phone = usePhoneSurfaceMarked();
  const textId = useId();
  const guideId = useId();
  const read = useCallback(() => repairs.get(sessionId), [sessionId]);
  const repair = useSyncExternalStore(subscribeRepairs, read, read);
  const { repairable } = damage;
  const busy = underWay(repair);
  const failed = repairable && repair === 'failed';

  // A visit that finds the damage still there after `done` has no repair to wait for: its button works.
  useEffect(() => {
    if (repairs.get(sessionId) === 'done') setRepair(sessionId, undefined);
  }, [sessionId]);

  // The question put to the user, from the press on: its dialog may still be loading.
  const asked = useRef<AbortController | null>(null);
  // biome-ignore lint/correctness/useExhaustiveDependencies: the question is withdrawn with the notice, and when the damage can no longer be repaired
  useEffect(
    () => () => {
      asked.current?.abort();
      asked.current = null;
    },
    [sessionId, repairable]
  );
  const ask = async () => {
    if (asked.current) return;
    const question = new AbortController();
    asked.current = question;
    const approved = await confirmAction(confirmText(damage), {
      title: t('Repair this conversation?'),
      confirmLabel: t('Repair'),
      key: `repair:${sessionId}`,
      signal: question.signal,
    });
    if (asked.current === question) asked.current = null;
    if (approved) await repairSession(sessionId);
  };

  let guide = t('Repair it to continue the conversation');
  if (failed) guide = t('Repair failed. Please try again');
  else if (!repairable) guide = t('This conversation takes no more messages');
  // A phone's line has no room for the quiet words: the failure takes the title's place, as the quota's phone titles do.
  const heading = phone && failed ? guide : t('This conversation is damaged');
  return (
    <ComposerNotice
      className="composer-damage-card"
      inline={phone}
      aria-label={heading}
      aria-live="polite"
      aria-describedby={phone && !failed ? guideId : undefined}
      heading={heading}
      guide={guide}
      guideId={guideId}
      guideHidden={phone}
      textId={textId}
    >
      {repairable && (
        <ComposerNoticeButton
          icon={busy ? 'loading' : 'reset'}
          aria-describedby={textId}
          aria-busy={busy || undefined}
          data-reserved={busy ? 'true' : undefined}
          disabled={busy}
          onClick={() => void ask()}
        >
          {t('Repair')}
        </ComposerNoticeButton>
      )}
      {!repairable && onFork && (
        <ComposerNoticeButton icon="continue" aria-describedby={textId} onClick={onFork}>
          {t('Continue in new session')}
        </ComposerNoticeButton>
      )}
    </ComposerNotice>
  );
}
