import { useEffect, useId, useRef, useState, type ReactNode, type RefObject } from 'react';
import { ChevronLeft, ChevronRight } from 'lucide-react';
import { DateRangePicker, type DayRange } from './DateRangePicker';
import { t } from './i18n';
import { OpenSelect } from './OpenSelect';
import { localDayKey, shiftCustomRange, type Row } from './usage-stats-model';

type PeriodOption = { key: string; label: string };

/** The calendar chips both usage modes offer. */
export function usagePeriodOptions(): PeriodOption[] {
  return [
    { key: 'hour', label: t('Last 24 hours') },
    { key: '7d', label: t('Last 7 days') },
    { key: 'day', label: t('Last 30 days') },
    { key: 'week', label: t('Last 90 days') },
    { key: 'month', label: t('Last year') },
    { key: 'year', label: t('All') },
    { key: 'custom', label: t('Custom') },
  ];
}

/** The custom-range editor hangs off its chip as a popover, so it dismisses
 *  like one. Its clock pickers portal their open menus to document.body: a
 *  pick there is still inside the editor, and the first Escape closes only the
 *  menu. Its own Escape is not the one of the dialog around it. */
export function useCustomEditorDismiss(open: boolean, host: RefObject<HTMLElement | null>, close: () => void) {
  useEffect(() => {
    if (!open) return undefined;
    const openMenus = () =>
      Array.from(
        host.current?.querySelectorAll('[role="combobox"][aria-expanded="true"][aria-controls]') || []
      ).flatMap((trigger) => {
        const menu = document.getElementById(trigger.getAttribute('aria-controls') || '');
        return menu ? [menu] : [];
      });
    const dismiss = (event: globalThis.PointerEvent) => {
      const target = event.target instanceof Node ? event.target : null;
      if (target && host.current?.contains(target)) return;
      if (target && openMenus().some((menu) => menu.contains(target))) return;
      close();
    };
    const keydown = (event: globalThis.KeyboardEvent) => {
      if (event.key !== 'Escape' || openMenus().length) return;
      event.preventDefault();
      close();
    };
    document.addEventListener('pointerdown', dismiss, true);
    document.addEventListener('keydown', keydown, true);
    return () => {
      document.removeEventListener('pointerdown', dismiss, true);
      document.removeEventListener('keydown', keydown, true);
    };
  }, [open, host, close]);
}

export function UsagePeriodControls({
  views,
  view,
  period,
  periodText,
  firstDay,
  today,
  fallback,
  waiting,
  paged,
  onLoad,
  leading,
  trailing,
}: {
  /** Controls at the end of the chip row in place of the served period
   *  (the request log's filters). */
  trailing?: ReactNode;
  /** What the period applies to. It leads the row, and the period dropdown
   *  shows the served period between the arrows at its end. */
  leading?: ReactNode;
  views: ReadonlyArray<PeriodOption>;
  /** The view the served period belongs to. */
  view: string;
  period: Row;
  /** The served period in words; empty while none is known. */
  periodText: string;
  /** First recorded day: the custom editor's seed for the all-history view. */
  firstDay: string;
  today: string;
  /** The range the custom editor starts from before any period was served. */
  fallback: { fromMs: number; toMs: number };
  waiting: boolean;
  paged: boolean;
  onLoad: (view: string, anchor?: string, dates?: DayRange) => void;
}) {
  const [customOpen, setCustomOpen] = useState(false);
  // Editing a custom range selects its tab without replacing the applied data.
  const activeView = customOpen ? 'custom' : view;
  const [customStart, setCustomStart] = useState('');
  const [customEnd, setCustomEnd] = useState('');
  // Clock times stay optional: empty fields keep the whole selected days.
  const [customStartTime, setCustomStartTime] = useState('');
  const [customEndTime, setCustomEndTime] = useState('');
  const [applied, setApplied] = useState<DayRange | null>(null);
  const customHost = useRef<HTMLDivElement>(null);
  useCustomEditorDismiss(customOpen, customHost, () => setCustomOpen(false));
  const seedCustomRange = (range: DayRange) => {
    setCustomStart(range.startDay);
    setCustomEnd(range.endDay);
    setCustomStartTime(range.startTime || '');
    setCustomEndTime(range.endTime || '');
  };
  const applyCustom = (range: DayRange) => {
    setApplied(range);
    seedCustomRange(range);
    setCustomOpen(false);
    onLoad('custom', undefined, range);
  };
  // A page step measures the SELECTION, never the served period: a range
  // reaching into the present day is served clamped back to "now".
  const customApplied = view === 'custom' ? applied : null;
  const previousRange = customApplied ? shiftCustomRange(customApplied, -1) : null;
  const nextRange = customApplied ? shiftCustomRange(customApplied, 1) : null;
  const canPrevious = customApplied
    ? Boolean(previousRange && previousRange.startDay >= '1970-01-01')
    : Boolean(period.previousAnchor);
  const canNext = customApplied ? Boolean(nextRange && nextRange.endDay <= today) : Boolean(period.nextAnchor);
  const page = (direction: 1 | -1) => {
    const target = direction === -1 ? previousRange : nextRange;
    if (target) applyCustom(target);
    else onLoad(view, String(direction === -1 ? period.previousAnchor : period.nextAnchor));
  };
  const openCustom = () => {
    const seed = customApplied || {
      startDay: String(period.startDay || firstDay || localDayKey(fallback.fromMs)),
      endDay: String(period.endDay || localDayKey(fallback.toMs)),
    };
    seedCustomRange(seed);
    setCustomOpen(true);
  };
  // Times only ever narrow a range, so a reversed clock can only appear when
  // both ends name the same day.
  const customInvalid =
    !customStart ||
    !customEnd ||
    customStart > customEnd ||
    (customStart === customEnd &&
      Boolean(customStartTime) &&
      Boolean(customEndTime) &&
      customStartTime > customEndTime);
  const customRange: DayRange = {
    startDay: customStart,
    endDay: customEnd,
    ...(customStartTime ? { startTime: customStartTime } : {}),
    ...(customEndTime ? { endTime: customEndTime } : {}),
  };
  // Beside a leading control (the subscription tab) the period dropdown shows
  // the served period itself and sits between the arrows: one row, one control.
  const merged = Boolean(leading);
  const viewNameId = useId();
  const viewLabel = views.find((option) => option.key === activeView)?.label || '';
  // The chosen view is marked in its list and only described here, unless the
  // text already is its name (all history, or 24 hours, without known bounds).
  const described = merged && Boolean(periodText) && periodText !== viewLabel;
  const chips = (
    <div className="stats-ranges stats-custom" ref={customHost}>
      {described && (
        <span id={viewNameId} className="sr-only">
          {viewLabel}
        </span>
      )}
      <OpenSelect
        className={merged ? 'stats-period-select' : 'mx-select-field stats-period-select'}
        ariaLabel={t('Period')}
        value={activeView}
        options={views.map((option) => ({ value: option.key, label: option.label }))}
        displayValue={(merged && periodText) || undefined}
        describedBy={described ? viewNameId : undefined}
        disabled={waiting}
        onChange={(next) => {
          if (next === 'custom') {
            if (!customOpen) openCustom();
          } else {
            setCustomOpen(false);
            if (next !== view) onLoad(next);
          }
        }}
      />
      {customOpen && (
        <form
          className="stats-custom-range"
          aria-label={t('Custom')}
          onSubmit={(event) => {
            event.preventDefault();
            applyCustom(customRange);
          }}
        >
          <DateRangePicker value={customRange} maxDay={today} disabled={waiting} onChange={seedCustomRange} />
          <button className="mx-button is-sm" type="submit" disabled={waiting || customInvalid}>
            {t('Apply')}
          </button>
        </form>
      )}
    </div>
  );
  const arrow = (direction: 1 | -1) => (
    <button
      type="button"
      className="mx-icon-button stats-period-arrow"
      aria-label={direction === -1 ? t('Previous period') : t('Next period')}
      title={direction === -1 ? t('Previous period') : t('Next period')}
      disabled={waiting || !(direction === -1 ? canPrevious : canNext)}
      onClick={() => page(direction)}
    >
      {direction === -1 ? <ChevronLeft aria-hidden="true" /> : <ChevronRight aria-hidden="true" />}
    </button>
  );
  if (!merged) {
    return (
      <div className="stats-controls">
        {chips}
        {trailing ?? (
          <div className="stats-period">
            {paged && arrow(-1)}
            <span className="stats-period-label">{periodText || '—'}</span>
            {paged && arrow(1)}
          </div>
        )}
      </div>
    );
  }
  return (
    <div className="stats-controls">
      {leading}
      <div className="stats-period" data-merged="true">
        {paged && arrow(-1)}
        {chips}
        {paged && arrow(1)}
      </div>
    </div>
  );
}
