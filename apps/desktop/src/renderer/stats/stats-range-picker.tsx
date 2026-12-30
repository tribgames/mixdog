import { type ReactNode, type RefObject, useEffect, useRef, useState } from 'react';

import { DateRangePicker, type DayRange } from '../DateRangePicker';
import { t } from '../i18n';
import { useMobileBack } from '../mobile-back';
import { useCustomEditorDismiss } from '../UsagePeriodControls';
import { dayAfter, MOST_DAYS } from './stats-range';

/** The days to choose from: from the first that has figures to the last that is over. */
export interface DayBounds {
  firstDay: string;
  to: string;
}

interface Choosing {
  range: DayRange | null;
  /** null until they are known; `missing`: why they are not. */
  bounds: DayBounds | null;
  missing?: string;
  onApply(range: DayRange): void;
  onClose(): void;
}

function RangeEditor({
  host,
  range,
  bounds,
  missing,
  onApply,
  onClose,
}: Choosing & { host: RefObject<HTMLElement | null> }) {
  const form = useRef<HTMLFormElement>(null);
  const [picked, setPicked] = useState(range);
  const last = bounds?.to ?? dayAfter(new Date().toISOString().slice(0, 'YYYY-MM-DD'.length), -1);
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
        // Its month is that of the days there are, once they are known; later ones move under no hand.
        key={String(isReady)}
        value={value}
        minDay={bounds?.firstDay}
        maxDay={last}
        mostDays={MOST_DAYS}
        timed={false}
        disabled={!isReady}
        onChange={setPicked}
      />
      {!isReady && missing && <p role="status">{missing}</p>}
      <button className="mx-button is-sm" type="submit" disabled={!isReady}>
        {t('Apply')}
      </button>
    </form>
  );
}

/** The choice of the period, and under it what one chooses days with; `note`: the days that are chosen. */
export function PeriodPick({
  note,
  picking,
  children,
  ...choosing
}: Choosing & { note?: ReactNode; picking: boolean; children: ReactNode }) {
  const host = useRef<HTMLSpanElement>(null);
  return (
    <span ref={host} className="pubstats-period">
      {children}
      {note}
      {picking && <RangeEditor host={host} {...choosing} />}
    </span>
  );
}
