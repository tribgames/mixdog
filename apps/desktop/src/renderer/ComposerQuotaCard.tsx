import { useEffect, useId, useLayoutEffect, useRef, useState, type RefObject } from 'react';
import { useQuotaRemaining } from './ComposerIsland';
import { t } from './i18n';
import { usePhoneSurfaceMarked } from './mobile-surface';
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
  resumeAt?: number;
  /** The exhausted provider sends from a manually picked account and has
   *  another signed-in one to switch to. */
  otherAccount: boolean;
  /** A resume at the reset is reserved: the button spins. */
  reserved: boolean;
  /** A reserve/cancel request is in flight. */
  busy: boolean;
  /** Reserve at a known reset or cancel an existing reservation. */
  onToggleResume?(): void;
  accountChanged?: boolean;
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

function resumeCopy(card: ComposerQuotaCardModel, time: string, stopGuidance: string, phone: boolean) {
  if (card.onResume) {
    return {
      guidance: t('Continue from where you left off.'),
      heading: phone ? (card.accountChanged ? t('Account changed') : t('Model changed')) : undefined,
      buttonLabel: phone ? t('Resume now') : t('Resume with changed model'),
      buttonIcon: 'play' as const,
      buttonAction: card.onResume,
    };
  }
  if (card.reserved) {
    return {
      guidance: t('Resume reserved · click to cancel'),
      heading: phone && time ? t('Auto-resume at {{time}}', { time }) : undefined,
      buttonLabel: phone ? t('Cancel reservation') : t('Cancel resume'),
      buttonIcon: 'loading' as const,
      buttonAction: card.onToggleResume,
    };
  }
  return {
    guidance: stopGuidance,
    heading: phone && !card.hold ? t('Quota reached') : undefined,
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

/** The desktop title can take the guidance's room. On a phone the time and action shorten together. */
function useCompactQuota(
  rowRef: RefObject<HTMLDivElement | null>,
  titleRef: RefObject<HTMLElement | null>,
  guideRef: RefObject<HTMLElement | null>,
  title: string,
  canShorten: boolean,
  inlineAction?: string
): boolean {
  const key = inlineAction ? `${title}\n${inlineAction}` : title;
  const [narrowTitle, setNarrowTitle] = useState<string | null>(null);
  const narrow = narrowTitle === key;
  const fullWidth = useRef(0);
  useLayoutEffect(() => {
    const row = rowRef.current;
    const heading = titleRef.current;
    const guide = guideRef.current;
    const card = row?.parentElement;
    if (!canShorten || !row || !heading || !card) {
      setNarrowTitle(null);
      return undefined;
    }
    const measure = () => {
      if (inlineAction) {
        // Shortening the button gives space back to the heading. Compare the card, not the enlarged heading.
        if (!narrow) fullWidth.current = card.clientWidth + heading.scrollWidth - heading.clientWidth;
        setNarrowTitle(card.clientWidth < fullWidth.current ? key : null);
        return;
      }
      if (!guide) return;
      const line = heading.getBoundingClientRect().bottom;
      const parts = [...row.children, ...(row.parentElement?.children ?? [])];
      const oneLine = heading.scrollWidth <= heading.clientWidth && !parts.some((part) => below(part, line));
      if (!narrow) fullWidth.current = heading.scrollWidth;
      setNarrowTitle(!oneLine || fullWidth.current > heading.clientWidth + guide.clientWidth ? key : null);
    };
    measure();
    if (typeof ResizeObserver === 'undefined') return undefined;
    const observer = new ResizeObserver(measure);
    observer.observe(inlineAction ? card : row);
    return () => observer.disconnect();
  }, [rowRef, titleRef, guideRef, key, canShorten, narrow, inlineAction]);
  return canShorten && narrow;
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

/** The quota stop between the island and the prompt input; it has no close and leaves with the stop. */
export function ComposerQuotaCard({ card }: { card: ComposerQuotaCardModel }) {
  const resumeNow = Boolean(card.onResume);
  const showAction = resumeNow || Boolean(card.onToggleResume && (card.reserved || card.resetAt !== null));
  const phone = usePhoneSurfaceMarked() && showAction;
  const displayAt = phone && card.reserved ? (card.resumeAt ?? card.resetAt) : card.resetAt;
  const remaining = useQuotaRemaining(displayAt);
  const time = displayAt === null ? '' : quotaResetLabel(displayAt);
  const { title, short, guidance: stopGuidance } = stopCopy(card);
  const { guidance, heading, buttonLabel, buttonIcon, buttonAction } = resumeCopy(card, time, stopGuidance, phone);
  const textId = useId();
  const guidanceId = useId();
  const guideRef = useRef<HTMLSpanElement>(null);
  const guidanceHidden = useGuidanceOverflow(guideRef, [phone, guidance, time, remaining]) || phone;
  const rowRef = useRef<HTMLDivElement>(null);
  const headRef = useRef<HTMLSpanElement>(null);
  const titleRef = useRef<HTMLElement>(null);
  const resetRef = useRef<HTMLSpanElement>(null);
  const resetSepRef = useRef<HTMLSpanElement>(null);
  const fullTitle = heading ?? (phone && short ? short : title);
  const narrow = useCompactQuota(
    rowRef,
    titleRef,
    guideRef,
    fullTitle,
    phone ? !resumeNow && Boolean(time) : Boolean(short),
    phone ? buttonLabel : undefined
  );
  const compact = phone && narrow;
  const cap = card.hold?.kind === 'cap' && !card.reserved ? `${card.hold.percent}% · ` : '';
  const displayedTitle = compact ? cap + time : narrow && short ? short : fullTitle;
  const displayedAction = compact ? (card.reserved ? t('Cancel') : t('Resume')) : buttonLabel;
  const resetText = !phone && time ? t('· {{remaining}} left', { remaining }) : '';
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
      data-inline={phone ? 'true' : undefined}
      data-compact={compact ? 'true' : undefined}
      aria-label={heading ?? title}
      aria-describedby={guidanceHidden ? guidanceId : undefined}
      title={guidanceHidden ? guidance : undefined}
      data-guidance-hidden={guidanceHidden ? 'true' : undefined}
      data-reset-wrapped={resetWrapped ? 'true' : undefined}
    >
      <div className="composer-quota-card-text" ref={rowRef} id={textId}>
        <span className="composer-quota-card-head" ref={headRef}>
          <MxIcon name="warning" size={16} className="composer-quota-card-icon" aria-hidden="true" />
          <strong className="composer-quota-card-title" ref={titleRef}>
            {displayedTitle}
          </strong>
        </span>
        {resetLabel ? (
          <span className="composer-quota-card-reset" ref={resetRef}>
            {hasResetSep ? (
              <span className="composer-quota-card-reset-sep" aria-hidden="true" ref={resetSepRef}>
                {RESET_SEP}
              </span>
            ) : null}
            {resetLabel}
          </span>
        ) : null}
        <span className="composer-quota-card-guide" hidden={phone} ref={phone ? undefined : guideRef}>
          <span aria-hidden="true">· </span>
          <span id={guidanceId}>{guidance}</span>
        </span>
      </div>
      {showAction ? (
        <button
          type="button"
          className="composer-island-button composer-island-button-primary composer-quota-card-resume"
          aria-describedby={phone ? textId : undefined}
          aria-label={compact ? buttonLabel : undefined}
          aria-pressed={resumeNow ? undefined : card.reserved}
          data-reserved={!resumeNow && card.reserved ? 'true' : undefined}
          disabled={card.busy}
          title={!resumeNow && card.reserved ? t('Resume reserved · click to cancel') : undefined}
          onClick={buttonAction}
        >
          <MxIcon name={buttonIcon} size={14} className="composer-quota-card-resume-icon" aria-hidden="true" />
          {displayedAction}
        </button>
      ) : null}
    </section>
  );
}
