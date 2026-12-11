import { useEffect, useId, useRef, useState, type RefObject } from 'react';
import { useQuotaRemaining } from './ComposerIsland';
import { t } from './i18n';
import { MxIcon } from './MxIcon';
import { type QuotaHold, quotaResetLabel } from './quota-continue';

/** The provider's quota ran out and stopped the latest turn. */
export type ComposerQuotaCardModel = {
  /** What stopped the turn; absent means an exhausted quota. */
  kind?: 'quota_exhausted' | 'entitlement' | 'billing';
  /** The user's own setting stopped the route short of the provider's limit. */
  hold?: QuotaHold;
  /** Epoch ms the quota resets; null when unknown. */
  resetAt: number | null;
  /** The exhausted provider sends from a manually picked account and has
   *  another signed-in one to switch to. */
  otherAccount: boolean;
  /** A resume at the reset is reserved: the button spins. */
  reserved: boolean;
  /** A reserve/cancel request is in flight. */
  busy: boolean;
  /** Reserve or cancel the resume at the reset; given only with a known reset. */
  onToggleResume?(): void;
  onResume?(): void;
};

/** `short` names the stop on a narrow composer; absent, the title is short enough. */
function stopCopy(card: ComposerQuotaCardModel): { title: string; short?: string; guidance: string } {
  if (card.kind === 'entitlement') {
    return {
      title: t('Not included in your plan'),
      guidance: t('Upgrade your plan, or choose another model or provider.'),
    };
  }
  if (card.kind === 'billing') {
    return {
      title: t('Out of credits or at spend limit'),
      guidance: t('Check your billing with the provider, then try again.'),
    };
  }
  const guidance = card.otherAccount
    ? t("Switch accounts or to another provider's model to continue now")
    : t("Switch to another provider's model to continue now");
  if (card.hold?.kind === 'cap') {
    return {
      title: t('Reached the usage cap you set ({{percent}}%)', { percent: card.hold.percent }),
      short: t('Usage cap ({{percent}}%) reached', { percent: card.hold.percent }),
      guidance,
    };
  }
  if (card.hold?.kind === 'pinMissing') return { title: t('The pinned account was not found'), guidance };
  if (card.hold?.kind === 'pinnedLimit') return { title: t('The pinned account reached its limit'), guidance };
  return {
    title: t('Usage limit reached'),
    guidance: card.otherAccount
      ? t("Switch accounts or to another provider's model to continue now")
      : t("Switch to another provider's model to continue now"),
  };
}

function resumeCopy(card: ComposerQuotaCardModel, time: string, stopGuidance: string) {
  if (card.onResume) {
    return {
      guidance: t('Continue from where you left off.'),
      buttonLabel: t('Resume with changed model'),
      buttonIcon: 'play' as const,
      buttonAction: card.onResume,
    };
  }
  if (card.reserved) {
    return {
      guidance: t('Resume reserved · click to cancel'),
      buttonLabel: t('Cancel resume'),
      buttonIcon: 'loading' as const,
      buttonAction: card.onToggleResume,
    };
  }
  return {
    guidance: stopGuidance,
    buttonLabel: t('Resume at {{time}}', { time }),
    buttonIcon: 'clock' as const,
    buttonAction: card.onToggleResume,
  };
}

function useGuidanceOverflow(guideRef: RefObject<HTMLSpanElement | null>, watched: readonly unknown[]): boolean {
  const [hidden, setHidden] = useState(false);
  // The watched values change the guidance text, so the overflow must be re-measured.
  useEffect(() => {
    const guide = guideRef.current;
    if (!guide) return undefined;
    const measure = () => setHidden(guide.scrollWidth > guide.clientWidth);
    measure();
    if (typeof ResizeObserver === 'undefined') return undefined;
    const observer = new ResizeObserver(measure);
    observer.observe(guide);
    return () => observer.disconnect();
  }, [guideRef, ...watched]);
  return hidden;
}

/** Whether the card's row has too little room for the full `title`, so its `short` form shows. The full title's width
 *  is taken while it shows and kept for that title, so showing the short form does not undo the measure. */
function useShortTitle(
  rowRef: RefObject<HTMLDivElement | null>,
  titleRef: RefObject<HTMLElement | null>,
  title: string,
  short: string | undefined
): boolean {
  const [narrow, setNarrow] = useState(false);
  const full = useRef({ title: '', width: 0 });
  // biome-ignore lint/correctness/useExhaustiveDependencies: the heading swaps its text with `narrow`, so the measure runs again on the new text.
  useEffect(() => {
    const row = rowRef.current;
    const heading = titleRef.current;
    if (!short || !row || !heading) {
      setNarrow(false);
      return undefined;
    }
    const measure = () => {
      if (heading.textContent === title) full.current = { title, width: heading.scrollWidth };
      setNarrow(full.current.title === title && full.current.width > row.clientWidth);
    };
    measure();
    if (typeof ResizeObserver === 'undefined') return undefined;
    const observer = new ResizeObserver(measure);
    observer.observe(row);
    return () => observer.disconnect();
  }, [rowRef, titleRef, title, short, narrow]);
  return Boolean(short) && narrow;
}

/** The quota stop as one pill line between the island and the prompt input; it has no close and leaves with the stop. */
export function ComposerQuotaCard({ card }: { card: ComposerQuotaCardModel }) {
  const remaining = useQuotaRemaining(card.resetAt);
  const time = card.resetAt === null ? '' : quotaResetLabel(card.resetAt);
  const resumeNow = Boolean(card.onResume);
  const { title, short, guidance: stopGuidance } = stopCopy(card);
  const { guidance, buttonLabel, buttonIcon, buttonAction } = resumeCopy(card, time, stopGuidance);
  const guidanceId = useId();
  const guideRef = useRef<HTMLSpanElement>(null);
  const guidanceHidden = useGuidanceOverflow(guideRef, [guidance, time, remaining]);
  const rowRef = useRef<HTMLDivElement>(null);
  const titleRef = useRef<HTMLElement>(null);
  const shortTitle = useShortTitle(rowRef, titleRef, title, short);
  return (
    <section
      className="composer-quota-card"
      aria-label={title}
      aria-describedby={guidanceHidden ? guidanceId : undefined}
      title={guidanceHidden ? guidance : undefined}
      data-guidance-hidden={guidanceHidden ? 'true' : undefined}
    >
      <MxIcon name="warning" size={16} className="composer-quota-card-icon" aria-hidden="true" />
      <div className="composer-quota-card-text" ref={rowRef}>
        <strong className="composer-quota-card-title" ref={titleRef}>
          {shortTitle ? short : title}
        </strong>
        {time ? <span className="composer-quota-card-reset">{t('· {{remaining}} left', { remaining })}</span> : null}
        <span className="composer-quota-card-guide" ref={guideRef}>
          <span aria-hidden="true">· </span>
          <span id={guidanceId}>{guidance}</span>
        </span>
      </div>
      {card.onResume || (card.onToggleResume && (card.reserved || time)) ? (
        <button
          type="button"
          className="composer-island-button composer-island-button-primary composer-quota-card-resume"
          aria-pressed={resumeNow ? undefined : card.reserved}
          data-reserved={!resumeNow && card.reserved ? 'true' : undefined}
          disabled={card.busy}
          title={!resumeNow && card.reserved ? t('Resume reserved · click to cancel') : undefined}
          onClick={buttonAction}
        >
          <MxIcon name={buttonIcon} size={14} className="composer-quota-card-resume-icon" aria-hidden="true" />
          {buttonLabel}
        </button>
      ) : null}
    </section>
  );
}
