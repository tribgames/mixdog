import { type ReactNode, type RefObject, useEffect, useRef, useState } from 'react';

import { DateRangePicker, type DayRange } from '../DateRangePicker';
import { t } from '../i18n';
import { useMobileBack } from '../mobile-back';
import { useCustomEditorDismiss } from '../UsagePeriodControls';
import type { StatsFigures } from './stats-figures';
import { dayAfter, MOST_DAYS } from './stats-range';

/** The days to choose from: from the first that has figures to the open one, once these are known. */
type Bounds = Pick<StatsFigures, 'firstDay' | 'to'> | null;

function RangeEditor({
  host,
  range,
  bounds,
  onApply,
  onClose,
}: {
  host: RefObject<HTMLElement | null>;
  range: DayRange | null;
  bounds: Bounds;
  onApply(range: DayRange): void;
  onClose(): void;
}) {
  const form = useRef<HTMLFormElement>(null);
  const [picked, setPicked] = useState(range);
  const last = bounds?.to ?? new Date().toISOString().slice(0, 'YYYY-MM-DD'.length);
  const week = dayAfter(last, -6);
  const value = picked ?? { startDay: bounds && bounds.firstDay > week ? bounds.firstDay : week, endDay: last };
  useCustomEditorDismiss(true, host, onClose);
  useMobileBack(true, onClose);
  const isReady = bounds !== null;
  useEffect(() => {
    if (isReady) form.current?.querySelector<HTMLElement>('[data-day][tabindex="0"]')?.focus();
  }, [isReady]);
  useEffect(() => {
    const trigger = host.current?.querySelector<HTMLElement>('[role="combobox"]');
    return () => queueMicrotask(() => document.activeElement === document.body && trigger?.focus());
  }, [host]);
  return (
    <form
      ref={form}
      className="stats-custom-range"
      aria-label={t('Custom')}
      onSubmit={(event) => {
        event.preventDefault();
        onApply(value);
      }}
    >
      <DateRangePicker
        key={last}
        value={value}
        minDay={bounds?.firstDay}
        maxDay={last}
        mostDays={MOST_DAYS}
        timed={false}
        disabled={!isReady}
        onChange={setPicked}
      />
      <button className="mx-button is-sm" type="submit" disabled={!isReady}>
        {t('Apply')}
      </button>
    </form>
  );
}

/** The choice of the period, and under it what one chooses days with; `note`: the days that are chosen. */
export function PeriodPick({
  range,
  note,
  bounds,
  picking,
  onApply,
  onClose,
  children,
}: {
  range: DayRange | null;
  note?: ReactNode;
  bounds: Bounds;
  picking: boolean;
  onApply(range: DayRange): void;
  onClose(): void;
  children: ReactNode;
}) {
  const host = useRef<HTMLSpanElement>(null);
  return (
    <span ref={host} className="pubstats-period">
      {children}
      {note}
      {picking && <RangeEditor host={host} range={range} bounds={bounds} onApply={onApply} onClose={onClose} />}
    </span>
  );
}
