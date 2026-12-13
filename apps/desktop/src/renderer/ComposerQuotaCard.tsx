import { useEffect, useId, useLayoutEffect, useRef, useState, type RefObject } from 'react';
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
  return { title: t('Usage limit reached'), guidance };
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

/** A part laid out wholly below `line` (a box's bottom): it wrapped onto a line of its own. */
function below(part: Element, line: number): boolean {
  const box = part.getBoundingClientRect();
  return box.height > 0 && box.top >= line;
}

/** Whether the card has too little room to show the full `title` on one line, so its `short` form shows. The full
 *  title's width is taken while it shows and kept for that title, so showing the short form does not undo the measure.
 *  On one line the title's room is its own box plus the guidance's: the guidance gives all of its room up first. */
function useShortTitle(
  rowRef: RefObject<HTMLDivElement | null>,
  titleRef: RefObject<HTMLElement | null>,
  guideRef: RefObject<HTMLElement | null>,
  title: string,
  short: string | undefined
): boolean {
  const [narrow, setNarrow] = useState(false);
  const full = useRef({ title: '', width: 0 });
  // biome-ignore lint/correctness/useExhaustiveDependencies: the heading swaps its text with `narrow`, so the measure runs again on the new text.
  useEffect(() => {
    const row = rowRef.current;
    const heading = titleRef.current;
    const guide = guideRef.current;
    if (!short || !row || !heading || !guide) {
      setNarrow(false);
      return undefined;
    }
    const measure = () => {
      const line = heading.getBoundingClientRect().bottom;
      const parts = [...row.children, ...(row.parentElement?.children ?? [])];
      const oneLine = heading.scrollWidth <= heading.clientWidth && !parts.some((part) => below(part, line));
      if (heading.textContent === title) {
        full.current = { title, width: heading.scrollWidth };
        setNarrow(!oneLine);
        return;
      }
      setNarrow(
        !oneLine || full.current.title !== title || full.current.width > heading.clientWidth + guide.clientWidth
      );
    };
    measure();
    if (typeof ResizeObserver === 'undefined') return undefined;
    const observer = new ResizeObserver(measure);
    observer.observe(row);
    return () => observer.disconnect();
  }, [rowRef, titleRef, guideRef, title, short, narrow]);
  return Boolean(short) && narrow;
}

const RESET_SEP = '· ';

function fontKey(el: Element): string {
  const style = getComputedStyle(el);
  return `${style.fontSize}|${style.fontFamily}|${style.fontWeight}|${style.letterSpacing}`;
}

/** Whether the reset countdown wrapped below the heading. When wrapped, CSS hides the leading `· `
 *  and keeps the heading on its own line so dropping the separator cannot pull the countdown back
 *  up and oscillate; the full unwrapped width is kept until the row can fit it again. */
function useResetWrapped(
  rowRef: RefObject<HTMLDivElement | null>,
  headRef: RefObject<HTMLSpanElement | null>,
  titleRef: RefObject<HTMLElement | null>,
  resetRef: RefObject<HTMLSpanElement | null>,
  sepRef: RefObject<HTMLSpanElement | null>,
  resetText: string,
  displayedTitle: string
): boolean {
  const [wrapped, setWrapped] = useState(false);
  const full = useRef({ text: '', font: '', width: 0, sepWidth: 0 });
  const wrapFloor = useRef({ key: '', rowWidth: 0 });
  useLayoutEffect(() => {
    const row = rowRef.current;
    const head = headRef.current;
    const titleEl = titleRef.current;
    const reset = resetRef.current;
    const sep = sepRef.current;
    if (!resetText || !row || !head || !titleEl || !reset || !sep) {
      setWrapped(false);
      return undefined;
    }
    const measure = () => {
      const rowWidth = row.getBoundingClientRect().width;
      const resetWidth = reset.getBoundingClientRect().width;
      if (rowWidth <= 0 || resetWidth <= 0) return;
      const font = fontKey(reset);
      const stateKey = `${resetText}\0${displayedTitle}\0${font}`;
      if (wrapFloor.current.key !== stateKey) {
        wrapFloor.current = { key: stateKey, rowWidth: 0 };
      }
      if (!wrapped) {
        const sepWidth = sep.getBoundingClientRect().width;
        full.current = { text: resetText, font, width: resetWidth, sepWidth };
        const isWrapped = below(reset, head.getBoundingClientRect().bottom - 0.5);
        wrapFloor.current = {
          key: stateKey,
          rowWidth: isWrapped ? Math.max(wrapFloor.current.rowWidth, rowWidth) : 0,
        };
        setWrapped(isWrapped);
        return;
      }
      if (full.current.font !== font) {
        setWrapped(false);
        return;
      }
      const rowGap = Number.parseFloat(getComputedStyle(row).columnGap) || 0;
      const headGap = Number.parseFloat(getComputedStyle(head).columnGap) || 0;
      const iconWidth = head.firstElementChild?.getBoundingClientRect().width ?? 0;
      const titleWidth = titleEl.getBoundingClientRect().width;
      const headWidth = iconWidth + headGap + titleWidth;
      const fullResetWidth =
        full.current.text === resetText ? full.current.width : resetWidth + full.current.sepWidth;
      setWrapped(rowWidth <= wrapFloor.current.rowWidth || rowWidth < headWidth + rowGap + fullResetWidth);
    };
    measure();
    if (typeof ResizeObserver === 'undefined') return undefined;
    const observer = new ResizeObserver(measure);
    observer.observe(row);
    observer.observe(titleEl);
    observer.observe(reset);
    return () => observer.disconnect();
  }, [rowRef, headRef, titleRef, resetRef, sepRef, resetText, displayedTitle, wrapped]);
  return Boolean(resetText) && wrapped;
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
  const headRef = useRef<HTMLSpanElement>(null);
  const titleRef = useRef<HTMLElement>(null);
  const resetRef = useRef<HTMLSpanElement>(null);
  const resetSepRef = useRef<HTMLSpanElement>(null);
  const shortTitle = useShortTitle(rowRef, titleRef, guideRef, title, short);
  const displayedTitle = shortTitle && short ? short : title;
  const resetText = time ? t('· {{remaining}} left', { remaining }) : '';
  const hasResetSep = resetText.startsWith(RESET_SEP);
  const resetLabel = hasResetSep ? resetText.slice(RESET_SEP.length) : resetText;
  const resetWrapped = useResetWrapped(
    rowRef,
    headRef,
    titleRef,
    resetRef,
    resetSepRef,
    hasResetSep ? resetText : '',
    displayedTitle
  );
  return (
    <section
      className="composer-quota-card"
      aria-label={title}
      aria-describedby={guidanceHidden ? guidanceId : undefined}
      title={guidanceHidden ? guidance : undefined}
      data-guidance-hidden={guidanceHidden ? 'true' : undefined}
      data-reset-wrapped={resetWrapped ? 'true' : undefined}
    >
      <div className="composer-quota-card-text" ref={rowRef}>
        <span className="composer-quota-card-head" ref={headRef}>
          <MxIcon name="warning" size={16} className="composer-quota-card-icon" aria-hidden="true" />
          <strong className="composer-quota-card-title" ref={titleRef}>
            {displayedTitle}
          </strong>
        </span>
        {time ? (
          <span className="composer-quota-card-reset" ref={resetRef}>
            {hasResetSep ? (
              <span className="composer-quota-card-reset-sep" aria-hidden="true" ref={resetSepRef}>
                {RESET_SEP}
              </span>
            ) : null}
            {resetLabel}
          </span>
        ) : null}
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
